pub(super) mod board;
#[cfg(not(target_arch = "wasm32"))]
pub(super) mod shared_board;
mod files;
mod memory;
mod processes;
mod sortie;
mod subagents;
pub(crate) mod tasks;

use crate::flow;
use crate::client::UiCommand;
use crate::motion::Pill;
use crate::pane::{self, Pane};
use crate::clipboard::write_clipboard_text;
use crate::diff_cache::{
    ChangesLayout, DiffCache, DiffLineKind, DiffMinimapMark, DiffStatusFilter, DiffTreeRow,
    DiffViewMode, FileStatusBadge, FlatDiffRow, PreviewLine, SplitCell, WordHighlight,
    diffstat_blocks, display_columns, format_diff_count, language_of,
    with_explorer_state,
};
use crate::diff_highlight::{
    FileDiffSyntaxKey, active_diff_surface, cached_diff_galley, clamp_diff_line,
    ensure_file_diff_highlighted, with_file_diff_spans,
};
use crate::highlight::{append_line, is_ready};
use crate::icons::{FileIcon, Icon};
use crate::markdown::line_height;
use crate::protocol::DiffScope;
use crate::session::kept_scroll;
use crate::state::{ActiveView, AppState, ConnectionState, ExplorerTab};
use crate::tabs_layout::{PaneContent, SplitAxis};
use crate::theme::{Palette, ui_font, ui_row};
use crate::toast::Toast;
use crate::ui::disk::show_disk_tab;
use crate::ui::sidebar::{BAR_HEIGHT, bar_center};
use crate::ui::tab_drag;
use crate::ui::file_menu::{self, FileAction, FileOffers};
use crate::ui::fit::{self, FitPanel};
use crate::ui::{CARD_MARGIN, frame_stats};
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, FxBuildHasher, FxHasher, IconButton, MenuRow, ScrollKey,
    SelectStyle, TextButton, cached_no_wrap_galley, confirm_removal, context_menu, copy_button,
    dialog_backdrop, diff_sign_width, empty_state, frame_ctx_uid, frame_render_metrics, hairline,
    has_open_menu, label_at, menu_row, menu_separator, muted, name_button, neutral_fill,
    paint_cached_text, paint_file_icon, paint_focus_ring, paint_hover, paint_icon, paint_meter,
    paint_path, paint_spinner, paint_text_fades, paint_truncated_text, paint_vertical_rule,
    row_galley_top, scroll_with_key, search_field, segmented_control, select, show_with_end_fades,
    tooltip,
};
use egui::emath::GuiRounding as _;
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Galley, Id, Key, Layout, Painter, Pos2,
    Rangef, Rect, Response, Sense, Stroke, TextFormat, Ui, UiBuilder, Vec2, text::LayoutJob,
};
use fastframe_fonts::Weight;
use std::sync::Arc;
use std::time::Duration;

pub(crate) const MARGIN: f32 = 8.0;
pub(super) const FILE_ROW_HEIGHT: f32 = 28.0;
const DIFF_HEADER_HEIGHT: f32 = 32.0;
const CAN_SCROLL: &str = "explorer can scroll";
/// Time per frame for colouring a file preview that has just opened.
const HIGHLIGHT_BUDGET: Duration = Duration::from_millis(4);

const MIN_WIDTH: f32 = 310.0;

/// Where [`with_explorer_state`] keeps the view state of the explorer.
pub fn view_id() -> Id {
    Id::unique("paseo_right_explorer_view")
}

/// Whether the shown tab has something open that Escape closes.
pub(in crate::ui) fn has_open_part(state: &AppState) -> bool {
    if !state.show_right_explorer || state.focus_mode || state.active_view != ActiveView::Conversation {
        return false;
    }
    match state.explorer.active_tab {
        ExplorerTab::Board => state.board.avatar_picker_open || state.board.detail.is_some(),
        ExplorerTab::Tasks => with_explorer_state(view_id(), |view| view.tasks_inspected.is_some()),
        ExplorerTab::Processes => with_explorer_state(view_id(), |view| view.process_confirming.is_some()),
        _ => false,
    }
}

/// The resizable dock with the selected workspace's files, changes and terminals.
pub fn show_right_explorer(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    let id = "paseo_right_explorer";
    let width = state.right_explorer_width;
    let visibility = state.zen_panels.visibility();
    let frame = egui::Frame::new()
        .fill(if p.glass.is_some() { egui::Color32::TRANSPARENT } else { p.surface_sidebar })
        .inner_margin(egui::Margin {
            left: 1,
            bottom: if state.frame_stats.show_hud {
                (frame_stats::STRIP + CARD_MARGIN) as i8
            } else {
                0
            },
            ..egui::Margin::ZERO
        });
    let panel = egui::Panel::right(id)
        .show_separator_line(false)
        .default_size(width)
        .frame(frame);
    let explorer_key = {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = crate::ui::widgets::FxHasher::default();
        (state.explorer.active_tab as u8).hash(&mut h);
        state.selected_workspace_id.hash(&mut h);
        state.selected_agent_id.hash(&mut h);
        state.explorer.current_cwd.hash(&mut h);
        state.explorer.current_path.hash(&mut h);
        state.explorer.files.len().hash(&mut h);
        state.explorer.files_loaded.hash(&mut h);
        state.explorer.file_listing_revision.hash(&mut h);
        state.explorer.file_error.is_some().hash(&mut h);
        state.explorer.file_tree.version.hash(&mut h);
        state.explorer.git_ignore.version.hash(&mut h);
        (state.config.explorer_files_view as u8).hash(&mut h);
        state.explorer.preview_path.hash(&mut h);
        state.explorer.preview_content.len().hash(&mut h);
        state.explorer.preview_error.is_some().hash(&mut h);
        state.explorer.preview_request.is_some().hash(&mut h);
        state.explorer.preview_highlight_line.hash(&mut h);
        state.explorer.preview_scroll_line.hash(&mut h);
        state.explorer.diff_version.hash(&mut h);
        state.explorer.diff_loaded.hash(&mut h);
        state.explorer.diff_error.is_some().hash(&mut h);
        (state.explorer.diff_scope as u8).hash(&mut h);
        std::mem::discriminant(&state.connection).hash(&mut h);
        state
            .worktrees
            .listing()
            .map(|l| (l.current.as_str(), l.rows.len()))
            .hash(&mut h);
        state.config.hide_whitespace.hash(&mut h);
        state.board.feed_revision.hash(&mut h);
        state.board.query.hash(&mut h);
        state.board.pinned_open.hash(&mut h);
        state.board.unread_count().hash(&mut h);
        state.manager.memory_count.hash(&mut h);
        state.provider_subagents_version.hash(&mut h);
        state.processes.revision.hash(&mut h);
        state.scratch.revision.hash(&mut h);
        state.worktrees.left().hash(&mut h);
        state.workspaces_version.hash(&mut h);
        state.agents_version.hash(&mut h);
        state.config.ui_font_size.to_bits().hash(&mut h);
        state.config.content_font_size.to_bits().hash(&mut h);
        state.config.code_font_size.to_bits().hash(&mut h);
        (state.config.density as u8).hash(&mut h);
        state.frame_stats.show_hud.hash(&mut h);
        state.is_split().hash(&mut h);
        h.finish()
    };
    FitPanel { id, panel, widths: Rangef::new(MIN_WIDTH, 1200.0) }
        .show_dock(ui, fit::DockEdge::Right, width, frame, visibility, |ui| {
            let rect = ui.max_rect();
            state.right_explorer_width = rect.width() + 1.0;
            pane::show_sliding(ui, Pane::Explorer, explorer_key, rect, |ui| {
                show_explorer(ui, state, &p);
                0.0
            });
        });
}

fn show_explorer(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let rect = ui.max_rect();
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    let sheet = rect.with_min_y(rect.top() + BAR_HEIGHT).shrink2(Vec2::new(2.0, 0.0));
    super::paint_sheet(ui.painter(), p, sheet, p.surface_sidebar);
    match show_tabs(ui, state, p) {
        TabAction::Switch => {
            state.sync_explorer_for_selected();
            state.changes.pane(Pane::Composer);
        }
        TabAction::Refresh if state.explorer.active_tab == ExplorerTab::Disk => {
            state.worktrees.refresh();
            state.scratch.refresh();
            // The next frame starts to read.
            ui.ctx().request_repaint();
        }
        TabAction::Refresh => state.refresh_explorer_for_selected(),
        TabAction::OpenCuaInTab => state.open_cua_tab(),
        TabAction::SplitCua(axis) => {
            let content = PaneContent::cua(state.selected_workspace_id.clone());
            state.split_content_tab(content, axis);
        }
        TabAction::OpenCuaInSplit => {
            let content = PaneContent::cua(state.selected_workspace_id.clone());
            state.open_content_in_split(content, SplitAxis::Horizontal);
        }
        TabAction::MoveCuaToPane(pane_id) => {
            let content = PaneContent::cua(state.selected_workspace_id.clone());
            state.set_split_pane_content(pane_id, content);
        }
        TabAction::ShowOnlyCua => {
            let content = PaneContent::cua(state.selected_workspace_id.clone());
            state.unsplit_to_content(Some(content));
        }
        TabAction::CloseCuaPane(pane_id) => state.close_split_pane(pane_id),
        TabAction::None => {}
    }
    state.sync_board(true);
    state.sync_cua(true);
    let mut well;
    let ui = if p.classic_controls() {
        let inside = if p.macos9 {
            let frame = sheet.shrink(4.0);
            crate::macos9::field(ui.painter(), frame, false, false);
            frame.shrink(2.0)
        } else if p.nextstep {
            let frame = sheet.shrink(4.0);
            crate::nextstep::frame(ui.painter(), frame, p.surface_sidebar, crate::win2k::Edge::Sunken);
            frame.shrink(2.0)
        } else if p.win2k {
            let frame = sheet.shrink(4.0);
            crate::win2k::paint_bevel(ui.painter(), frame, crate::win2k::WINDOW, crate::win2k::Edge::Sunken);
            frame.shrink(2.0)
        } else {
            sheet.shrink(1.0)
        };
        well = ui.new_child(egui::UiBuilder::new().max_rect(inside));
        well.set_clip_rect(inside.intersect(ui.clip_rect()));
        &mut well
    } else {
        ui
    };
    let typing = ui.memory(|m| m.focused().is_some());
    let files_tree_active = state.explorer.active_tab == ExplorerTab::Files
        && state.config.explorer_files_view == crate::config::FilesViewMode::Tree
        && state.explorer.preview_path.is_none();
    if !typing && ui.rect_contains_pointer(rect) {
        let is_tree_line_arrow =
            files_tree_active && matches!(ScrollKey::pending(ui.ctx()), Some(ScrollKey::Line(_)));
        if !is_tree_line_arrow {
            let can_scroll = ui.data(|d| d.get_temp(Id::unique(CAN_SCROLL))).unwrap_or(true);
            scroll_with_key(ui, ui.available_height(), can_scroll);
        }
    }
    match state.explorer.active_tab {
        ExplorerTab::Files => files::show_files_tab(ui, state),
        ExplorerTab::Changes => show_changes_tab(ui, state),
        ExplorerTab::Tasks => tasks::show(ui, state, p),
        ExplorerTab::Disk => show_disk_tab(ui, state),
        ExplorerTab::Processes => processes::show(ui, state),
        ExplorerTab::Subagents => subagents::show(ui, state, p),
        ExplorerTab::Board => board::show(ui, state, p),
        ExplorerTab::Sortie => sortie::show(ui, state, p),
        ExplorerTab::Memory => memory::show(ui, state, p),
        ExplorerTab::Cua => {
            if state.active_view == ActiveView::Conversation
                && let Some(pane_id) = state
                    .split_layout
                    .as_ref()
                    .and_then(|layout| layout.pane_for_cua())
            {
                let focus_clicked = empty_state(
                    ui,
                    p,
                    Icon::Monitor,
                    "Computer Use is open in a split pane",
                    "Focus that pane, or bring it back here.",
                    Some(TextButton::new(ButtonKind::Primary, "Focus split pane")),
                );
                let move_here = ui
                    .vertical_centered(|ui| {
                        ui.add_space(8.0);
                        TextButton::new(ButtonKind::Secondary, "Show here instead")
                            .show(ui, p)
                            .clicked()
                    })
                    .inner;
                if focus_clicked {
                    state.focus_split_pane(pane_id);
                } else if move_here {
                    state.close_split_pane(pane_id);
                }
            } else {
                crate::ui::cua::show(ui, state, p);
            }
        }
    }
}

/// Shows the main scroll area of a tab, and keeps whether it can scroll for the keys of the next
/// frame.
pub(crate) fn tab_scroll<R>(
    ui: &mut Ui,
    key: &str,
    area: egui::ScrollArea,
    show: impl FnOnce(&mut Ui, egui::ScrollArea) -> egui::scroll_area::ScrollAreaOutput<R>,
) -> egui::scroll_area::ScrollAreaOutput<R> {
    let output = kept_scroll(ui, key, area, show);
    let can_scroll = output.content_size.y > output.inner_rect.height();
    ui.data_mut(|d| d.insert_temp(Id::unique(CAN_SCROLL), can_scroll));
    output
}

enum TabAction {
    None,
    Switch,
    Refresh,
    OpenCuaInTab,
    SplitCua(SplitAxis),
    OpenCuaInSplit,
    MoveCuaToPane(u64),
    ShowOnlyCua,
    CloseCuaPane(u64),
}

/// Draws the tab bar. Returns whether the user switched tabs or requested a manual refresh.
fn show_tabs(ui: &mut Ui, state: &mut AppState, p: &Palette) -> TabAction {
    let mut action = TabAction::None;
    show_bar(ui, BAR_HEIGHT, |ui| {
        let changes = state.explorer.diff_files.len();
        let (open_tasks, done_tasks, total_tasks) = tasks::explorer_task_totals(state);
        let processes = state.workspace_spawned_processes().len();
        let subagent_count = state.selected_subagent_count();
        let show_subagents = subagent_count > 0 || state.explorer.active_tab == ExplorerTab::Subagents;
        let board = (cfg!(not(target_arch = "wasm32"))
            && state.config.builtin_plugin_uis.uses_builtin_for("hexu-ui-shared-board"))
            || state.features().workspace_board || state.explorer.active_tab == ExplorerTab::Board;
        let board_unread = if state.explorer.active_tab == ExplorerTab::Board {
            0
        } else {
            state.board.unread_count()
        };
        let sortie = state.sortie_available() || state.explorer.active_tab == ExplorerTab::Sortie;
        let cua = state.cua_available() || state.explorer.active_tab == ExplorerTab::Cua;
        let memory = state.is_manager_chat_selected() || state.explorer.active_tab == ExplorerTab::Memory;
        let tasks_tip = if total_tasks > 0 && open_tasks > 0 {
            format!("Tasks ({open_tasks} open, {done_tasks}/{total_tasks} done)")
        } else if total_tasks > 0 {
            format!("Tasks ({done_tasks}/{total_tasks} done)")
        } else {
            "Tasks".to_owned()
        };
        let tabs = [
            (ExplorerTab::Memory, "Memory", state.manager.memory_count, Icon::Brain),
            (ExplorerTab::Files, "Files", 0, Icon::FolderOpen),
            (ExplorerTab::Changes, "Changes", changes, Icon::FileDiff),
            (ExplorerTab::Tasks, "Tasks", open_tasks, Icon::ListChecks),
            (ExplorerTab::Disk, "Disk", 0, Icon::HardDrive),
            (ExplorerTab::Processes, "Processes", processes, Icon::Cpu),
            (ExplorerTab::Subagents, "Agents", subagent_count, Icon::Bot),
            (ExplorerTab::Board, "Board", 0, Icon::MessageSquare),
            (ExplorerTab::Sortie, "Sortie", 0, Icon::Server),
            (ExplorerTab::Cua, "Computer Use", 0, Icon::Monitor),
        ];
        let is_shown = |tab: ExplorerTab| match tab {
            ExplorerTab::Memory => memory,
            ExplorerTab::Subagents => show_subagents,
            ExplorerTab::Board => board,
            ExplorerTab::Sortie => sortie,
            ExplorerTab::Cua => cua,
            _ => true,
        };
        let shown = tabs.into_iter().filter(|(tab, ..)| is_shown(*tab));
        let can_split_cua = state.explorer.active_tab == ExplorerTab::Cua
            && state.cua_available()
            && !(state.is_split_visible() && state.is_split_showing_cua());
        // The buttons at the end stay clear of the tabs.
        let buttons = if can_split_cua { CONTROL_HEIGHT * 2.0 + TabStyle::WIDE.gap } else { CONTROL_HEIGHT };
        let room = ui.available_width() - buttons;
        let fits = |style: &TabStyle| {
            let width = |tab, label, count| {
                let unread = if tab == ExplorerTab::Board { board_unread } else { 0 };
                TabText::new(ui, p, *style, label, count, unread).width(*style) + style.gap
            };
            shown.clone().map(|(tab, label, count, _)| width(tab, label, count)).sum::<f32>() <= room
        };
        // Show icons with names when all fit; otherwise names only, or icons only.
        let style = TabStyle::ALL.into_iter().find(fits);
        ui.spacing_mut().item_spacing.x = style.map_or(TabStyle::TIGHT_GAP, |style| style.gap);
        let icons = shown.clone().count() as f32;
        let has_small_icons = icons * (CONTROL_HEIGHT + TabStyle::TIGHT_GAP) > room;
        let pill = Pill::new(ui, Id::unique("explorer_pill"));
        for (tab, label, count, icon) in shown {
            let active = state.explorer.active_tab == tab;
            let unread = if tab == ExplorerTab::Board { board_unread } else { 0 };
            let tip_owned: String;
            let tip: &str = match tab {
                ExplorerTab::Memory => "Manager memory facts",
                ExplorerTab::Changes if count > 0 => {
                    tip_owned = format!("Changes ({})", crate::display::plural(count, "file"));
                    tip_owned.as_str()
                }
                ExplorerTab::Tasks => &tasks_tip,
                ExplorerTab::Processes if count > 0 => {
                    tip_owned = format!("Processes ({count} running)");
                    tip_owned.as_str()
                }
                ExplorerTab::Subagents => "Subagents and swarm workers",
                ExplorerTab::Board if unread > 0 => {
                    let noun = if unread == 1 { "message" } else { "messages" };
                    tip_owned = format!("Messaging board ({unread} new {noun})");
                    tip_owned.as_str()
                }
                ExplorerTab::Board => "Messaging board",
                ExplorerTab::Cua => "Screen, mouse and keyboard for agents",
                _ => label,
            };
            let draggable = tab == ExplorerTab::Cua && state.cua_available();
            let response = if let Some(style) = style {
                let sense = if draggable { Sense::click_and_drag() } else { Sense::click() };
                let button = tab_button(ui, p, &pill, style, icon, label, count, unread, active, sense);
                let show_tip = matches!(
                    tab,
                    ExplorerTab::Memory
                        | ExplorerTab::Tasks
                        | ExplorerTab::Subagents
                        | ExplorerTab::Board
                        | ExplorerTab::Cua
                ) || (!style.has_counts && count > 0);
                if show_tip {
                    tooltip(button, p, tip, None)
                } else {
                    button
                }
            } else {
                let button = IconButton::new(icon, tip).active(active);
                let button = if has_small_icons { button.small() } else { button };
                let button = if draggable { button.show_draggable(ui, p) } else { button.show(ui, p) };
                if unread > 0 {
                    paint_unread_corner_badge(ui, p, button.rect, unread);
                }
                button.widget_info(|| tab_widget_info(ui.is_enabled(), active, label, unread));
                button
            };
            if draggable {
                if response.is_pointer_button_down_on()
                    && ui.input(|i| i.pointer.primary_pressed())
                    && let Some(pos) =
                        ui.input(|i| i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()))
                {
                    let content = PaneContent::cua(state.selected_workspace_id.clone());
                    tab_drag::begin_content_press(
                        ui.ctx(),
                        state,
                        content,
                        pos,
                        pos - response.rect.min,
                    );
                } else if response.drag_started_by(egui::PointerButton::Primary)
                    && !tab_drag::is_tracking(ui.ctx())
                    && let Some(origin) = ui.input(|i| {
                        i.pointer
                            .press_origin()
                            .or_else(|| i.pointer.interact_pos())
                    })
                {
                    let content = PaneContent::cua(state.selected_workspace_id.clone());
                    tab_drag::begin_content_press(
                        ui.ctx(),
                        state,
                        content,
                        origin,
                        origin - response.rect.min,
                    );
                }
                let cua_pane = state
                    .split_layout
                    .as_ref()
                    .and_then(|layout| layout.pane_for_cua())
                    .filter(|_| state.is_split_visible());
                context_menu(&response, |ui| {
                    let row = |ui: &mut Ui, icon: Icon, label: &str| {
                        menu_row(
                            ui,
                            p,
                            MenuRow {
                                icon: Some(icon),
                                label,
                                ..Default::default()
                            },
                        )
                        .clicked()
                    };
                    if row(ui, Icon::ExternalLink, "Open in desktop tab") {
                        action = TabAction::OpenCuaInTab;
                    }
                    if row(ui, Icon::Columns2, "Split right") {
                        action = TabAction::SplitCua(SplitAxis::Horizontal);
                    }
                    if row(ui, Icon::Rows2, "Split down") {
                        action = TabAction::SplitCua(SplitAxis::Vertical);
                    }
                    if let Some(pane_id) = super::split::replace_rows(ui, state, p, cua_pane) {
                        action = TabAction::MoveCuaToPane(pane_id);
                    }
                    if let Some(pane_id) = cua_pane {
                        menu_separator(ui, p);
                        if row(ui, Icon::SquareMinus, "Show only this pane") {
                            action = TabAction::ShowOnlyCua;
                        }
                        if row(ui, Icon::X, "Close pane") {
                            action = TabAction::CloseCuaPane(pane_id);
                        }
                    }
                });
            }
            if response.clicked() && !active && !tab_drag::is_active(ui.ctx()) {
                state.explorer.active_tab = tab;
                if tab == ExplorerTab::Board && state.board.follow {
                    state.board.mark_read();
                }
                action = TabAction::Switch;
            }
        }
        pill.paint_styled(ui, p, 6, p.surface_sidebar_selected);
        if state.explorer.active_tab == ExplorerTab::Sortie {
            return;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if IconButton::new(Icon::RefreshCw, "Refresh")
                .show(ui, p)
                .clicked()
            {
                action = TabAction::Refresh;
            }
            if can_split_cua
                && IconButton::new(Icon::Columns2, "Open Computer Use in split pane")
                    .show(ui, p)
                    .clicked()
            {
                action = TabAction::OpenCuaInSplit;
            }
        });
    });
    if !p.classic_controls() {
        // The rule continues the top edge of the page beside it.
        hairline(ui, p);
    }
    action
}

/// Height of the bar under the tabs, its rule excluded.
pub(crate) fn sub_bar_height() -> f32 {
    ui_row(CONTROL_HEIGHT) + 12.0
}

/// A toolbar with a rule under it.
pub(crate) fn sub_bar(ui: &mut Ui, p: &Palette, height: f32, content: impl FnOnce(&mut Ui)) {
    show_bar(ui, height, content);
    hairline(ui, p);
}

fn theme_radius(p: &Palette, modern: u8) -> CornerRadius {
    if p.macos9 || p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(modern.min(4))
    } else {
        CornerRadius::same(modern)
    }
}

fn show_bar(ui: &mut Ui, height: f32, content: impl FnOnce(&mut Ui)) {
    let control_h = ui_row(CONTROL_HEIGHT);
    let size = Vec2::new(ui.available_width(), height);
    let (bar, _) = ui.allocate_exact_size(size, Sense::hover());
    // Exact control height (matches inner scroll area height).
    let row = Vec2::new((bar.width() - 2.0 * MARGIN).max(0.0), control_h);
    // Rounds down the page, which lines the tabs up with the main tab bar.
    let center = if height == BAR_HEIGHT { bar_center(ui, bar) } else { bar.center().y };
    let top = (center - control_h * 0.5).round_to_pixels(ui.pixels_per_point());
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_size(Pos2::new(bar.left() + MARGIN, top), row))
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.spacing_mut().item_spacing.x = 4.0;
    content(&mut child);
}

const UNREAD_HEIGHT: f32 = 16.0;
const TAB_ICON_SIZE: f32 = 14.0;

/// How much room the tabs take.
#[derive(Clone, Copy)]
struct TabStyle {
    font_size: f32,
    /// The room beside the content of a tab.
    pad: f32,
    /// The room between the icon and the name of a tab, when icons are shown.
    icon_gap: f32,
    /// The room between the name of a tab and its count.
    count_gap: f32,
    /// The room between two tabs.
    gap: f32,
    has_icons: bool,
    has_counts: bool,
}

impl TabStyle {
    const TIGHT_GAP: f32 = 2.0;
    const ICONS_WIDE: Self = Self {
        font_size: 13.0,
        pad: 10.0,
        icon_gap: 6.0,
        count_gap: 6.0,
        gap: 4.0,
        has_icons: true,
        has_counts: true,
    };
    const ICONS_COMPACT: Self = Self {
        pad: 7.0,
        icon_gap: 5.0,
        count_gap: 4.0,
        gap: Self::TIGHT_GAP,
        ..Self::ICONS_WIDE
    };
    const WIDE: Self = Self { has_icons: false, icon_gap: 0.0, ..Self::ICONS_WIDE };
    const COMPACT: Self = Self { pad: 6.0, count_gap: 4.0, gap: Self::TIGHT_GAP, ..Self::WIDE };
    const NO_COUNTS: Self = Self { has_counts: false, ..Self::COMPACT };
    const SMALL: Self = Self { font_size: 12.0, pad: 3.5, ..Self::NO_COUNTS };
    /// From the widest to the narrowest.
    const ALL: [Self; 6] = [
        Self::ICONS_WIDE,
        Self::ICONS_COMPACT,
        Self::WIDE,
        Self::COMPACT,
        Self::NO_COUNTS,
        Self::SMALL,
    ];

    fn icon_width(self) -> f32 {
        if self.has_icons { TAB_ICON_SIZE + self.icon_gap } else { 0.0 }
    }
}

/// The name of a tab, and its count or the number of its new messages.
struct TabText {
    name: Arc<Galley>,
    count: Option<Arc<Galley>>,
    unread: Option<Arc<Galley>>,
}

impl TabText {
    fn new(ui: &Ui, p: &Palette, style: TabStyle, label: &str, count: usize, unread: usize) -> Self {
        let galley = |text: &str, weight, size, color| {
            cached_no_wrap_galley(ui.painter(), text, ui_font(weight, size), color)
        };
        Self {
            name: galley(label, Weight::Medium, style.font_size, Color32::PLACEHOLDER),
            count: (unread == 0 && count > 0 && style.has_counts)
                .then(|| galley(&count.to_string(), Weight::Regular, 12.0, p.foreground_extra_muted)),
            unread: (unread > 0)
                .then(|| galley(&unread_text(unread), Weight::SemiBold, 10.5, p.on_accent(p.accent))),
        }
    }

    fn width(&self, style: TabStyle) -> f32 {
        let count = self.count.as_ref().map(|galley| galley.size().x);
        let unread_h = ui_row(UNREAD_HEIGHT);
        let unread = self.unread.as_ref().map(|galley| unread_width(galley, unread_h));
        (style.icon_width()
            + self.name.size().x
            + count.or(unread).map_or(0.0, |width| width + style.count_gap)
            + style.pad * 2.0)
            .ceil()
    }
}

fn unread_text(count: usize) -> String {
    if count > 99 { "99+".to_owned() } else { count.to_string() }
}

/// A circle for one digit, a pill for more.
fn unread_width(galley: &Galley, height: f32) -> f32 {
    (galley.size().x + height * 0.5).max(height)
}

fn paint_unread(ui: &Ui, p: &Palette, rect: Rect, galley: Arc<Galley>) {
    let ink = p.on_accent(p.accent);
    ui.painter().rect_filled(rect, rect.height() * 0.5, p.accent);
    let at = Pos2::new(
        rect.center().x - galley.size().x * 0.5,
        row_galley_top(ui.painter(), rect.center().y, &galley),
    );
    ui.painter().galley(at, galley, ink);
}

/// The number of new messages at the corner of an icon.
fn paint_unread_corner_badge(ui: &Ui, p: &Palette, icon_rect: Rect, unread: usize) {
    const HEIGHT: f32 = 13.0;
    let height = ui_row(HEIGHT);
    let font = ui_font(Weight::SemiBold, 9.5);
    let galley = cached_no_wrap_galley(ui.painter(), &unread_text(unread), font, p.on_accent(p.accent));
    let size = Vec2::new(unread_width(&galley, height), height);
    let center = Pos2::new(icon_rect.right() - 3.0, icon_rect.top() + 5.0);
    let min = (center - size * 0.5).round_to_pixels(ui.pixels_per_point());
    let rect = Rect::from_min_size(min, size);
    paint_unread(ui, p, rect, galley);
}

fn tab_widget_info(enabled: bool, active: bool, label: &str, unread: usize) -> egui::WidgetInfo {
    let spoken = if unread > 0 {
        let noun = if unread == 1 { "message" } else { "messages" };
        format!("{label}, {unread} new {noun}")
    } else {
        label.to_owned()
    };
    egui::WidgetInfo::selected(egui::Role::RadioButton, enabled, active, spoken)
}

#[allow(clippy::too_many_arguments)]
fn tab_button(
    ui: &mut Ui,
    p: &Palette,
    pill: &Pill,
    style: TabStyle,
    icon: Icon,
    label: &str,
    count: usize,
    unread: usize,
    active: bool,
    sense: Sense,
) -> Response {
    let text = TabText::new(ui, p, style, label, count, unread);
    let label_w = text.name.size().x;
    let size = Vec2::new(text.width(style), ui_row(CONTROL_HEIGHT));
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let hovered = resp.hovered() || resp.has_focus();
    if p.classic_controls() {
        super::tabs::paint_classic_tab(ui, p, rect, active, hovered, p.surface_sidebar);
        if p.winxp || p.macos9 || p.nextstep {
            paint_focus_ring(ui, p, rect.shrink(2.0), &resp);
        }
    } else {
        let bare = !active || pill.select(ui, resp.id, rect);
        paint_hover(ui, p, resp.id, rect, CornerRadius::same(6), hovered && bare);
        paint_focus_ring(ui, p, rect, &resp);
    }
    let color = if active || hovered {
        p.foreground
    } else {
        p.foreground_muted
    };
    let cy = rect.center().y;
    let mut left = rect.left() + style.pad;
    if style.has_icons {
        let icon_center = Pos2::new(left + TAB_ICON_SIZE * 0.5, cy);
        paint_icon(ui, icon, icon_center, TAB_ICON_SIZE, color);
        left += style.icon_width();
    }
    let at = Pos2::new(left, row_galley_top(ui.painter(), cy, &text.name));
    ui.painter()
        .galley_with_override_text_color(at, text.name, color);
    left += label_w + style.count_gap;
    if let Some(galley) = text.unread {
        let unread_h = ui_row(UNREAD_HEIGHT);
        let size = Vec2::new(unread_width(&galley, unread_h), unread_h);
        let rect = Rect::from_min_size(Pos2::new(left, (cy - unread_h * 0.5).round()), size);
        paint_unread(ui, p, rect, galley);
    } else if let Some(galley) = text.count {
        let at = Pos2::new(left, row_galley_top(ui.painter(), cy, &galley));
        ui.painter().galley(at, galley, p.foreground_extra_muted);
    }
    resp.widget_info(|| tab_widget_info(ui.is_enabled(), active, label, unread));
    resp
}

pub(super) fn show_error(ui: &mut Ui, p: &Palette, message: &str) {
    empty_state(ui, p, Icon::CircleAlert, "Could not load", message, None);
}

/// Says what is loading, or why nothing can load.
pub(super) fn show_waiting(ui: &mut Ui, p: &Palette, connection: &ConnectionState, text: &str) {
    match connection {
        ConnectionState::Disconnected(reason) => {
            empty_state(ui, p, Icon::Plug, "Not connected", reason, None);
        }
        _ => show_loading(ui, p, text),
    }
}

pub(super) fn show_loading(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add_space((ui.available_height() * 0.46 - 20.0).max(24.0));
    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
        let time = ui.input(|i| i.time);
        paint_spinner(ui.painter(), rect.center(), 8.0, p.foreground_muted, time);
        if crate::motion::is_on() {
            ui.ctx().request_repaint();
        }
        ui.add_space(8.0);
        ui.label(muted(p, text));
    });
}

// ---------------------------------------------------------------------------
// Files preview
// ---------------------------------------------------------------------------

/// Has the panel make room for the name of a file and the folder after it.
fn lacks_for_file(painter: &Painter, name: &str, dir: &str, room: f32) {
    fit::lacks(painter, |width| {
        let name = width(name, &ui_font(Weight::Medium, 13.0));
        let dir = if dir.is_empty() { 0.0 } else { 8.0 + width(dir, &ui_font(Weight::Regular, 12.0)) };
        name + dir - room
    });
}

fn has_extension(path: &str, extensions: &[&str]) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| extensions.iter().any(|e| ext.eq_ignore_ascii_case(e)))
}

pub fn is_raster_image_path(path: &str) -> bool {
    has_extension(path, &["png", "jpg", "jpeg", "webp", "gif"])
}

pub(super) fn show_file_preview(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    let Some(path) = state.explorer.preview_path.clone() else {
        return;
    };
    let content = &state.explorer.preview_content;
    let is_image = is_raster_image_path(&path);
    let is_loading = !is_image
        && state.explorer.preview_error.is_none()
        && state.explorer.preview_request.is_some()
        && content.is_empty();
    let can_copy = !is_image
        && state.explorer.preview_error.is_none()
        && !is_loading
        && !content.is_empty();
    let mut back = false;
    sub_bar(ui, &p, sub_bar_height(), |ui| {
        back = IconButton::new(Icon::ArrowLeft, "Back to files")
            .show(ui, &p)
            .clicked();
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", &path));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if can_copy {
                copy_button(ui, &p, "Copy file", content);
                ui.add_space(4.0);
            }
            let rect = ui.available_rect_before_wrap();
            let header_resp = ui.interact(rect, ui.scope_id().with("preview_header_path"), Sense::hover());
            let cy = rect.center().y;
            if rect.width() >= 20.0 {
                let icon_at = Pos2::new(rect.left() + 12.0, cy);
                paint_file_icon(ui, FileIcon::for_name(name), icon_at, 16.0);
            }
            let left = rect.left() + 28.0;
            let font = ui_font(Weight::Medium, 13.0);
            let width = (rect.right() - left - 4.0).max(0.0);
            lacks_for_file(ui.painter(), name, dir, width);
            let name_w =
                paint_truncated_text(ui.painter(), left, cy, width, name, font, p.foreground);
            if !dir.is_empty() && width > name_w + 16.0 {
                paint_path(
                    ui.painter(),
                    left + name_w + 8.0,
                    cy,
                    (width - name_w - 8.0).max(0.0),
                    dir,
                    ui_font(Weight::Regular, 12.0),
                    p.foreground_extra_muted,
                );
            }
            tooltip(header_resp, &p, &path, None);
        });
    });

    let code_size = state.config.code_font_size;
    let cwd = state.explorer.current_cwd.as_str();
    if let Some(error) = &state.explorer.preview_error {
        show_error(ui, &p, error);
    } else if is_loading {
        show_waiting(ui, &p, &state.connection, "Loading file");
    } else if is_image {
        let bounds =
            crate::media::explorer_image_bounds(ui.available_width() - 2.0 * FILE_PREVIEW_MARGIN);
        let revision = state.explorer.file_listing_revision;
        media_scroll(ui, &path, |ui, width| {
            crate::media::show_explorer_image(ui, &p, &path, cwd, revision, width, bounds);
        });
    } else if content.is_empty() {
        empty_state(ui, &p, Icon::FileText, "Empty file", &path, None);
    } else if has_extension(&path, &["svg"]) {
        media_scroll(ui, &path, |ui, _| {
            crate::media::show_inline_svg(ui, ("explorer_svg", &path), content, &p, code_size);
        });
    } else if has_extension(&path, &["mmd", "mermaid"]) {
        let file_name = path.rsplit('/').next().unwrap_or(&path);
        media_scroll(ui, &path, |ui, _| {
            crate::mermaid::show_mermaid_viewer(
                ui,
                ("explorer_mermaid", &path),
                content,
                Some(file_name),
                &p,
                code_size,
            );
        });
    } else if has_extension(&path, &["html", "htm"]) {
        let full_path = std::path::Path::new(cwd).join(&path);
        let full_path = full_path.to_string_lossy();
        media_scroll(ui, &path, |ui, _| {
            crate::media::show_html_viewer(
                ui,
                ("explorer_html", &path),
                content,
                Some(&full_path),
                &p,
                code_size,
            );
        });
    } else {
        let jump_line = state
            .explorer
            .preview_scroll_line
            .take_if(|(p, _)| *p == path)
            .map(|(_, l)| l);
        let highlight_line = state
            .explorer
            .preview_highlight_line
            .as_ref()
            .filter(|(p, _)| *p == path)
            .map(|(_, l)| *l);
        show_source_at(ui, &p, view_id(), &path, content, code_size, jump_line, highlight_line);
    }
    if back {
        state.explorer.preview_request = None;
        state.explorer.preview_path = None;
        state.explorer.preview_error = None;
        state.explorer.preview_scroll_line = None;
        state.explorer.preview_highlight_line = None;
    }
}

/// Highlighted line-numbered text preview cached under `id`.
pub fn show_source(ui: &mut Ui, p: &Palette, id: Id, path: &str, content: &str, font_size: f32) {
    show_source_range(ui, p, id, path, content, font_size, None, None);
}

#[allow(clippy::too_many_arguments)]
fn show_source_at(
    ui: &mut Ui,
    p: &Palette,
    id: Id,
    path: &str,
    content: &str,
    font_size: f32,
    scroll_to_line: Option<u32>,
    highlight_line: Option<u32>,
) {
    show_source_range(
        ui,
        p,
        id,
        path,
        content,
        font_size,
        scroll_to_line,
        highlight_line.map(|l| (l, l)),
    );
}

/// Highlighted line-numbered text preview cached under `id`, optionally scrolling to a 1-based
/// line and highlighting an inclusive 1-based line range `(start, end)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_source_range(
    ui: &mut Ui,
    p: &Palette,
    id: Id,
    path: &str,
    content: &str,
    font_size: f32,
    scroll_to_line: Option<u32>,
    highlight_range: Option<(u32, u32)>,
) {
    with_explorer_state(id, |view| {
        let cache = &mut view.preview_cache;
        cache.ensure_fresh(path, content);
        if cache.needs_colours() && is_ready(language_of(path), content, ui.ctx()) {
            let row_h = line_height(font_size, ui.spacing().item_spacing.y).max(1.0);
            let visible_rows = (ui.available_height() / row_h).ceil().max(1.0) as usize + 8;
            let scroll_target = scroll_to_line.map_or(0, |l| l as usize);
            let target = (scroll_target + visible_rows).max(cache.highlighted_count() + visible_rows);
            if cache.highlight_up_to(target, HIGHLIGHT_BUDGET) {
                ui.ctx().request_repaint();
            }
        }
        show_code(
            ui,
            p,
            path,
            font_size,
            cache.lines(),
            cache.max_columns(),
            scroll_to_line,
            highlight_range,
        );
    });
}

const FILE_PREVIEW_MARGIN: f32 = 12.0;

fn media_scroll(ui: &mut Ui, path: &str, content: impl FnOnce(&mut Ui, f32)) {
    // It fills any width, so the panel gets no narrower.
    fit::lacks(ui.painter(), |_| 0.0);
    let area = egui::ScrollArea::vertical().auto_shrink([false, false]);
    tab_scroll(ui, &format!("preview/{path}"), area, |ui, area| {
        area.show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(egui::Margin::same(FILE_PREVIEW_MARGIN as i8))
                .show(ui, |ui| {
                    let width = ui.available_width();
                    content(ui, width);
                });
        })
    });
}

/// Sizes shared by the code, diff and terminal rows.
struct CodeMetrics {
    font: FontId,
    row_height: f32,
    column_width: f32,
}

impl CodeMetrics {
    fn new(ui: &Ui, font_size: f32, spacing: f32) -> Self {
        let font = FontId::monospace(font_size);
        let column_width = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
        Self {
            row_height: line_height(font_size, spacing),
            font,
            column_width,
        }
    }

    /// Width of a line that is not wrapped, of which `width` measures a short one.
    fn line_width(&self, text: &str, width: &dyn Fn(&str, &FontId) -> f32) -> f32 {
        if text.is_ascii() || text.len() > LONG_LINE_SLICE_BYTES {
            display_columns(text) as f32 * self.column_width
        } else {
            width(text, &self.font)
        }
    }

    /// Gutter width for line numbers up to `last`.
    fn gutter(&self, last: usize) -> f32 {
        let digits = last.max(1).ilog10() + 1;
        (digits.max(2) as f32 * self.column_width + 20.0).ceil()
    }

    fn paint_number(&self, painter: &Painter, right: f32, cy: f32, number: usize, p: &Palette) {
        let mut buf = [0u8; 20];
        let text = format_usize(number, &mut buf);
        let color = p.foreground_extra_muted;
        let galley = cached_no_wrap_galley(painter, text, self.font.clone(), color);
        let x = right - 8.0 - galley.size().x;
        painter.galley(Pos2::new(x, code_top(cy, galley.size().y)), galley, color);
    }
}

#[inline]
fn format_usize(mut n: usize, buf: &mut [u8; 20]) -> &str {
    let mut i = buf.len();
    if n == 0 {
        i -= 1;
        buf[i] = b'0';
    } else {
        while n > 0 {
            i -= 1;
            buf[i] = b'0' + (n % 10) as u8;
            n /= 10;
        }
    }
    // SAFETY: `buf[i..]` contains only ASCII digits.
    unsafe { std::str::from_utf8_unchecked(&buf[i..]) }
}

/// Horizontal slice of a long line covering the visible viewport columns plus margin.
struct LineWindow<'a> {
    slice: &'a str,
    start_col: usize,
    total_cols: usize,
}

const LONG_LINE_SLICE_BYTES: usize = 512;
const HORIZONTAL_WINDOW_MARGIN_COLS: usize = 32;

fn visible_line_window<'a>(
    content: &'a str,
    scroll_x: f32,
    view_width: f32,
    column_width: f32,
) -> Option<LineWindow<'a>> {
    if content.len() <= LONG_LINE_SLICE_BYTES || column_width <= 0.0 {
        return None;
    }
    let first_col = ((scroll_x / column_width).floor().max(0.0) as usize)
        .saturating_sub(HORIZONTAL_WINDOW_MARGIN_COLS);
    let last_col = (((scroll_x + view_width.max(0.0)) / column_width).ceil().max(0.0) as usize)
        .saturating_add(HORIZONTAL_WINDOW_MARGIN_COLS);

    let bytes = content.as_bytes();
    if bytes.is_ascii() && !bytes.contains(&b'\t') {
        let total_cols = bytes.len();
        let start = first_col.min(total_cols);
        let end = last_col.min(total_cols).max(start);
        return Some(LineWindow {
            slice: &content[start..end],
            start_col: start,
            total_cols,
        });
    }

    let mut col = 0usize;
    let mut start_byte = content.len();
    let mut start_col = 0usize;
    let mut end_byte = content.len();
    let mut found_start = false;
    for (byte_idx, ch) in content.char_indices() {
        let w = if ch == '\t' { 4 } else { 1 };
        if !found_start && col + w > first_col {
            start_byte = byte_idx;
            start_col = col;
            found_start = true;
        }
        col += w;
        if col >= last_col && end_byte == content.len() {
            end_byte = byte_idx + ch.len_utf8();
        }
    }
    if !found_start {
        start_byte = content.len();
        start_col = col;
        end_byte = content.len();
    } else if end_byte < start_byte {
        end_byte = start_byte;
    }
    Some(LineWindow {
        slice: &content[start_byte..end_byte],
        start_col,
        total_cols: col,
    })
}

/// Line-numbered source (gutter stays fixed during horizontal scroll).
#[allow(clippy::too_many_arguments)]
fn show_code(
    ui: &mut Ui,
    p: &Palette,
    path: &str,
    font_size: f32,
    lines: &[PreviewLine],
    max_columns: usize,
    scroll_to_line: Option<u32>,
    highlight_range: Option<(u32, u32)>,
) {
    let metrics = CodeMetrics::new(ui, font_size, 1.5);
    let gutter = metrics.gutter(lines.len());
    super::glass::paint_code_plate(ui.painter(), ui.available_rect_before_wrap(), p);
    ui.add_space(4.0);
    let view = ui.available_rect_before_wrap();
    let code_w = gutter + max_columns as f32 * metrics.column_width + 16.0;
    let width = view.width().max(code_w.ceil());
    let mut area = egui::ScrollArea::both().auto_shrink([false, false]);
    if let Some(target) = scroll_to_line.filter(|&l| l > 0) {
        let target_y = ((target.saturating_sub(1) as f32) * metrics.row_height - view.height() * 0.35).max(0.0);
        area = area.vertical_scroll_offset(target_y);
    }
    tab_scroll(ui, &format!("preview/{path}"), area, |ui, area| {
        show_with_end_fades(ui, area, |ui, viewport| {
            ui.set_min_size(Vec2::new(width, lines.len() as f32 * metrics.row_height));
            let origin = ui.max_rect().min;
            let first = (viewport.top() / metrics.row_height).max(0.0) as usize;
            let scroll_x = view.left() - origin.x;
            for (index, line) in lines.iter().enumerate().skip(first) {
                let top = index as f32 * metrics.row_height;
                if top > viewport.bottom() {
                    break;
                }
                let top = origin.y + top;
                let row = Rect::from_x_y_ranges(view.x_range(), top..=top + metrics.row_height);
                let line_no = (index + 1) as u32;
                let highlighted = highlight_range.is_some_and(|(start, end)| line_no >= start && line_no <= end);
                let row_p = p.when_selected(highlighted);
                if highlighted {
                    ui.painter().rect_filled(row, 0.0, p.surface_selected);
                    let edge = row.with_max_x(row.left() + 2.0);
                    ui.painter().rect_filled(edge, 0.0, row_p.accent_text());
                }
                let row_fill = if highlighted { p.surface_selected } else { Color32::TRANSPARENT };
                let number_right = view.left() + gutter - 4.0;
                metrics.paint_number(ui.painter(), number_right, row.center().y, index + 1, &row_p);
                let rect = row.with_min_x(view.left() + gutter);
                fit::lacks(ui.painter(), |width| metrics.line_width(&line.text, width) + 16.0 - rect.width());
                if let Some(win) =
                    visible_line_window(&line.text, scroll_x, rect.width(), metrics.column_width)
                {
                    let galley = cached_no_wrap_galley(
                        ui.painter(),
                        win.slice,
                        metrics.font.clone(),
                        row_p.foreground,
                    );
                    paint_code_window(
                        ui,
                        rect,
                        scroll_x,
                        win.start_col as f32 * metrics.column_width,
                        win.total_cols as f32 * metrics.column_width,
                        galley,
                        row_p.foreground,
                        row_fill,
                    );
                } else {
                    let galley = preview_galley(ui, line, &metrics.font, &row_p);
                    paint_code(ui, rect, scroll_x, galley, row_p.foreground, row_fill);
                }
            }
        })
    });
}

/// Where a line of code and its number start in a row around `center`.
fn code_top(center: f32, line_height: f32) -> f32 {
    center - line_height * 0.5
}

/// Paints code line segment in `rect` with `fill`, shifted by `scroll_x`.
fn paint_code(ui: &Ui, rect: Rect, scroll_x: f32, galley: Arc<Galley>, color: Color32, fill: Color32) {
    let size = galley.size();
    let at = Pos2::new(rect.left() - scroll_x, code_top(rect.center().y, size.y));
    ui.painter()
        .with_clip_rect(rect.intersect(ui.clip_rect()))
        .galley(at, galley, color);
    paint_text_fades(ui, rect, Rangef::new(at.x, at.x + size.x), fill);
}

#[allow(clippy::too_many_arguments)]
fn paint_code_window(
    ui: &Ui,
    rect: Rect,
    scroll_x: f32,
    offset_x: f32,
    total_width: f32,
    galley: Arc<Galley>,
    color: Color32,
    fill: Color32,
) {
    let size = galley.size();
    let line_left = rect.left() - scroll_x;
    let at = Pos2::new(line_left + offset_x, code_top(rect.center().y, size.y));
    ui.painter()
        .with_clip_rect(rect.intersect(ui.clip_rect()))
        .galley(at, galley, color);
    paint_text_fades(ui, rect, Rangef::new(line_left, line_left + total_width), fill);
}

const MAX_PREVIEW_GALLEY_HALF: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct PreviewGalleyKey {
    text_hash: u64,
    text_len: usize,
    spans_hash: u64,
    spans_len: usize,
    palette_hash: u64,
    dark: bool,
    foreground: [u8; 4],
    font_size_bits: u32,
    font_family_hash: u64,
    ppp_bits: u32,
    atlas_resets: u32,
    ctx_uid: u64,
}

#[derive(Default)]
struct PreviewGalleyCache {
    current: std::collections::HashMap<PreviewGalleyKey, Arc<Galley>, FxBuildHasher>,
    previous: std::collections::HashMap<PreviewGalleyKey, Arc<Galley>, FxBuildHasher>,
}

impl PreviewGalleyCache {
    fn get(&mut self, key: &PreviewGalleyKey) -> Option<Arc<Galley>> {
        if let Some(galley) = self.current.get(key) {
            return Some(Arc::clone(galley));
        }
        if let Some(galley) = self.previous.remove(key) {
            self.insert(*key, Arc::clone(&galley));
            return Some(galley);
        }
        None
    }

    fn insert(&mut self, key: PreviewGalleyKey, galley: Arc<Galley>) {
        if self.current.len() >= MAX_PREVIEW_GALLEY_HALF {
            self.previous = std::mem::take(&mut self.current);
        }
        self.current.insert(key, galley);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.current.len() + self.previous.len()
    }
}

thread_local! {
    static PREVIEW_GALLEY_CACHE: std::cell::RefCell<PreviewGalleyCache> =
        std::cell::RefCell::new(PreviewGalleyCache::default());
}

#[cfg(test)]
thread_local! {
    static PREVIEW_GALLEY_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PREVIEW_GALLEY_MISSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn preview_galley_key(ui: &Ui, line: &PreviewLine, font: &FontId, p: &Palette) -> PreviewGalleyKey {
    use std::hash::{Hash as _, Hasher as _};
    let mut text_h = FxHasher::default();
    line.text.hash(&mut text_h);
    let mut spans_h = FxHasher::default();
    for span in &line.spans {
        span.range.start.hash(&mut spans_h);
        span.range.end.hash(&mut spans_h);
        (span.token as u8).hash(&mut spans_h);
    }
    let mut pal_h = FxHasher::default();
    p.hash(&mut pal_h);
    let mut fam_h = FxHasher::default();
    font.family.hash(&mut fam_h);
    let (ppp_bits, atlas_resets) = frame_render_metrics(ui.ctx());
    PreviewGalleyKey {
        text_hash: text_h.finish(),
        text_len: line.text.len(),
        spans_hash: spans_h.finish(),
        spans_len: line.spans.len(),
        palette_hash: pal_h.finish(),
        dark: p.dark,
        foreground: p.foreground.to_array(),
        font_size_bits: font.size.to_bits(),
        font_family_hash: fam_h.finish(),
        ppp_bits,
        atlas_resets,
        ctx_uid: frame_ctx_uid(),
    }
}

fn preview_galley(ui: &Ui, line: &PreviewLine, font: &FontId, p: &Palette) -> Arc<Galley> {
    if line.spans.is_empty() {
        return cached_no_wrap_galley(ui.painter(), &line.text, font.clone(), p.foreground);
    }
    let key = preview_galley_key(ui, line, font, p);
    PREVIEW_GALLEY_CACHE.with(|cell| {
        if let Some(galley) = cell.borrow_mut().get(&key) {
            #[cfg(test)]
            PREVIEW_GALLEY_HITS.set(PREVIEW_GALLEY_HITS.get() + 1);
            return galley;
        }
        #[cfg(test)]
        PREVIEW_GALLEY_MISSES.set(PREVIEW_GALLEY_MISSES.get() + 1);
        let mut job = LayoutJob::default();
        job.wrap.max_width = f32::INFINITY;
        let format = TextFormat {
            font_id: font.clone(),
            ..Default::default()
        };
        append_line(&mut job, &line.text, &line.spans, &format, p);
        let galley = ui.painter().layout_job(job);
        cell.borrow_mut().insert(key, Arc::clone(&galley));
        galley
    })
}

// ---------------------------------------------------------------------------
// Changes
// ---------------------------------------------------------------------------

pub(super) const TREE_LEFT_PAD: f32 = 12.0;
pub(super) const TREE_INDENT_STEP: f32 = 16.0;
const TREE_ICON_SLOT: f32 = 16.0;
const TREE_ICON_GAP: f32 = 8.0;
const MINIMAP_GUTTER: f32 = 10.0;

enum ChangeTreeAction {
    ToggleFolder(String),
    CollapseSubtree(String),
    SelectFile(String),
    ToggleReviewed(String),
    OpenFile(String),
    CopyRelative(String),
    CopyFull(String),
    File(FileAction),
}

/// Returns whether the button was clicked.
fn whitespace_button(ui: &mut Ui, p: &Palette, hidden: bool) -> bool {
    let label = if hidden { "Show whitespace changes" } else { "Hide whitespace changes" };
    IconButton::new(Icon::Pilcrow, label).active(hidden).show(ui, p).clicked()
}

fn toggle_whitespace(state: &mut AppState) {
    state.config.hide_whitespace = !state.config.hide_whitespace;
    state.config.save();
    state.refresh_explorer_for_selected();
}

fn show_diff_scope_select(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    picked: &mut Option<DiffScope>,
) {
    let scope = state.explorer.diff_scope;
    let status = state
        .selected_directory()
        .and_then(|dir| state.checkout_statuses.get(dir));
    let has_base = status.is_some_and(|s| s.comparison_base_ref.is_some());
    let base_label = status.and_then(|s| s.base_ref_label());
    let branch_label = status
        .and_then(|s| s.current_branch.as_deref())
        .or_else(|| {
            state
                .selected_workspace_id
                .as_deref()
                .and_then(|id| state.workspaces.get(id))
                .and_then(|ws| ws.branch.as_deref())
        })
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let all_detail = base_label
        .map(|base| format!("vs {base}"))
        .unwrap_or_default();
    let committed_detail = match (branch_label, base_label) {
        (Some(branch), Some(base)) if branch != base => format!("{branch} → {base}"),
        (_, Some(base)) => format!("vs {base}"),
        _ => String::new(),
    };

    let style = SelectStyle {
        tooltip: "Choose which git changes to show",
        max_text_width: (ui.available_width() - 36.0).clamp(48.0, 120.0),
        menu_width: 240.0,
        ..Default::default()
    };
    select(ui, p, "changes_diff_scope", scope.label(), style, |ui| {
        if menu_row(
            ui,
            p,
            MenuRow {
                label: DiffScope::All.label(),
                detail: &all_detail,
                selected: scope == DiffScope::All,
                ..Default::default()
            },
        )
        .clicked()
        {
            *picked = Some(DiffScope::All);
        }
        if menu_row(
            ui,
            p,
            MenuRow {
                label: DiffScope::Uncommitted.label(),
                detail: "Working tree",
                selected: scope == DiffScope::Uncommitted,
                ..Default::default()
            },
        )
        .clicked()
        {
            *picked = Some(DiffScope::Uncommitted);
        }
        if has_base || scope == DiffScope::Committed {
            if menu_row(
                ui,
                p,
                MenuRow {
                    label: DiffScope::Committed.label(),
                    detail: &committed_detail,
                    selected: scope == DiffScope::Committed,
                    ..Default::default()
                },
            )
            .clicked()
            {
                *picked = Some(DiffScope::Committed);
            }
        }
    });
}

/// Renders the Changes top scope bar (Workspace / Turn edits + git diff scope selector) and,
/// when Turn edits is active, renders that view and returns `true`.
fn show_changes_header_or_turn_edits(ui: &mut Ui, state: &mut AppState) -> bool {
    use super::timeline::{DetailStyle, paint_diff_stats, relative_path, show_diff};
    use crate::state::TimelineRowKind;

    let p = state.palette;
    let has_workspace = state.selected_directory().is_some();
    let agent = state
        .selected_agent_id
        .as_deref()
        .filter(|_| state.viewing_provider_subagent.is_none())
        .filter(|id| state.timelines.get(*id).is_some_and(|h| !h.rows.is_empty()))
        .map(ToOwned::to_owned);

    if agent.is_none() && !has_workspace {
        return false;
    }

    let key = agent
        .as_deref()
        .map(|id| ui.make_persistent_id(("review_turn", &state.daemon_url, id)));
    let mut selected = key.and_then(|k| ui.data(|d| d.get_temp::<u64>(k)));
    let mut picked_scope: Option<DiffScope> = None;

    let is_user = |row: &crate::state::TimelineRow| matches!(row.kind, TimelineRowKind::User { .. });
    sub_bar(ui, &p, sub_bar_height(), |ui| {
        if let Some(ref agent_id) = agent
            && let Some(history) = state.timelines.get(agent_id)
        {
            let rows = &history.rows;
            let scopes = [(false, "Workspace"), (true, "Turn edits")];
            if let Some(turn) = segmented_control(ui, &p, &scopes, selected.is_some()) {
                selected = if turn { rows.iter().rfind(|r| is_user(r)).map(|r| r.id) } else { None };
            }
            if let Some(id) = selected {
                let Some(at) = rows.iter().rposition(|r| r.id == id) else {
                    selected = None;
                    return;
                };
                let prev_row = rows[..at].iter().rfind(|r| is_user(r)).map(|r| r.id);
                let next_row = rows[at + 1..].iter().find(|r| is_user(r)).map(|r| r.id);
                if ui
                    .add_enabled_ui(prev_row.is_some(), |ui| {
                        IconButton::new(Icon::ChevronLeft, "Previous turn").show(ui, &p)
                    })
                    .inner
                    .clicked()
                    && let Some(prev_id) = prev_row
                {
                    selected = Some(prev_id);
                }
                if ui
                    .add_enabled_ui(next_row.is_some(), |ui| {
                        IconButton::new(Icon::ChevronRight, "Next turn").show(ui, &p)
                    })
                    .inner
                    .clicked()
                    && let Some(next_id) = next_row
                {
                    selected = Some(next_id);
                }
            } else if has_workspace {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    show_diff_scope_select(ui, state, &p, &mut picked_scope);
                });
            }
        } else if has_workspace {
            show_diff_scope_select(ui, state, &p, &mut picked_scope);
        }
    });

    if let Some(scope) = picked_scope {
        state.set_diff_scope(scope);
    }

    let (Some(agent_id), Some(key)) = (agent, key) else {
        return false;
    };
    let Some(id) = selected else {
        ui.data_mut(|d| d.remove::<u64>(key));
        return false;
    };
    ui.data_mut(|d| d.insert_temp(key, id));
    let Some(history) = state.timelines.get(&agent_id) else {
        return false;
    };
    let rows = &history.rows;
    let Some(at) = rows.iter().rposition(|r| r.id == id) else { return false };
    let style = DetailStyle {
        images: None,
        p: &p,
        cwd: state.selected_directory(),
        font_size: state.config.content_font_size,
        code_font_size: state.config.code_font_size,
        wrap: true,
        raw: false,
    };
    let area = egui::ScrollArea::vertical()
        .id_salt((key, id))
        .auto_shrink([false, false]);
    tab_scroll(ui, &format!("changes/turn/{agent_id}/{id}"), area, |ui, area| {
        area.show(ui, |ui| {
            egui::Frame::new().inner_margin(10).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                if let TimelineRowKind::User { text, .. } = &rows[at].kind {
                    ui.label(
                        egui::RichText::new(text)
                            .font(ui_font(Weight::Medium, 13.0))
                            .color(p.foreground),
                    );
                }
                ui.label(muted(&p, "Recorded tool edits only. Shell changes may be missing."));
                let mut found = false;
                for row in rows[at + 1..].iter().take_while(|r| !is_user(r)) {
                    if let TimelineRowKind::ToolCall { detail: Some(detail), status, error: None, .. } = &row.kind
                        && status != "failed"
                        && (detail.unified_diff.as_ref().is_some_and(|d| !d.is_empty())
                            || detail.old_string.is_some()
                            || detail.new_string.is_some())
                    {
                        found = true;
                        hairline(ui, &p);
                        let path = detail.file_path.as_deref().or(detail.path.as_deref()).unwrap_or("Patch");
                        let path = relative_path(path, style.cwd);
                        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
                        let size = Vec2::new(ui.available_width(), ui_row(24.0));
                        let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
                        let (left, cy) = (rect.left() + 24.0, rect.center().y);
                        paint_file_icon(ui, FileIcon::for_name(name), Pos2::new(rect.left() + 8.0, cy), 16.0);
                        let room = (rect.width() - 24.0 - paint_diff_stats(ui, &p, rect.right(), cy, detail.diff_stats())).max(0.0);
                        lacks_for_file(ui.painter(), name, dir, room);
                        let font = ui_font(Weight::Medium, 13.0);
                        let used = 8.0 + paint_truncated_text(ui.painter(), left, cy, room, name, font, p.foreground);
                        let font = ui_font(Weight::Regular, 12.0);
                        let room = (room - used).max(0.0);
                        paint_path(ui.painter(), left + used, cy, room, dir, font, p.foreground_extra_muted);
                        tooltip(response, &p, path, None);
                        ui.scope(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            show_diff(ui, detail, style);
                        });
                    }
                }
                if !found {
                    ui.label(muted(&p, "No recorded edits in this turn."));
                }
            });
        })
    });
    true
}

fn show_changes_tab(ui: &mut Ui, state: &mut AppState) {
    if show_changes_header_or_turn_edits(ui, state) { return; }
    let p = state.palette;
    if state.explorer.diff_files.is_empty() {
        if state.selected_directory().is_none() {
            let hint = "Open a workspace to see its changes.";
            empty_state(ui, &p, Icon::FileDiff, "No workspace open", hint, None);
            return;
        }
        let is_offline = matches!(state.connection, ConnectionState::Disconnected(_));
        if is_offline || !state.explorer.diff_loaded {
            show_waiting(ui, &p, &state.connection, "Loading changes");
            return;
        }
        if let Some(error) = &state.explorer.diff_error {
            show_error(ui, &p, error);
            return;
        }
        let hidden = state.config.hide_whitespace;
        if hidden {
            let show = TextButton::new(ButtonKind::Secondary, "Show whitespace");
            if empty_state(
                ui,
                &p,
                Icon::FileDiff,
                "No changes",
                "Whitespace changes are hidden.",
                Some(show),
            ) {
                toggle_whitespace(state);
            }
            return;
        }
        let status = state
            .selected_directory()
            .and_then(|dir| state.checkout_statuses.get(dir));
        let workspace_has_changes = state
            .selected_workspace_id
            .as_deref()
            .and_then(|id| state.workspaces.get(id)?.diff_stat)
            .is_some_and(|d| d.additions > 0 || d.deletions > 0);
        let scope = state.explorer.diff_scope;
        if scope == DiffScope::Uncommitted
            && (status.and_then(|s| s.ahead).unwrap_or(0) > 0 || workspace_has_changes)
        {
            let hint = match status.and_then(|s| s.base_ref_label()) {
                Some(base) => format!("Committed changes exist against {base}."),
                None => "Committed branch changes exist.".to_owned(),
            };
            let action = TextButton::new(ButtonKind::Secondary, "Show all changes");
            if empty_state(ui, &p, Icon::FileDiff, "No uncommitted changes", &hint, Some(action)) {
                state.set_diff_scope(DiffScope::All);
            }
            return;
        }
        if scope == DiffScope::Committed && status.and_then(|s| s.is_dirty) == Some(true) {
            let action = TextButton::new(ButtonKind::Secondary, "Show uncommitted");
            if empty_state(
                ui,
                &p,
                Icon::FileDiff,
                "No committed changes",
                "Uncommitted edits exist in the working tree.",
                Some(action),
            ) {
                state.set_diff_scope(DiffScope::Uncommitted);
            }
            return;
        }
        let (title, hint) = match scope {
            DiffScope::All => ("No changes", "Changes in this workspace show up here."),
            DiffScope::Uncommitted => ("No uncommitted changes", "Uncommitted edits show up here."),
            DiffScope::Committed => ("No committed changes", "Commits ahead of the base branch show up here."),
        };
        empty_state(ui, &p, Icon::FileDiff, title, hint, None);
        return;
    }

    let branch = state
        .selected_workspace_id
        .as_deref()
        .and_then(|id| state.workspaces.get(id))
        .and_then(|ws| ws.branch.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let cwd = state.explorer.current_cwd.clone();
    let code_font_size = state.config.code_font_size;
    let diff_version = state.explorer.diff_version;
    let mut tree_action: Option<ChangeTreeAction> = None;
    let hide_whitespace = state.config.hide_whitespace;
    let mut whitespace_toggled = false;
    let mut review = ReviewLine::default();
    let mut local_load: Option<(String, Option<String>, bool)> = None;

    with_explorer_state(view_id(), |view| {
        let files = &state.explorer.diff_files;
        if view.changes_layout == ChangesLayout::Tree {
            if ui.memory(|m| m.focused().is_none())
                && ui.rect_contains_pointer(ui.max_rect())
                && ui.input(|i| {
                    !i.modifiers.any()
                        && i.events
                            .iter()
                            .any(|e| matches!(e, egui::Event::Text(t) if t == "/"))
                })
            {
                view.changes_filter_open = true;
                view.focus_changes_filter = true;
            }
            view.tree_cache.ensure_fresh_filtered(
                files,
                diff_version,
                &view.collapsed_folders,
                view.collapsed_folders_version,
                &view.changes_filter,
                view.changes_status_filter,
                &view.reviewed_files,
                view.reviewed_version,
            );
            let added = view.tree_cache.total_additions();
            let removed = view.tree_cache.total_deletions();
            let has_folders = !view.tree_cache.folder_paths().is_empty();
            let all_folders_folded = view.tree_cache.all_folders_collapsed(&view.collapsed_folders);
            let filter_active = !view.changes_filter.trim().is_empty()
                || view.changes_status_filter != DiffStatusFilter::All;
            let mut tree_mutated = false;

            sub_bar(ui, &p, sub_bar_height(), |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if has_folders {
                        let (icon, label) = if all_folders_folded {
                            (Icon::ListChevronsUpDown, "Expand all folders")
                        } else {
                            (Icon::ListChevronsDownUp, "Collapse all folders")
                        };
                        if IconButton::new(icon, label).show(ui, &p).clicked() {
                            if all_folders_folded {
                                view.collapsed_folders.clear();
                            } else {
                                view.collapsed_folders
                                    .extend(view.tree_cache.folder_paths().iter().cloned());
                            }
                            view.collapsed_folders_version =
                                view.collapsed_folders_version.wrapping_add(1);
                            tree_mutated = true;
                        }
                    }
                    if IconButton::new(Icon::ListFilter, "Filter changes")
                        .shortcut("/")
                        .active(view.changes_filter_open || filter_active)
                        .show(ui, &p)
                        .clicked()
                    {
                        view.changes_filter_open = !view.changes_filter_open;
                        if view.changes_filter_open {
                            view.focus_changes_filter = true;
                        } else if view.changes_filter.trim().is_empty()
                            && view.changes_status_filter != DiffStatusFilter::All
                        {
                            view.changes_status_filter = DiffStatusFilter::All;
                            tree_mutated = true;
                        }
                    }
                    whitespace_toggled = whitespace_button(ui, &p, hide_whitespace);
                    let layouts = [
                        (ChangesLayout::Tree, "Tree"),
                        (ChangesLayout::Diff, "Diff"),
                    ];
                    if let Some(layout) = segmented_control(ui, &p, &layouts, view.changes_layout) {
                        view.changes_layout = layout;
                    }
                    let left_room = ui.available_rect_before_wrap();
                    if left_room.width() >= 24.0 {
                        let mut left_ui = ui.new_child(
                            UiBuilder::new()
                                .max_rect(left_room)
                                .layout(Layout::left_to_right(Align::Center)),
                        );
                        left_ui.set_clip_rect(left_room.intersect(ui.clip_rect()));
                        left_ui.spacing_mut().item_spacing.x = 4.0;
                        if let Some(ref b) = branch {
                            let reserve = if left_room.width() >= 190.0 { 76.0 } else { 0.0 };
                            let max_pill = (left_room.width() - reserve).min(left_room.width());
                            if max_pill >= 44.0 {
                                paint_branch_pill(&mut left_ui, &p, b, files.len(), added, removed, max_pill);
                                if left_ui.available_width() >= 40.0 {
                                    left_ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.add_space(4.0);
                                        paint_compact_stat_pair(ui, &p, added, removed);
                                    });
                                }
                            } else {
                                paint_diff_summary_labels(&mut left_ui, &p, files.len(), added, removed);
                            }
                        } else {
                            paint_diff_summary_labels(&mut left_ui, &p, files.len(), added, removed);
                        }
                    }
                });
            });

            if view.changes_filter_open || filter_active {
                if show_changes_filter_strip(
                    ui,
                    &p,
                    view,
                    view.tree_cache.matched_files(),
                    files.len(),
                ) {
                    tree_mutated = true;
                }
            }

            show_change_balance(ui, &p, state.explorer.diff_loaded, added, removed);
            let reviewed_count = view.reviewed_files.len().min(files.len());
            if reviewed_count > 0 && show_review_progress(ui, &p, reviewed_count, files.len()) {
                view.reviewed_files.clear();
                view.reviewed_version = view.reviewed_version.wrapping_add(1);
                if view.changes_status_filter == DiffStatusFilter::Unreviewed {
                    view.changes_status_filter = DiffStatusFilter::All;
                }
                tree_mutated = true;
            }
            if tree_mutated {
                view.tree_cache.ensure_fresh_filtered(
                    files,
                    diff_version,
                    &view.collapsed_folders,
                    view.collapsed_folders_version,
                    &view.changes_filter,
                    view.changes_status_filter,
                    &view.reviewed_files,
                    view.reviewed_version,
                );
            }
            let now_filtering = !view.changes_filter.trim().is_empty()
                || view.changes_status_filter != DiffStatusFilter::All;
            if view.tree_cache.rows().is_empty() && now_filtering {
                let clear = TextButton::new(ButtonKind::Secondary, "Clear filter");
                if empty_state(
                    ui,
                    &p,
                    Icon::Search,
                    "No matching changes",
                    "Adjust the path query or status filter.",
                    Some(clear),
                ) {
                    view.changes_filter.clear();
                    view.changes_status_filter = DiffStatusFilter::All;
                    ui.ctx().request_repaint();
                }
                return;
            }
            tree_action = show_changes_tree_rows(
                ui,
                &p,
                view.tree_cache.rows(),
                &view.reviewed_files,
                FileOffers::of(state),
                |ui, resp, path| {
                    let Some(file) = state
                        .explorer
                        .diff_index
                        .get(path)
                        .and_then(|&index| files.get(index))
                    else {
                        return;
                    };
                    let key = resp.id.with((&state.daemon_url, &cwd, diff_version));
                    crate::prefetch::on_hover(ui, key, resp.rect, || {
                        crate::diff_highlight::prefetch_file_diff(file)
                    });
                },
            );
            if let Some(action) = &tree_action {
                match action {
                    ChangeTreeAction::ToggleFolder(dir) => {
                        if !view.collapsed_folders.remove(dir) {
                            view.collapsed_folders.insert(dir.clone());
                        }
                        view.collapsed_folders_version =
                            view.collapsed_folders_version.wrapping_add(1);
                        ui.ctx().request_repaint();
                    }
                    ChangeTreeAction::CollapseSubtree(dir) => {
                        let to_collapse: Vec<String> = view
                            .tree_cache
                            .subtree_folders(dir)
                            .map(ToOwned::to_owned)
                            .collect();
                        view.collapsed_folders.extend(to_collapse);
                        view.collapsed_folders_version =
                            view.collapsed_folders_version.wrapping_add(1);
                        ui.ctx().request_repaint();
                    }
                    ChangeTreeAction::SelectFile(path) => {
                        view.selected_diff_file = Some(path.clone());
                        view.pending_diff_scroll_y = None;
                        ui.ctx().request_repaint();
                    }
                    ChangeTreeAction::ToggleReviewed(path) => {
                        view.toggle_reviewed(path);
                        ui.ctx().request_repaint();
                    }
                    ChangeTreeAction::OpenFile(_)
                    | ChangeTreeAction::CopyRelative(_)
                    | ChangeTreeAction::CopyFull(_)
                    | ChangeTreeAction::File(_) => {}
                }
            }
            return;
        }

        view.diff_cache.ensure_fresh_versioned(
            files,
            diff_version,
            view.diff_mode,
            &view.collapsed,
        );
        let added = view.diff_cache.total_additions();
        let removed = view.diff_cache.total_deletions();
        let mut diff_mutated = false;
        sub_bar(ui, &p, sub_bar_height(), |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let all_folded = view.collapsed.all_collapsed(files.len());
                let (icon, label) = if all_folded {
                    (Icon::ListChevronsUpDown, "Expand all files")
                } else {
                    (Icon::ListChevronsDownUp, "Collapse all files")
                };
                if IconButton::new(icon, label).show(ui, &p).clicked() {
                    if all_folded {
                        view.collapsed.expand_all();
                    } else {
                        view.collapsed.collapse_all(files.len());
                    }
                    diff_mutated = true;
                }
                whitespace_toggled = whitespace_button(ui, &p, hide_whitespace);
                let modes = [
                    (DiffViewMode::Unified, "Unified"),
                    (DiffViewMode::Split, "Split"),
                ];
                if let Some(mode) = segmented_control(ui, &p, &modes, view.diff_mode) {
                    view.diff_mode = mode;
                    diff_mutated = true;
                }
                let layouts = [
                    (ChangesLayout::Tree, "Tree"),
                    (ChangesLayout::Diff, "Diff"),
                ];
                if let Some(layout) = segmented_control(ui, &p, &layouts, view.changes_layout) {
                    view.changes_layout = layout;
                }
                let left_room = ui.available_rect_before_wrap();
                if left_room.width() >= 24.0 {
                    let mut left_ui = ui.new_child(
                        UiBuilder::new()
                            .max_rect(left_room)
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    left_ui.set_clip_rect(left_room.intersect(ui.clip_rect()));
                    left_ui.spacing_mut().item_spacing.x = 4.0;
                    paint_diff_summary_labels(&mut left_ui, &p, files.len(), added, removed);
                }
            });
        });
        show_change_balance(ui, &p, state.explorer.diff_loaded, added, removed);
        let reviewed_count = view.reviewed_files.len().min(files.len());
        if reviewed_count > 0 && show_review_progress(ui, &p, reviewed_count, files.len()) {
            view.reviewed_files.clear();
            view.reviewed_version = view.reviewed_version.wrapping_add(1);
            ui.ctx().request_repaint();
        }
        if diff_mutated {
            view.diff_cache.ensure_fresh_versioned(
                files,
                diff_version,
                view.diff_mode,
                &view.collapsed,
            );
        }
        let outcome = show_diff_rows(
            ui,
            &p,
            &mut view.diff_cache,
            files,
            &view.reviewed_files,
            &mut view.pending_diff_scroll_y,
            &mut review,
            view.diff_mode,
            code_font_size,
            match view.diff_mode {
                DiffViewMode::Unified => "changes/unified",
                DiffViewMode::Split => "changes/split",
            },
        );
        if let Some(file_idx) = outcome.visible_loading
            && let Some(file) = files.get(file_idx)
        {
            local_load = Some((file.path.clone(), file.old_path.clone(), file.is_new));
        }
        if let Some(file_idx) = outcome.reviewed_file
            && let Some(file) = files.get(file_idx)
        {
            let now_reviewed = view.toggle_reviewed(&file.path);
            if now_reviewed && !view.collapsed.is_collapsed(file_idx) {
                view.collapsed.toggle(file_idx);
            } else if !now_reviewed && view.collapsed.is_collapsed(file_idx) {
                view.collapsed.toggle(file_idx);
            }
            ui.ctx().request_repaint();
        } else if let Some(file) = outcome.toggled_file {
            view.collapsed.toggle(file);
            ui.ctx().request_repaint();
        }
    });

    if let Some((path, old_path, is_new)) = local_load {
        state.request_local_file_diff(ui.ctx(), &path, old_path.as_deref(), is_new);
    }

    if let Some(reference) = review.reference {
        add_to_draft(state, &reference);
    }
    if whitespace_toggled {
        toggle_whitespace(state);
    }
    match tree_action {
        Some(ChangeTreeAction::OpenFile(path)) => open_changed_file(state, path),
        Some(ChangeTreeAction::CopyRelative(path)) => {
            write_clipboard_text(ui.ctx(), &path);
            state.show_toast(Toast::done("Copied relative path"));
        }
        Some(ChangeTreeAction::CopyFull(path)) => {
            let full = std::path::Path::new(&cwd).join(&path);
            write_clipboard_text(ui.ctx(), &full.to_string_lossy());
            state.show_toast(Toast::done("Copied path"));
        }
        Some(ChangeTreeAction::File(action)) => file_menu::apply(state, &cwd, action),
        _ => {}
    }
}

pub(crate) fn manager_turn_edits(
    rows: &[crate::state::TimelineRow],
    prompt: Option<u64>,
    offset: usize,
    cwd: &str,
) -> Result<serde_json::Value, &'static str> {
    use crate::state::TimelineRowKind;
    use serde_json::json;
    let (prompt, rows, _) = super::execution_timeline::prompt_turn(rows, prompt)?;
    let mut edits = rows.iter().filter_map(|row| {
        let TimelineRowKind::ToolCall { detail: Some(detail), status, error: None, .. } = &row.kind else {
            return None;
        };
        if status == "failed" || !(detail.unified_diff.as_ref().is_some_and(|d| !d.is_empty())
            || detail.old_string.is_some() || detail.new_string.is_some()) {
            return None;
        }
        let path = detail.file_path.as_deref().or(detail.path.as_deref()).unwrap_or("Patch");
        Some((row.id, path, detail))
    }).skip(offset);
    let changes: Vec<_> = edits.by_ref().take(20).map(|(row, path, detail)| {
        let (added, removed) = detail.diff_stats();
        json!({"rowId":row.to_string(),"path":super::timeline::relative_path(path, Some(cwd)),
            "added":added,"removed":removed})
    }).collect();
    Ok(json!({"promptRowId":prompt.id.to_string(),"edits":changes,"more":edits.next().is_some()}))
}

pub(crate) fn manager_stage_review(
    state: &mut AppState,
    path: &str,
    line: u32,
    side: &str,
    comment: &str,
) -> Result<serde_json::Value, &'static str> {
    fn safe_line(s: &str) -> bool {
        !s.chars().any(char::is_control)
    }
    if !matches!(side, "old" | "new") || !safe_line(path) || path.len() > 4096 || comment.len() > 4096 {
        return Err("Invalid review line or comment.");
    }
    let content = state.explorer.diff_index.get(path)
        .and_then(|&index| state.explorer.diff_files.get(index))
        .filter(|file| file.path == path && !file.is_loading())
        .and_then(|file| file.hunks.iter().flat_map(|h| &h.lines).find(|row| {
            if side == "old" { row.old_line_number == Some(line) } else { row.new_line_number == Some(line) }
        }))
        .ok_or("Line unavailable in the loaded workspace diff.")?;
    if content.content.len() > 2048 || content.content.contains(['\r', '\n']) {
        return Err("The selected line does not fit in a review draft.");
    }
    let quote = &content.content;
    let reference = format!("Review {path}:{line} ({side})\n> {quote}\n\n{comment}");
    if state.composer_text.len() + reference.len() + 2 > 2048 {
        return Err("Review draft would exceed 2048 bytes.");
    }
    if !add_to_draft(state, &reference) {
        return Err("Open a single conversation to stage comments.");
    }
    Ok(serde_json::json!({"staged":true,"draft":state.composer_text.trim()}))
}

/// Adds a diff line to the message draft. Returns whether there is a conversation to take it.
fn add_to_draft(state: &mut AppState, reference: &str) -> bool {
    if !state.takes_references() {
        state.show_toast(Toast::warning("Open a single conversation to add review comments"));
        return false;
    }
    if !state.composer_text.is_empty() {
        state.composer_text.push_str("\n\n");
    }
    state.composer_text.push_str(reference);
    state.cursor_to_end = true;
    state.focus_composer = true;
    state.history_cursor = None;
    true
}

/// Shows a changed file in the Files tab.
fn open_changed_file(state: &mut AppState, path: String) {
    state.explorer.active_tab = ExplorerTab::Files;
    if is_raster_image_path(&path) {
        state.explorer.preview_request = None;
        state.explorer.preview_path = Some(path);
        state.explorer.preview_error = None;
        state.explorer.preview_content.clear();
    } else if !state.explorer.open_prefetched_file(&path) {
        let cwd = state.explorer.current_cwd.clone();
        state.request_explorer_preview(cwd, path);
    }
}

/// The index of the changed file whose diff is open in the popup.
fn open_diff(state: &AppState) -> Option<usize> {
    let explorer = &state.explorer;
    if !state.show_right_explorer || state.focus_mode || explorer.active_tab != ExplorerTab::Changes {
        return None;
    }
    let files = &explorer.diff_files;
    with_explorer_state(view_id(), |view| {
        let path = view.selected_diff_file.as_ref()?;
        let indexed = explorer.diff_index.get(path).copied();
        indexed
            .filter(|&idx| files.get(idx).is_some_and(|f| &f.path == path))
            .or_else(|| files.iter().position(|f| &f.path == path))
    })
}

pub fn is_diff_open(state: &AppState) -> bool {
    open_diff(state).is_some()
}

/// Full-window diff for the selected file because the Changes panel is too narrow for code.
pub fn show_diff_popup(ctx: &egui::Context, state: &mut AppState) {
    const MAX_WIDTH: f32 = 1400.0;
    /// Keeps the last row clear of the rounded corners.
    const BOTTOM: f32 = 12.0;
    let turn = super::turn_changes::preview(ctx);
    let Some(file_idx) = turn.as_ref().map(|_| 0).or_else(|| open_diff(state)) else {
        return;
    };
    // Keys would still go to a text field behind the popup.
    if ctx.text_edit_focused() {
        ctx.memory_mut(|m| m.stop_text_input());
    }

    let p = state.palette;
    let screen = ctx.viewport_rect();
    let historical = turn.is_some();
    let panel = if historical { Id::unique("turn_diff_popup") } else { Id::unique("paseo_diff_popup") };
    let can_scroll_id = panel.with("can_scroll");
    let mut close = dialog_backdrop(ctx, &p, panel);
    let mut open_file = false;
    let mut navigate_idx: Option<usize> = None;
    let mut review = ReviewLine { read_only: historical, ..Default::default() };
    let diff_version = turn.as_ref().map_or(state.explorer.diff_version, |turn| turn.revision);
    let code_font_size = state.config.code_font_size;
    let files = turn.as_ref().map_or(state.explorer.diff_files.as_slice(), |turn| {
        std::slice::from_ref(turn.file.as_ref())
    });
    let file = &files[file_idx];
    let path = file.path.clone();
    let needs_local_load = file.is_loading()
        || (file.status.is_none()
            && !file.is_binary
            && file.hunks.is_empty()
            && (file.additions > 0 || file.deletions > 0));
    let local_load = (!historical && needs_local_load).then(|| (file.old_path.clone(), file.is_new));

    let reset_scroll = historical && ctx.data_mut(|data| {
        let key = panel.with("revision");
        if data.get_temp::<u64>(key) == Some(diff_version) {
            return false;
        }
        data.insert_temp(key, diff_version);
        true
    });
    with_explorer_state(if historical { panel } else { view_id() }, |view| {
        if reset_scroll {
            view.pending_diff_scroll_y = Some(0.0);
        }
        let popup_open = egui::Popup::is_any_open(ctx);
        ctx.input_mut(|i| {
            if !popup_open && i.consume_key(egui::Modifiers::NONE, Key::Escape) {
                close = true;
            } else if i.consume_key(egui::Modifiers::NONE, Key::OpenBracket)
                || i.consume_key(egui::Modifiers::ALT, Key::ArrowUp)
            {
                navigate_idx = file_idx.checked_sub(1);
            } else if i.consume_key(egui::Modifiers::NONE, Key::CloseBracket)
                || i.consume_key(egui::Modifiers::ALT, Key::ArrowDown)
            {
                navigate_idx = (file_idx + 1 < files.len()).then_some(file_idx + 1);
            } else if !historical && i.consume_key(egui::Modifiers::NONE, Key::V) {
                view.toggle_reviewed(&path);
            } else if i.consume_key(egui::Modifiers::NONE, Key::U) {
                view.diff_mode = DiffViewMode::Unified;
            } else if i.consume_key(egui::Modifiers::NONE, Key::S) {
                view.diff_mode = DiffViewMode::Split;
            } else if !historical && FileStatusBadge::from_file(file) != FileStatusBadge::Deleted
                && i.consume_key(egui::Modifiers::NONE, Key::O)
            {
                open_file = true;
            }
        });
        if let Some(key) = ScrollKey::take(ctx) {
            key.set(ctx);
        }

        let margin = (screen.size().min_elem() * 0.05).clamp(12.0, 48.0);
        let size = Vec2::new((screen.width() - 2.0 * margin).min(MAX_WIDTH), screen.height() - 2.0 * margin);
        let popup_radius = theme_radius(&p, 12);
        egui::Area::new(panel)
            .order(egui::Order::Foreground)
            .fixed_pos((screen.center() - size * 0.5).floor())
            .show(ctx, |ui| {
                let shown = egui::Frame::new()
                    .fill(p.surface1)
                    .stroke(Stroke::new(1.0, p.surface1.blend(p.border_accent)))
                    .corner_radius(popup_radius)
                    .shadow(p.shadow(ui.visuals().window_shadow))
                    .inner_margin(egui::Margin { bottom: BOTTOM as i8, ..egui::Margin::ZERO })
                    .show(ui, |ui| {
                        // The frame adds a 1 pt border on each side.
                        ui.set_width((size.x - 2.0).floor());
                        ui.set_height((size.y - 2.0 - BOTTOM).floor());
                        ui.spacing_mut().item_spacing = Vec2::ZERO;
                        let can_scroll = ui.data(|d| d.get_temp(can_scroll_id)).unwrap_or(true);
                        scroll_with_key(ui, ui.available_height() - sub_bar_height(), can_scroll);
                        let diff_key = {
                            use std::hash::{Hash as _, Hasher as _};
                            let mut h = FxHasher::default();
                            historical.hash(&mut h);
                            file_idx.hash(&mut h);
                            path.hash(&mut h);
                            diff_version.hash(&mut h);
                            (view.diff_mode as u8).hash(&mut h);
                            view.reviewed_version.hash(&mut h);
                            state.config.ui_font_size.to_bits().hash(&mut h);
                            code_font_size.to_bits().hash(&mut h);
                            h.finish()
                        };
                        let shown = pane::show_with_key(ui, Pane::Overlay, diff_key, ui.max_rect(), |ui| {
                            show_single_file_diff(
                                ui,
                                &p,
                                files,
                                file_idx,
                                diff_version,
                                view,
                                code_font_size,
                                historical,
                                &mut close,
                                &mut open_file,
                                &mut navigate_idx,
                                &mut review,
                            );
                            let shown = ui.data(|d| d.get_temp::<bool>(Id::unique(CAN_SCROLL)).unwrap_or(true));
                            f32::from(u8::from(shown))
                        }) > 0.5;
                        // The tree behind the popup writes the same value in each frame.
                        ui.data_mut(|d| {
                            d.insert_temp(can_scroll_id, shown);
                        });
                    });
                if let Some(g) = p.glass {
                    super::glass::paint_glass_overlay_chrome(
                        ui.painter(),
                        shown.response.rect,
                        f32::from(popup_radius.nw),
                        g,
                        0.92,
                    );
                }
            });

        if let Some(target) = navigate_idx.and_then(|idx| files.get(idx)) {
            view.selected_diff_file = Some(target.path.clone());
            view.pending_diff_scroll_y = None;
            ctx.request_repaint();
        }
    });

    if historical {
        if close {
            super::turn_changes::close(ctx);
            ctx.request_repaint();
        }
        return;
    }

    if let Some((old_path, is_new)) = local_load {
        state.request_local_file_diff(ctx, &path, old_path.as_deref(), is_new);
    }
    // The message box is behind the popup.
    close |= review.reference.is_some_and(|reference| add_to_draft(state, &reference));
    if close || open_file {
        with_explorer_state(view_id(), |view| {
            view.selected_diff_file = None;
            view.pending_diff_scroll_y = None;
        });
        ctx.request_repaint();
    }
    if open_file {
        open_changed_file(state, path);
    }
}

fn paint_branch_pill(
    ui: &mut Ui,
    p: &Palette,
    branch: &str,
    file_count: usize,
    added: u32,
    removed: u32,
    max_pill_width: f32,
) {
    let font = ui_font(Weight::Medium, 12.0);
    let max_text = (max_pill_width - 30.0).clamp(8.0, 180.0);
    let galley = crate::ui::widgets::truncated_galley(
        ui.painter(),
        branch,
        font,
        p.foreground,
        max_text,
    );
    let size = Vec2::new((galley.size().x + 30.0).ceil().min(max_pill_width), ui_row(24.0));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, theme_radius(p, 6), neutral_fill(p));
    let cy = rect.center().y;
    paint_icon(
        ui,
        Icon::GitBranch,
        Pos2::new(rect.left() + 12.0, cy),
        12.0,
        p.foreground_muted,
    );
    let text_pos = Pos2::new(rect.left() + 22.0, row_galley_top(ui.painter(), cy, &galley));
    ui.painter().galley(text_pos, galley, p.foreground);
    let noun = if file_count == 1 { "file" } else { "files" };
    let tip = format!(
        "Branch {branch} · {file_count} {noun} · +{} −{}",
        format_diff_count(added),
        format_diff_count(removed)
    );
    tooltip(resp, p, &tip, None);
}

fn show_change_balance(ui: &mut Ui, p: &Palette, complete: bool, added: u32, removed: u32) {
    let total = f64::from(added) + f64::from(removed);
    let width = ui.available_width() - 2.0 * MARGIN;
    if complete && total == 0.0 || width < 8.0 {
        return;
    }

    let (slot, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 12.0), Sense::hover());
    let track = Rect::from_center_size(slot.center(), Vec2::new(width, 4.0));
    let bar_radius = theme_radius(p, 2);
    if !complete {
        // As tall as the balance, so that the rows below stay in place when it comes.
        ui.painter().rect_filled(track, bar_radius, p.surface3);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), "Loading diff lines"));
        tooltip(response, p, "Loading diff lines", None);
        return;
    }
    let gap = if added > 0 && removed > 0 { 2.0 } else { 0.0 };
    let available = width - gap;
    let add_width = if gap > 0.0 {
        (available * (f64::from(added) / total) as f32).clamp(2.0, available - 2.0)
    } else if added > 0 {
        available
    } else {
        0.0
    };
    for (left, width, color) in [
        (track.left(), add_width, p.diff_add_text),
        (track.left() + add_width + gap, available - add_width, p.diff_del_text),
    ] {
        if width > 0.0 {
            let segment = Rect::from_min_size(
                Pos2::new(left, track.top()),
                Vec2::new(width, track.height()),
            );
            ui.painter().rect_filled(segment, bar_radius, color);
        }
    }
    tooltip(response, p, &format!("+{added} added · −{removed} removed"), None);
}

fn paint_diff_summary_labels(
    ui: &mut Ui,
    p: &Palette,
    file_count: usize,
    added: u32,
    removed: u32,
) {
    let noun = if file_count == 1 { "file" } else { "files" };
    let label = |ui: &mut Ui, text: &str, size: f32, color: Color32| -> bool {
        let font = ui_font(Weight::Medium, size);
        let galley = cached_no_wrap_galley(ui.painter(), text, font, color);
        if galley.size().x > ui.available_width() {
            return false;
        }
        let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
        let top = row_galley_top(ui.painter(), ui.max_rect().center().y, &galley);
        label_at(ui, Pos2::new(rect.left(), top), galley);
        true
    };
    ui.add_space(4.0);
    // The tab says it too, so it makes way for the controls in a narrow panel.
    if ui.available_width() >= 140.0 && label(ui, &format!("{file_count} {noun}"), 13.0, p.foreground) {
        ui.add_space(4.0);
    }
    for (text, count, color) in [
        (format!("+{}", format_diff_count(added)), added, p.diff_add_text),
        (format!("−{}", format_diff_count(removed)), removed, p.diff_del_text),
    ] {
        if count > 0 {
            label(ui, &text, 12.0, color);
        }
    }
}

fn paint_compact_stat_pair(ui: &mut Ui, p: &Palette, added: u32, removed: u32) {
    // Caller is in right-to-left layout, so paint deletions first then additions.
    let font = ui_font(Weight::Medium, 11.5);
    for (sign, count, color) in [('−', removed, p.diff_del_text), ('+', added, p.diff_add_text)] {
        if count == 0 {
            continue;
        }
        let text = format!("{sign}{}", format_diff_count(count));
        let galley = cached_no_wrap_galley(ui.painter(), &text, font.clone(), color);
        if galley.size().x > ui.available_width() {
            continue;
        }
        let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
        let top = row_galley_top(ui.painter(), ui.max_rect().center().y, &galley);
        label_at(ui, Pos2::new(rect.left(), top), galley);
    }
}

fn show_changes_filter_strip(
    ui: &mut Ui,
    p: &Palette,
    view: &mut crate::diff_cache::ExplorerViewState,
    matched: usize,
    total: usize,
) -> bool {
    let mut changed = false;
    let width = (ui.available_width() - 2.0 * MARGIN).max(40.0);
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add_space(MARGIN);
        let resp = search_field(
            ui,
            p,
            "changes_tree_filter",
            &mut view.changes_filter,
            "Filter changed files",
            width,
        );
        if view.focus_changes_filter {
            resp.request_focus();
            view.focus_changes_filter = false;
        }
        if resp.changed() {
            changed = true;
        }
        // Escape has taken the focus from the field.
        if resp.lost_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            if !view.changes_filter.is_empty() {
                view.changes_filter.clear();
                changed = true;
                resp.request_focus();
            } else {
                view.changes_filter_open = false;
            }
        }
    });

    ui.add_space(5.0);
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(MARGIN as i8, 0))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(4.0);
                let show_unreviewed = !view.reviewed_files.is_empty()
                    || view.changes_status_filter == DiffStatusFilter::Unreviewed;
                let font = ui_font(Weight::Medium, 11.0);
                let chip_radius = theme_radius(p, 5);
                for filter in DiffStatusFilter::ALL {
                    if filter == DiffStatusFilter::Unreviewed && !show_unreviewed {
                        continue;
                    }
                    let active = view.changes_status_filter == filter;
                    let accent = match filter {
                        DiffStatusFilter::All => p.foreground,
                        DiffStatusFilter::Modified => p.status_warning,
                        DiffStatusFilter::Added => p.diff_add_text,
                        DiffStatusFilter::Deleted => p.diff_del_text,
                        DiffStatusFilter::Unreviewed => p.accent_bright,
                    };
                    let base_alpha = if p.dark { 0.18 } else { 0.13 };
                    let galley = cached_no_wrap_galley(
                        ui.painter(),
                        filter.label(),
                        font.clone(),
                        Color32::PLACEHOLDER,
                    );
                    let chip_size = Vec2::new((galley.size().x + 12.0).ceil(), ui_row(20.0));
                    let (rect, resp) = ui.allocate_exact_size(chip_size, Sense::click());
                    let hot = resp.hovered() || resp.has_focus();
                    let fill = if active {
                        let alpha = if hot { base_alpha + 0.06 } else { base_alpha };
                        accent.gamma_multiply(alpha)
                    } else {
                        Color32::TRANSPARENT
                    };
                    let text_color = if active {
                        if filter == DiffStatusFilter::All {
                            p.foreground
                        } else {
                            p.status_text(accent, p.surface_sidebar.blend(fill))
                        }
                    } else if hot {
                        p.foreground
                    } else {
                        p.foreground_muted
                    };
                    if active {
                        ui.painter().rect_filled(rect, chip_radius, fill);
                        let stroke_color = if p.high_contrast {
                            p.border_accent
                        } else {
                            accent.gamma_multiply(0.35)
                        };
                        ui.painter().rect_stroke(
                            rect,
                            chip_radius,
                            Stroke::new(1.0, stroke_color),
                            egui::StrokeKind::Inside,
                        );
                    } else {
                        paint_hover(ui, p, resp.id, rect, chip_radius, hot);
                    }
                    let text_pos = Pos2::new(
                        rect.center().x - galley.size().x * 0.5,
                        row_galley_top(ui.painter(), rect.center().y, &galley),
                    );
                    ui.painter()
                        .galley_with_override_text_color(text_pos, galley, text_color);
                    let tip = match filter {
                        DiffStatusFilter::All => "Show all changed files",
                        DiffStatusFilter::Modified => "Modified or renamed files",
                        DiffStatusFilter::Added => "Added or untracked files",
                        DiffStatusFilter::Deleted => "Deleted files",
                        DiffStatusFilter::Unreviewed => "Files not yet marked reviewed",
                    };
                    paint_focus_ring(ui, p, rect, &resp);
                    resp.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::Role::Button,
                            ui.is_enabled(),
                            active,
                            filter.label(),
                        )
                    });
                    tooltip(resp.clone(), p, tip, None);
                    if resp.clicked() {
                        view.changes_status_filter = if active && filter != DiffStatusFilter::All {
                            DiffStatusFilter::All
                        } else {
                            filter
                        };
                        changed = true;
                    }
                }

                let filtering = !view.changes_filter.trim().is_empty()
                    || view.changes_status_filter != DiffStatusFilter::All;
                if filtering {
                    let label = format!("{matched}/{total}");
                    let galley = cached_no_wrap_galley(
                        ui.painter(),
                        &label,
                        ui_font(Weight::Regular, 11.0),
                        p.foreground_extra_muted,
                    );
                    let avail = ui.available_width();
                    let row_h = ui_row(20.0);
                    let (rect, _) = if avail >= galley.size().x + 4.0 {
                        ui.allocate_exact_size(Vec2::new(avail, row_h), Sense::hover())
                    } else {
                        ui.allocate_exact_size(Vec2::new(galley.size().x, row_h), Sense::hover())
                    };
                    let x = if avail >= galley.size().x + 4.0 {
                        rect.right() - galley.size().x
                    } else {
                        rect.left()
                    };
                    let top = row_galley_top(ui.painter(), rect.center().y, &galley);
                    label_at(ui, Pos2::new(x, top), galley);
                }
            });
        });
    ui.add_space(4.0);
    hairline(ui, p);
    changed
}

/// Compact review progress row. Returns true once the user confirms that the reviewed marks go.
fn show_review_progress(ui: &mut Ui, p: &Palette, reviewed: usize, total: usize) -> bool {
    if total == 0 {
        return false;
    }
    let asking = ui.scope_id().with("ask_reset_reviewed");
    if ui.data(|d| d.get_temp::<bool>(asking)).is_some() {
        ui.add_space(4.0);
        let answer = ui
            .horizontal_wrapped(|ui| {
                ui.add_space(MARGIN);
                ui.label(muted(p, format!("Clear {}?", crate::display::plural(reviewed, "review mark"))));
                confirm_removal(ui, p, "Clear marks")
            })
            .inner;
        ui.add_space(4.0);
        if answer.is_some() {
            ui.data_mut(|d| d.remove::<bool>(asking));
        }
        return answer == Some(true);
    }
    let width = ui.available_width();
    let (slot, _) = ui.allocate_exact_size(Vec2::new(width, ui_row(20.0)), Sense::hover());
    let cy = slot.center().y;
    let left = slot.left() + MARGIN;
    paint_icon(ui, Icon::CircleCheck, Pos2::new(left + 6.0, cy), 12.0, p.diff_add_text);
    let label = format!("{reviewed}/{total} reviewed");
    let font = ui_font(Weight::Medium, 11.0);
    let text_w = paint_cached_text(
        ui.painter(),
        Pos2::new(left + 16.0, cy),
        Align2::LEFT_CENTER,
        label,
        font.clone(),
        p.foreground_muted,
    )
    .width();

    let clear_galley = cached_no_wrap_galley(
        ui.painter(),
        "Reset",
        ui_font(Weight::Regular, 11.0),
        p.foreground_extra_muted,
    );
    let clear_w = (clear_galley.size().x + 10.0).ceil();
    let clear_rect = Rect::from_min_size(
        Pos2::new(slot.right() - MARGIN - clear_w, slot.top() + 1.0),
        Vec2::new(clear_w, slot.height() - 2.0),
    );
    let clear_resp = ui.interact(clear_rect, ui.scope_id().with("reset_reviewed"), Sense::click());
    let clear_hot = clear_resp.hovered() || clear_resp.has_focus();
    let clear_radius = theme_radius(p, 4);
    paint_hover(ui, p, clear_resp.id, clear_rect, clear_radius, clear_hot);
    let clear_color = if clear_hot {
        p.foreground
    } else {
        p.foreground_extra_muted
    };
    paint_cached_text(
        ui.painter(),
        clear_rect.center(),
        Align2::CENTER_CENTER,
        "Reset",
        ui_font(Weight::Regular, 11.0),
        clear_color,
    );
    name_button(ui, p, &clear_resp, "Reset reviewed files");
    if clear_resp.clicked() {
        ui.data_mut(|d| d.insert_temp(asking, true));
        ui.ctx().request_repaint();
    }
    tooltip(clear_resp, p, "Clear all reviewed checkmarks", None);

    let bar_left = left + 16.0 + text_w + 8.0;
    let bar_right = clear_rect.left() - 8.0;
    if bar_right - bar_left >= 24.0 {
        let bar = Rect::from_center_size(
            Pos2::new((bar_left + bar_right) * 0.5, cy),
            Vec2::new(bar_right - bar_left, 4.0),
        );
        let frac = (reviewed as f32 / total as f32).clamp(0.0, 1.0);
        paint_meter(ui, p, bar, frac, p.diff_add_text);
    }
    false
}

/// Paints a 5-block GitHub-style proportional diffstat bar, right-aligned at `right`,
/// and returns the left x-edge (with trailing gap).
fn paint_diffstat_bar(
    painter: &Painter,
    p: &Palette,
    right: f32,
    cy: f32,
    additions: u32,
    deletions: u32,
) -> f32 {
    const BLOCK_W: f32 = 3.5;
    const BLOCK_H: f32 = 8.0;
    const GAP: f32 = 1.5;
    const TOTAL_W: f32 = 5.0 * BLOCK_W + 4.0 * GAP;

    let (add_n, del_n, _) = diffstat_blocks(additions, deletions);
    let start_x = right - TOTAL_W;
    let top = (cy - BLOCK_H * 0.5).round_to_pixels(painter.pixels_per_point());
    let neutral = p.foreground.gamma_multiply(0.14);
    for idx in 0..5u8 {
        let color = if idx < add_n {
            p.diff_add_text
        } else if idx < add_n + del_n {
            p.diff_del_text
        } else {
            neutral
        };
        let x = start_x + f32::from(idx) * (BLOCK_W + GAP);
        let rect = Rect::from_min_size(Pos2::new(x, top), Vec2::new(BLOCK_W, BLOCK_H));
        painter.rect_filled(rect, theme_radius(p, 1), color);
    }
    start_x - 8.0
}

fn show_changes_tree_rows(
    ui: &mut Ui,
    p: &Palette,
    rows: &[DiffTreeRow],
    reviewed: &std::collections::BTreeSet<String>,
    offers: FileOffers,
    prefetch: impl Fn(&Ui, &egui::Response, &str),
) -> Option<ChangeTreeAction> {
    let mut action = None;
    let row_h = ui_row(FILE_ROW_HEIGHT);
    ui.add_space(2.0);
    let area = egui::ScrollArea::vertical().auto_shrink([false, false]);
    tab_scroll(ui, "changes/tree", area, |ui, area| {
        area.show_rows(ui, row_h, rows.len(), |ui, range| {
            for at in range {
                let lines = if p.win2k {
                    crate::win2k::lines_below(rows[at].depth(), rows[at + 1..].iter().map(DiffTreeRow::depth))
                } else {
                    0
                };
                if let Some(picked) =
                    show_diff_tree_row(ui, p, &rows[at], row_h, reviewed, offers, lines, &prefetch)
                {
                    action = Some(picked);
                }
            }
        })
    });
    action
}

#[allow(clippy::too_many_arguments)]
fn show_diff_tree_row(
    ui: &mut Ui,
    p: &Palette,
    row: &DiffTreeRow,
    row_h: f32,
    reviewed: &std::collections::BTreeSet<String>,
    offers: FileOffers,
    lines: u32,
    prefetch: &impl Fn(&Ui, &egui::Response, &str),
) -> Option<ChangeTreeAction> {
    let size = Vec2::new(ui.available_width(), row_h);
    let (slot, _) = ui.allocate_exact_size(size, Sense::hover());
    let mut action = None;

    match row {
        DiffTreeRow::Folder {
            dir_path,
            display_name,
            depth,
            additions,
            deletions,
            collapsed,
        } => {
            let id = ui.scope_id().with(("diff_tree_dir", dir_path));
            let resp = ui.interact(slot, id, Sense::click());
            let hot = resp.hovered() || resp.has_focus() || has_open_menu(ui, &resp);
            paint_hover(ui, p, id, slot, CornerRadius::ZERO, hot);
            paint_focus_ring(ui, p, slot, &resp);
            paint_tree_indent_guides(ui, slot, *depth, lines, p);

            let cy = slot.center().y;
            let icon_center = tree_icon_center(slot, *depth, p);
            if p.win2k {
                let at = Pos2::new((icon_center.x - TREE_INDENT_STEP).floor() + 0.5, cy);
                crate::win2k::paint_tree_box(ui.painter(), at, *collapsed);
                paint_icon(ui, if *collapsed { Icon::Folder } else { Icon::FolderOpen }, icon_center, 16.0, p.foreground);
            } else {
                let chevron = if *collapsed { Icon::ChevronRight } else { Icon::ChevronDown };
                paint_icon(ui, chevron, icon_center, 14.0, p.foreground_muted);
            }

            let left = icon_center.x + TREE_ICON_SLOT * 0.5 + TREE_ICON_GAP;
            let mut right = slot.right() - 10.0;
            if slot.width() >= 330.0 && right - left >= 160.0 && (*additions > 0 || *deletions > 0) {
                right = paint_diffstat_bar(ui.painter(), p, right, cy, *additions, *deletions);
            }
            right = paint_trailing_diff_stats(
                ui.painter(),
                p,
                left + 32.0,
                right,
                cy,
                *additions,
                *deletions,
            );
            let name_color = if hot { p.foreground } else { p.dimmed(p.foreground, 0.86) };
            fit::paint_text(
                ui.painter(),
                left,
                cy,
                (right - left).max(0.0),
                display_name,
                ui_font(Weight::Regular, 13.0),
                name_color,
            );

            resp.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::DisclosureTriangle,
                    ui.is_enabled(),
                    !*collapsed,
                    display_name,
                )
            });
            context_menu(&resp, |ui| {
                let toggle = MenuRow {
                    icon: Some(if *collapsed { Icon::ChevronDown } else { Icon::ChevronRight }),
                    label: if *collapsed { "Expand folder" } else { "Collapse folder" },
                    ..Default::default()
                };
                if menu_row(ui, p, toggle).clicked() {
                    action = Some(ChangeTreeAction::ToggleFolder(dir_path.clone()));
                }
                if !*collapsed {
                    let sub = MenuRow {
                        icon: Some(Icon::ListChevronsDownUp),
                        label: "Collapse subtree",
                        ..Default::default()
                    };
                    if menu_row(ui, p, sub).clicked() {
                        action = Some(ChangeTreeAction::CollapseSubtree(dir_path.clone()));
                    }
                }
                menu_separator(ui, p);
                let copy = MenuRow {
                    icon: Some(Icon::Copy),
                    label: "Copy relative path",
                    ..Default::default()
                };
                if menu_row(ui, p, copy).clicked() {
                    action = Some(ChangeTreeAction::CopyRelative(dir_path.clone()));
                }
                let copy_full = MenuRow { icon: Some(Icon::Copy), label: "Copy full path", ..Default::default() };
                if menu_row(ui, p, copy_full).clicked() {
                    action = Some(ChangeTreeAction::CopyFull(dir_path.clone()));
                }
                changed_entry_rows(ui, p, offers, dir_path, Changed::Folder, &mut action);
            });
            flow::opens(&resp);
            if resp.clicked() {
                action = Some(ChangeTreeAction::ToggleFolder(dir_path.clone()));
            }
            if !has_open_menu(ui, &resp) {
                tooltip(resp, p, dir_path, None);
            }
        }
        DiffTreeRow::File {
            path,
            name,
            status,
            additions,
            deletions,
            depth,
            ..
        } => {
            let is_reviewed = reviewed.contains(path);
            let id = ui.scope_id().with(("diff_tree_file", path));
            let resp = ui.interact(slot, id, Sense::click());
            if resp.hovered() {
                prefetch(ui, &resp, path);
            }
            let hot = resp.hovered() || resp.has_focus() || has_open_menu(ui, &resp);
            paint_hover(ui, p, id, slot, CornerRadius::ZERO, hot);
            paint_focus_ring(ui, p, slot, &resp);
            paint_tree_indent_guides(ui, slot, *depth, lines, p);

            let cy = slot.center().y;
            let icon_center = tree_icon_center(slot, *depth, p);
            paint_file_icon(ui, FileIcon::for_name(name), icon_center, 16.0);

            let left = icon_center.x + TREE_ICON_SLOT * 0.5 + TREE_ICON_GAP;
            let badge_center = Pos2::new(slot.right() - 10.0 - 7.0, cy);
            paint_change_status_icon(ui, *status, badge_center, p);
            let mut stats_right = badge_center.x - 13.0;
            if is_reviewed {
                let check_center = Pos2::new(stats_right - 5.0, cy);
                paint_icon(ui, Icon::CircleCheck, check_center, 13.0, p.diff_add_text);
                stats_right = check_center.x - 12.0;
            }
            if slot.width() >= 330.0 && stats_right - left >= 150.0 && (*additions > 0 || *deletions > 0) {
                stats_right =
                    paint_diffstat_bar(ui.painter(), p, stats_right, cy, *additions, *deletions);
            }
            let right = paint_trailing_diff_stats(
                ui.painter(),
                p,
                left + 32.0,
                stats_right,
                cy,
                *additions,
                *deletions,
            );
            let name_color = if is_reviewed {
                p.dimmed(p.foreground, if hot { 0.78 } else { 0.56 })
            } else if hot {
                p.foreground
            } else {
                p.dimmed(p.foreground, 0.86)
            };
            fit::paint_text(
                ui.painter(),
                left,
                cy,
                (right - left).max(0.0),
                name,
                ui_font(Weight::Regular, 13.0),
                name_color,
            );

            let spoken = if is_reviewed {
                format!("{name}, reviewed")
            } else {
                name.clone()
            };
            resp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), spoken.clone())
            });
            context_menu(&resp, |ui| {
                let diff = MenuRow {
                    icon: Some(Icon::FileDiff),
                    label: "View diff",
                    ..Default::default()
                };
                if menu_row(ui, p, diff).clicked() {
                    action = Some(ChangeTreeAction::SelectFile(path.clone()));
                }
                let review_row = MenuRow {
                    icon: Some(Icon::CircleCheck),
                    label: if is_reviewed {
                        "Mark as unreviewed"
                    } else {
                        "Mark as reviewed"
                    },
                    ..Default::default()
                };
                if menu_row(ui, p, review_row).clicked() {
                    action = Some(ChangeTreeAction::ToggleReviewed(path.clone()));
                }
                if *status != FileStatusBadge::Deleted {
                    let open = MenuRow {
                        icon: Some(Icon::Eye),
                        label: "Open file",
                        ..Default::default()
                    };
                    if menu_row(ui, p, open).clicked() {
                        action = Some(ChangeTreeAction::OpenFile(path.clone()));
                    }
                }
                menu_separator(ui, p);
                let copy_rel = MenuRow {
                    icon: Some(Icon::Copy),
                    label: "Copy relative path",
                    ..Default::default()
                };
                if menu_row(ui, p, copy_rel).clicked() {
                    action = Some(ChangeTreeAction::CopyRelative(path.clone()));
                }
                let copy_full = MenuRow {
                    icon: Some(Icon::Copy),
                    label: "Copy full path",
                    ..Default::default()
                };
                if menu_row(ui, p, copy_full).clicked() {
                    action = Some(ChangeTreeAction::CopyFull(path.clone()));
                }
                let is_gone = *status == FileStatusBadge::Deleted;
                let kind = if is_gone { Changed::Deleted } else { Changed::File };
                changed_entry_rows(ui, p, offers, path, kind, &mut action);
            });
            if resp.clicked() {
                action = Some(ChangeTreeAction::SelectFile(path.clone()));
            }
            if !has_open_menu(ui, &resp) {
                tooltip(resp, p, path, None);
            }
        }
    }

    action
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Changed {
    Folder,
    File,
    /// A file that is no longer on the disk.
    Deleted,
}

/// The rows at the end of the menu of a changed file, or of a folder with changes.
fn changed_entry_rows(
    ui: &mut Ui,
    p: &Palette,
    offers: FileOffers,
    path: &str,
    kind: Changed,
    action: &mut Option<ChangeTreeAction>,
) {
    let mut take = |picked: Option<FileAction>| {
        if let Some(picked) = picked {
            *action = Some(ChangeTreeAction::File(picked));
        }
    };
    if kind != Changed::Deleted || offers.discard {
        menu_separator(ui, p);
    }
    if kind != Changed::Deleted {
        if kind == Changed::File {
            take(file_menu::open_row(ui, p, offers, path));
        }
        take(file_menu::show_row(ui, p, offers, path, kind == Changed::Folder));
        take(file_menu::use_rows(ui, p, path, kind == Changed::Folder));
        take(file_menu::duplicate_row(ui, p, offers, path));
    }
    take(file_menu::discard_row(ui, p, offers, path));
}

/// Where the icon of a row stands. A folder of the Windows 2000 theme has a box in front of it.
fn tree_icon_center(slot: Rect, depth: u16, p: &Palette) -> Pos2 {
    let steps = f32::from(depth) + if p.win2k { 1.0 } else { 0.0 };
    Pos2::new(slot.left() + TREE_LEFT_PAD + steps * TREE_INDENT_STEP + TREE_ICON_SLOT * 0.5, slot.center().y)
}

fn paint_tree_indent_guides(ui: &Ui, slot: Rect, depth: u16, lines: u32, p: &Palette) {
    if p.win2k {
        let icon = Rect::from_center_size(tree_icon_center(slot, depth, p), Vec2::splat(16.0));
        let to = Some(icon.left());
        return crate::win2k::paint_tree_lines(
            ui.painter(), icon, to, slot.y_range(), TREE_INDENT_STEP, depth, lines,
        );
    }
    for level in 0..depth {
        let x = (slot.left() + TREE_LEFT_PAD + f32::from(level) * TREE_INDENT_STEP + TREE_ICON_SLOT * 0.5)
            .floor();
        paint_vertical_rule(ui, x, slot.y_range(), p.tree_guide);
    }
}

/// Paints right-aligned counts, without those that are 0 or would crowd past `min_left`.
/// Returns where the name has to end.
fn paint_trailing_diff_stats(
    painter: &Painter,
    p: &Palette,
    min_left: f32,
    mut right: f32,
    cy: f32,
    additions: u32,
    deletions: u32,
) -> f32 {
    let font = ui_font(Weight::Regular, 11.5);
    let mut painted_any = false;
    for (sign, count, color) in [('−', deletions, p.diff_del_text), ('+', additions, p.diff_add_text)] {
        if count > 0 {
            let text = format!("{sign}{}", format_diff_count(count));
            let galley = cached_no_wrap_galley(painter, &text, font.clone(), color);
            let w = galley.size().x;
            if right - w < min_left {
                break;
            }
            let at = Pos2::new(right - w, row_galley_top(painter, cy, &galley));
            painter.galley(at, galley, color);
            right -= w + 5.0;
            painted_any = true;
        }
    }
    if painted_any { right - 5.0 } else { right }
}

fn paint_change_status_icon(ui: &Ui, status: FileStatusBadge, center: Pos2, p: &Palette) {
    let (icon, color) = match status {
        FileStatusBadge::Added | FileStatusBadge::Untracked => (Icon::SquarePlus, p.diff_add_text),
        FileStatusBadge::Deleted => (Icon::SquareMinus, p.diff_del_text),
        FileStatusBadge::Modified => (Icon::SquareDot, p.status_warning),
        FileStatusBadge::Renamed => (Icon::SquareDot, p.status_merged),
    };
    paint_icon(ui, icon, center, 14.0, color);
}

#[allow(clippy::too_many_arguments)]
fn show_single_file_diff(
    ui: &mut Ui,
    p: &Palette,
    files: &[crate::protocol::ParsedDiffFile],
    file_idx: usize,
    diff_version: u64,
    view: &mut crate::diff_cache::ExplorerViewState,
    code_font_size: f32,
    historical: bool,
    close: &mut bool,
    open_file: &mut bool,
    navigate_idx: &mut Option<usize>,
    review: &mut ReviewLine,
) {
    let file = &files[file_idx];
    let status = FileStatusBadge::from_file(file);
    let is_reviewed = view.reviewed_files.contains(&file.path);
    let prev_file = file_idx.checked_sub(1).and_then(|i| files.get(i));
    let next_file = files.get(file_idx + 1);
    sub_bar(ui, p, sub_bar_height(), |ui| {
        let (dir, name) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            *close |= IconButton::new(Icon::X, "Close").shortcut("Esc").show(ui, p).clicked();
            let modes = [
                (DiffViewMode::Unified, "Unified"),
                (DiffViewMode::Split, "Split"),
            ];
            if let Some(mode) = segmented_control(ui, p, &modes, view.diff_mode) {
                view.diff_mode = mode;
            }
            if !historical {
                let review_tip = if is_reviewed {
                    "Mark as unreviewed"
                } else {
                    "Mark as reviewed"
                };
                let review_size = Vec2::splat(24.0);
                let (check_rect, check_resp) = ui.allocate_exact_size(review_size, Sense::click());
                let check_hot = check_resp.hovered() || check_resp.has_focus();
                let check_radius = theme_radius(p, 6);
                if is_reviewed {
                    let alpha = if p.dark {
                        if check_hot { 0.24 } else { 0.18 }
                    } else if check_hot {
                        0.20
                    } else {
                        0.14
                    };
                    let fill = p.diff_add_text.gamma_multiply(alpha);
                    ui.painter().rect_filled(check_rect, check_radius, fill);
                    if p.high_contrast {
                        ui.painter().rect_stroke(
                            check_rect,
                            check_radius,
                            Stroke::new(1.0, p.border_accent),
                            egui::StrokeKind::Inside,
                        );
                    }
                } else {
                    paint_hover(ui, p, check_resp.id, check_rect, check_radius, check_hot);
                }
                let check_color = if is_reviewed {
                    p.diff_add_text
                } else if check_hot {
                    p.foreground
                } else {
                    p.foreground_muted
                };
                paint_icon(ui, Icon::CircleCheck, check_rect.center(), 14.0, check_color);
                name_button(ui, p, &check_resp, review_tip);
                tooltip(check_resp.clone(), p, review_tip, Some("V"));
                if check_resp.clicked() {
                    view.toggle_reviewed(&file.path);
                }
            }

            if files.len() > 1 {
                let next_tip = next_file
                    .map(|f| format!("Next file: {}", f.path))
                    .unwrap_or_else(|| "Last changed file".to_owned());
                let next_resp = ui
                    .add_enabled_ui(next_file.is_some(), |ui| {
                        IconButton::new(Icon::ChevronRight, &next_tip)
                            .shortcut("]")
                            .small()
                            .show(ui, p)
                    })
                    .inner;
                if next_resp.clicked() && next_file.is_some() {
                    *navigate_idx = Some(file_idx + 1);
                }
                if ui.available_width() >= 120.0 {
                    let counter = format!("{}/{}", file_idx + 1, files.len());
                    let galley = cached_no_wrap_galley(
                        ui.painter(),
                        &counter,
                        ui_font(Weight::Medium, 11.0),
                        p.foreground_extra_muted,
                    );
                    let (crect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
                    let top = row_galley_top(ui.painter(), crect.center().y, &galley);
                    label_at(ui, Pos2::new(crect.left(), top), galley);
                }
                let prev_tip = prev_file
                    .map(|f| format!("Previous file: {}", f.path))
                    .unwrap_or_else(|| "First changed file".to_owned());
                let prev_resp = ui
                    .add_enabled_ui(prev_file.is_some(), |ui| {
                        IconButton::new(Icon::ChevronLeft, &prev_tip)
                            .shortcut("[")
                            .small()
                            .show(ui, p)
                    })
                    .inner;
                if prev_resp.clicked()
                    && let Some(prev_idx) = file_idx.checked_sub(1)
                {
                    *navigate_idx = Some(prev_idx);
                }
            }

            let rect = ui.available_rect_before_wrap();
            let header_resp = ui.interact(rect, ui.scope_id().with("diff_popup_header_path"), Sense::hover());
            let cy = rect.center().y;
            if rect.width() >= 20.0 {
                let icon_at = Pos2::new(rect.left() + 12.0, cy);
                paint_file_icon(ui, FileIcon::for_name(name), icon_at, 16.0);
            }
            let left = rect.left() + 28.0;
            let width = (rect.right() - left - 4.0).max(0.0);
            lacks_for_file(ui.painter(), name, dir, width);
            let name_w = paint_truncated_text(
                ui.painter(),
                left,
                cy,
                width,
                name,
                ui_font(Weight::Medium, 13.0),
                p.foreground,
            );
            if !dir.is_empty() && width > name_w + 16.0 {
                paint_path(
                    ui.painter(),
                    left + name_w + 8.0,
                    cy,
                    (width - name_w - 8.0).max(0.0),
                    dir,
                    ui_font(Weight::Regular, 12.0),
                    p.foreground_extra_muted,
                );
            }
            tooltip(header_resp, p, &file.path, None);
        });
    });

    if is_reviewed {
        let (strip, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 2.0), Sense::hover());
        ui.painter()
            .rect_filled(strip, CornerRadius::ZERO, p.diff_add_text.gamma_multiply(0.7));
    }

    if file.is_loading() {
        show_loading(ui, p, "Loading changes");
        return;
    }
    let hidden = match file.status.as_deref() {
        Some("binary") => Some("Binary file"),
        _ if file.is_binary => Some("Binary file"),
        Some("too_large") => Some("Diff too large to display"),
        _ => None,
    };
    if let Some(reason) = hidden {
        let action = (!historical && status != FileStatusBadge::Deleted)
            .then(|| TextButton::new(ButtonKind::Secondary, "Open file").icon(Icon::Eye));
        if empty_state(ui, p, Icon::FileDiff, reason, &file.path, action) {
            *open_file = true;
        }
        return;
    }

    view.single_diff_cache
        .ensure_fresh_single_versioned(file, diff_version, view.diff_mode);
    if view.single_diff_cache.rows().is_empty() {
        let action = (!historical && status != FileStatusBadge::Deleted)
            .then(|| TextButton::new(ButtonKind::Secondary, "Open file").icon(Icon::Eye));
        if empty_state(
            ui,
            p,
            Icon::FileDiff,
            if historical { "No recorded line changes" } else { "No line changes" },
            &file.path,
            action,
        ) {
            *open_file = true;
        }
        return;
    }

    let key = if historical {
        "turn-diff".to_owned()
    } else {
        format!("changes/file/{}", file.path)
    };
    let _ = show_diff_rows(
        ui,
        p,
        &mut view.single_diff_cache,
        std::slice::from_ref(file),
        &view.reviewed_files,
        &mut view.pending_diff_scroll_y,
        review,
        view.diff_mode,
        code_font_size,
        &key,
    );
}

/// Where diff lines put their columns.
struct DiffLayout<'a> {
    p: &'a Palette,
    surface: Color32,
    metrics: CodeMetrics,
    gutter: f32,
    wrap_width: f32,
}

/// The open menu of a diff line.
#[derive(Clone)]
struct LineMenu {
    at: Pos2,
    /// Whether the menu has been on screen.
    opened: bool,
    line: String,
    reference: Option<String>,
}

impl LineMenu {
    fn id(ui: &Ui) -> egui::Id {
        ui.scope_id().with("diff_line_menu")
    }
}

#[derive(Default)]
struct ReviewLine {
    reference: Option<String>,
    read_only: bool,
}

impl ReviewLine {
    fn target(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        rect: Rect,
        path: &str,
        old: bool,
        number: Option<u32>,
        content: &str,
    ) {
        let Some(line) = number else { return };
        let side = if old { "old" } else { "new" };
        let id = ui.scope_id().with(("comment", path, side, line));
        let response = ui.interact(rect, id, Sense::click());
        let reference = || format!("Review {path}:{line} ({side})\n> {content}\n");
        if response.secondary_clicked() {
            let at = response.interact_pointer_pos().unwrap_or_else(|| rect.center());
            let reference = (!self.read_only).then(reference);
            let menu = LineMenu { at, opened: false, line: content.to_owned(), reference };
            ui.data_mut(|data| data.insert_temp(LineMenu::id(ui), menu));
        }
        if self.read_only {
            return;
        }
        if response.clicked() {
            self.reference = Some(reference());
        }
        if response.hovered() && !egui::Popup::is_any_open(ui.ctx()) {
            tooltip(response, p, "Add line to review draft", None);
        }
    }

    /// Shows the menu of the line that was clicked. It stays while the pointer is on other lines.
    fn show_menu(&mut self, ui: &Ui, p: &Palette) {
        let id = LineMenu::id(ui);
        let Some(menu) = ui.data(|data| data.get_temp::<LineMenu>(id)) else { return };
        let popup = id.with("popup");
        if menu.opened && !egui::Popup::is_id_open(ui.ctx(), popup) {
            ui.data_mut(|data| data.remove::<LineMenu>(id));
            return;
        }
        egui::Popup::new(popup, ui.ctx().clone(), menu.at, ui.layer_id())
            .kind(egui::PopupKind::Menu)
            .layout(Layout::top_down_justified(Align::Min))
            .style(egui::containers::menu::menu_style)
            .gap(0.0)
            .open_memory((!menu.opened).then_some(egui::SetOpenCommand::Bool(true)))
            .show(|ui| {
                ui.set_min_width(150.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                let copy = MenuRow { icon: Some(Icon::Copy), label: "Copy line", ..Default::default() };
                if menu_row(ui, p, copy).clicked() {
                    write_clipboard_text(ui.ctx(), &menu.line);
                    crate::browser::request_toast(ui.ctx(), Toast::done("Copied line"));
                }
                if let Some(reference) = &menu.reference {
                    let add = MenuRow { icon: Some(Icon::MessageSquare), label: "Add to review draft", ..Default::default() };
                    if menu_row(ui, p, add).clicked() {
                        self.reference = Some(reference.clone());
                    }
                }
            });
        ui.data_mut(|data| data.insert_temp(id, LineMenu { opened: true, ..menu }));
    }
}

#[derive(Default)]
struct DiffRowsOutcome {
    toggled_file: Option<usize>,
    reviewed_file: Option<usize>,
    visible_loading: Option<usize>,
}

/// Draws the visible diff rows with sticky file headers and an interactive right-edge minimap rail.
#[allow(clippy::too_many_arguments)]
fn show_diff_rows(
    ui: &mut Ui,
    p: &Palette,
    cache: &mut DiffCache,
    files: &[crate::protocol::ParsedDiffFile],
    reviewed: &std::collections::BTreeSet<String>,
    pending_scroll_y: &mut Option<f32>,
    review: &mut ReviewLine,
    mode: DiffViewMode,
    font_size: f32,
    scroll_key: &str,
) -> DiffRowsOutcome {
    let metrics = CodeMetrics::new(ui, font_size, 1.7);
    let line_h = metrics.row_height;
    let header_h = ui_row(DIFF_HEADER_HEIGHT);
    let left = ui.available_rect_before_wrap().left();
    let gutter = metrics.gutter(cache.max_line_number());
    let mut outcome = DiffRowsOutcome::default();
    let mut layout_key = [0u32; 4];
    let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]);
    if let Some(target_y) = pending_scroll_y.take() {
        area = area.vertical_scroll_offset(target_y);
    }
    let output = tab_scroll(ui, scroll_key, area, |ui, area| {
        show_with_end_fades(ui, area, |ui, viewport| {
            let origin = ui.max_rect().min;
            let content_right = (left + viewport.width() - MINIMAP_GUTTER).max(left + 1.0);
            let view = Rangef::new(left, content_right);
            let (cell_width, gutters) = match mode {
                DiffViewMode::Unified => (view.span(), 2.0),
                DiffViewMode::Split => {
                    let middle = view.center().floor();
                    ((middle - view.min).min(view.max - middle - 1.0), 1.0)
                }
            };
            let wrap_width = (cell_width - gutters * gutter - diff_sign_width(font_size) - 8.0)
                .floor()
                .max(1.0);
            let layout = DiffLayout {
                p,
                surface: active_diff_surface(ui, p),
                metrics,
                gutter,
                wrap_width,
            };
            let text_height = |source| {
                let text = DiffCache::line_text(files, source);
                if layout.fits_single_line(text) {
                    return line_h;
                }
                let galley = ui.painter().layout(
                    clamp_diff_line(text).to_owned(),
                    layout.metrics.font.clone(),
                    Color32::PLACEHOLDER,
                    layout.wrap_width,
                );
                galley.size().y + 2.0 * layout.text_inset(&galley)
            };
            layout_key = [
                wrap_width.to_bits(),
                font_size.to_bits(),
                header_h.to_bits(),
                ui.pixels_per_point().to_bits(),
            ];
            let mut visible_bounds: Vec<(usize, u32, u32)> = Vec::new();
            {
                let (rows, offsets, _) = cache.wrapped_offsets(layout_key, |row| {
                    let height = match row {
                        FlatDiffRow::FileHeader { .. } => return header_h,
                        FlatDiffRow::UnifiedLine { line_ref, .. } => text_height(*line_ref),
                        FlatDiffRow::SplitLine { left, right } => left
                            .iter()
                            .chain(right)
                            .map(|cell| text_height(cell.line_ref))
                            .fold(0.0, f32::max),
                        FlatDiffRow::HunkHeader { .. } => return line_h,
                    };
                    height.max(line_h)
                });
                let first = offsets[1..].partition_point(|&bottom| bottom <= viewport.top());
                let mut record = |line_ref: crate::diff_cache::DiffLineRef| {
                    let fidx = line_ref.file_idx as usize;
                    if let Some(entry) = visible_bounds.iter_mut().find(|(f, _, _)| *f == fidx) {
                        if (line_ref.hunk_idx, line_ref.line_idx) > (entry.1, entry.2) {
                            entry.1 = line_ref.hunk_idx;
                            entry.2 = line_ref.line_idx;
                        }
                    } else {
                        visible_bounds.push((fidx, line_ref.hunk_idx, line_ref.line_idx));
                    }
                };
                for (index, row) in rows.iter().enumerate().skip(first) {
                    if offsets[index] > viewport.bottom() {
                        break;
                    }
                    match row {
                        FlatDiffRow::UnifiedLine { line_ref, .. } => record(*line_ref),
                        FlatDiffRow::SplitLine { left, right } => {
                            if let Some(cell) = left {
                                record(cell.line_ref);
                            }
                            if let Some(cell) = right {
                                record(cell.line_ref);
                            }
                        }
                        _ => {}
                    }
                }
            }
            let mut visible_keys: Vec<(usize, Option<FileDiffSyntaxKey>)> =
                Vec::with_capacity(visible_bounds.len());
            let mut needs_more_highlight = false;
            for &(file_idx, max_hunk, max_line) in &visible_bounds {
                let key = cache.syntax_key(files, file_idx);
                if let (Some(key), Some(file)) = (key, files.get(file_idx))
                    && ensure_file_diff_highlighted(
                        ui.ctx(),
                        file,
                        key,
                        max_hunk as usize,
                        max_line as usize,
                    )
                {
                    needs_more_highlight = true;
                }
                visible_keys.push((file_idx, key));
            }
            if needs_more_highlight {
                ui.ctx().request_repaint();
            }
            let syntax_key_for = |file_idx: u32| -> Option<FileDiffSyntaxKey> {
                visible_keys
                    .iter()
                    .find(|(f, _)| *f == file_idx as usize)
                    .and_then(|(_, k)| *k)
            };
            let (rows, offsets, file_headers) = cache.wrapped_offsets(layout_key, |_| line_h);
            ui.set_min_size(Vec2::new(viewport.width(), offsets[rows.len()]));
            let first = offsets[1..].partition_point(|&bottom| bottom <= viewport.top());
            let next_header = file_headers.partition_point(|&index| offsets[index] < viewport.top());
            let pinned = next_header.checked_sub(1).and_then(|previous| {
                let index = file_headers[previous];
                let end = file_headers.get(next_header).copied().unwrap_or(rows.len());
                let top = viewport.top().min(offsets[end] - header_h);
                (top > offsets[index]).then(|| {
                    let y = origin.y + top;
                    (index, Rect::from_x_y_ranges(view, y..=y + header_h))
                })
            });
            if let Some((_, rect)) = pinned {
                pane::zone(rect);
            }
            let over_pinned = pinned.is_some_and(|(_, rect)| ui.rect_contains_pointer(rect));
            let mut file_header = |ui: &Ui, index: usize, rect: Rect| {
                let row = &rows[index];
                let FlatDiffRow::FileHeader { file_idx, hidden, .. } = row else {
                    return;
                };
                let path = files.get(*file_idx).map_or("", |f| f.path.as_str());
                let is_reviewed = reviewed.contains(path);
                let id = ui.scope_id().with(("diff_file", file_idx));
                let sense = if hidden.is_some() { Sense::hover() } else { Sense::click() };
                let resp = ui.interact(rect, id, sense);
                let check_center = Pos2::new(rect.right() - 10.0 - 7.0 - 20.0, rect.center().y);
                let check_rect = Rect::from_center_size(check_center, Vec2::splat(20.0));
                let check_id = ui.scope_id().with(("diff_file_reviewed", file_idx));
                let check_resp = ui.interact(check_rect, check_id, Sense::click());
                paint_diff_file_header(
                    ui,
                    p,
                    rect,
                    path,
                    row,
                    is_reviewed,
                    &resp,
                    &check_resp,
                    index > 0,
                );
                let review_tip = if is_reviewed { "Mark as unreviewed" } else { "Mark as reviewed" };
                name_button(ui, p, &check_resp, review_tip);
                let check_hovered = check_resp.contains_pointer();
                tooltip(check_resp.clone(), p, review_tip, None);
                if !check_hovered {
                    tooltip(resp.clone(), p, path, None);
                }
                flow::opens(&resp);
                if check_resp.clicked() {
                    outcome.reviewed_file = Some(*file_idx);
                } else if resp.clicked() && !check_resp.hovered() {
                    outcome.toggled_file = Some(*file_idx);
                }
            };
            for (index, row) in rows.iter().enumerate().skip(first) {
                let top = offsets[index];
                if top > viewport.bottom() {
                    break;
                }
                let bottom = offsets[index + 1];
                let rect = Rect::from_x_y_ranges(view, origin.y + top..=origin.y + bottom);
                pane::zone(rect);
                if matches!(row, FlatDiffRow::SplitLine { .. }) {
                    pane::zone(rect.with_max_x(rect.center().x.floor()));
                }
                if !matches!(row, FlatDiffRow::FileHeader { .. }) {
                    super::glass::paint_code_plate(ui.painter(), rect, p);
                }
                let row_hovered = !over_pinned && ui.rect_contains_pointer(rect);
                if row_hovered {
                    let target = match row {
                        FlatDiffRow::UnifiedLine { old_line, new_line, line_ref, .. } =>
                            Some((rect, new_line.is_none(), new_line.or(*old_line), *line_ref)),
                        FlatDiffRow::SplitLine { left, right } => {
                            let middle = rect.center().x.floor();
                            let left_rect = rect.with_max_x(middle);
                            let old = ui.rect_contains_pointer(left_rect);
                            let half_rect = if old { left_rect } else { rect.with_min_x(middle + 1.0) };
                            (if old { left } else { right }).as_ref().map(|cell| (half_rect, old, cell.line_num, cell.line_ref))
                        }
                        _ => None,
                    };
                    if let Some((hit_rect, old, line, source)) = target
                        && let Some(file) = files.get(source.file_idx as usize)
                    {
                        review.target(ui, p, hit_rect, &file.path, old, line, DiffCache::line_text(files, source));
                    }
                }
                match row {
                    FlatDiffRow::FileHeader {
                        file_idx,
                        hidden,
                        ..
                    } => {
                        if *hidden == Some("loading") && outcome.visible_loading.is_none() {
                            outcome.visible_loading = Some(*file_idx);
                        }
                        if pinned.is_none_or(|(pinned_index, _)| pinned_index != index) {
                            file_header(ui, index, rect);
                        }
                    }
                    FlatDiffRow::HunkHeader { file_idx, hunk_idx, header_line } => {
                        let header = DiffCache::hunk_header(files, *file_idx, *hunk_idx, *header_line);
                        ui.painter()
                            .rect_filled(rect, CornerRadius::ZERO, neutral_fill(p));
                        paint_truncated_text(
                            ui.painter(),
                            rect.left() + 12.0,
                            rect.center().y,
                            (rect.width() - 24.0).max(0.0),
                            header,
                            layout.metrics.font.clone(),
                            p.foreground_extra_muted,
                        );
                    }
                    FlatDiffRow::UnifiedLine {
                        kind,
                        old_line,
                        new_line,
                        line_ref,
                        pair_line,
                    } => {
                        let key = syntax_key_for(line_ref.file_idx);
                        with_file_diff_spans(
                            key,
                            line_ref.hunk_idx as usize,
                            line_ref.line_idx as usize,
                            |spans| {
                                layout.paint_line(
                                    ui,
                                    rect,
                                    *kind,
                                    &[*old_line, *new_line],
                                    DiffCache::line_text(files, *line_ref),
                                    spans,
                                    DiffCache::unified_highlight(files, *kind, *line_ref, *pair_line),
                                );
                            },
                        );
                        if row_hovered {
                            ui.painter().rect_filled(
                                rect,
                                CornerRadius::ZERO,
                                p.foreground.gamma_multiply(0.035),
                            );
                        }
                    }
                    FlatDiffRow::SplitLine { left, right } => {
                        let middle = rect.center().x.floor();
                        let text = |cell: &SplitCell| DiffCache::line_text(files, cell.line_ref);
                        let (a, b) = match (left, right) {
                            (Some(l), Some(r)) if l.kind != r.kind => crate::diff_cache::compute_word_diff(text(l), text(r)),
                            _ => (None, None),
                        };
                        let left_key = left.as_ref().and_then(|c| syntax_key_for(c.line_ref.file_idx));
                        let right_key = right.as_ref().and_then(|c| syntax_key_for(c.line_ref.file_idx));
                        layout.paint_cell(ui, rect.with_max_x(middle), left.as_ref(), files, left_key, a);
                        layout.paint_cell(ui, rect.with_min_x(middle + 1.0), right.as_ref(), files, right_key, b);
                        if row_hovered {
                            ui.painter().rect_filled(
                                rect,
                                CornerRadius::ZERO,
                                p.foreground.gamma_multiply(0.035),
                            );
                        }
                        paint_vertical_rule(ui, middle, rect.y_range(), p.border);
                    }
                }
            }
            if let Some((index, rect)) = pinned {
                ui.painter().rect_filled(rect, CornerRadius::ZERO, layout.surface);
                file_header(ui, index, rect);
                ui.painter().hline(
                    rect.x_range(),
                    rect.bottom() - 0.5,
                    Stroke::new(1.0, p.border),
                );
            }
            review.show_menu(ui, p);
        })
    });

    let viewport_rect = output.inner_rect;
    let total_height = output.content_size.y;
    if total_height > viewport_rect.height() + 1.0 && viewport_rect.height() >= 36.0 {
        paint_diff_minimap(
            ui,
            p,
            cache,
            layout_key,
            scroll_key,
            viewport_rect,
            output.state.clamped_offset().y,
            total_height,
            pending_scroll_y,
        );
    }
    outcome
}

#[allow(clippy::too_many_arguments)]
fn paint_diff_minimap(
    ui: &Ui,
    p: &Palette,
    cache: &mut DiffCache,
    layout_key: [u32; 4],
    scroll_key: &str,
    viewport_rect: Rect,
    scroll_y: f32,
    total_height: f32,
    pending_scroll_y: &mut Option<f32>,
) {
    let hit_rect = Rect::from_min_max(
        Pos2::new(viewport_rect.right() - MINIMAP_GUTTER, viewport_rect.top()),
        viewport_rect.max,
    );
    let rail = Rect::from_min_max(
        Pos2::new(viewport_rect.right() - 7.0, viewport_rect.top() + 3.0),
        Pos2::new(viewport_rect.right() - 2.0, viewport_rect.bottom() - 3.0),
    );
    if rail.height() < 24.0 {
        return;
    }

    let id = ui.scope_id().with(("diff_minimap", scroll_key));
    let resp = ui
        .interact(hit_rect, id, Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Slider, ui.is_enabled(), "Diff overview scrollbar")
    });
    let active = resp.hovered() || resp.dragged();
    let painter = ui.painter().with_clip_rect(viewport_rect.intersect(ui.clip_rect()));

    if active {
        painter.rect_filled(hit_rect, CornerRadius::ZERO, p.foreground.gamma_multiply(0.04));
    }

    let buckets = ((rail.height() / 2.5).round() as usize).clamp(24, 160);
    let marks = cache.cached_minimap_marks(layout_key, buckets);
    if !marks.is_empty() {
        let step = rail.height() / marks.len() as f32;
        let mut idx = 0;
        while idx < marks.len() {
            let mark = marks[idx];
            if mark == DiffMinimapMark::Empty {
                idx += 1;
                continue;
            }
            let start = idx;
            while idx < marks.len() && marks[idx] == mark {
                idx += 1;
            }
            let color = match mark {
                DiffMinimapMark::Add => p.diff_add_text.gamma_multiply(0.75),
                DiffMinimapMark::Remove => p.diff_del_text.gamma_multiply(0.75),
                DiffMinimapMark::Mixed => p.status_warning.gamma_multiply(0.8),
                DiffMinimapMark::Header => p.foreground.gamma_multiply(0.32),
                DiffMinimapMark::Empty => continue,
            };
            let y0 = rail.top() + start as f32 * step;
            let y1 = (rail.top() + idx as f32 * step).max(y0 + 1.5);
            let mark_rect = Rect::from_min_max(Pos2::new(rail.left(), y0), Pos2::new(rail.right(), y1));
            painter.rect_filled(mark_rect, theme_radius(p, 1), color);
        }
    }

    let thumb_h = ((viewport_rect.height() / total_height) * rail.height()).clamp(16.0, rail.height());
    let max_scroll = (total_height - viewport_rect.height()).max(1.0);
    let frac = (scroll_y / max_scroll).clamp(0.0, 1.0);
    let thumb_top = rail.top() + frac * (rail.height() - thumb_h);
    let thumb = Rect::from_min_size(
        Pos2::new(rail.left() - 1.0, thumb_top),
        Vec2::new(rail.width() + 2.0, thumb_h),
    );
    painter.rect_filled(
        thumb,
        theme_radius(p, 3),
        p.foreground.gamma_multiply(if active { 0.30 } else { 0.16 }),
    );

    if (resp.clicked() || resp.dragged())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let click_frac = ((pos.y - rail.top()) / rail.height()).clamp(0.0, 1.0);
        let target = (click_frac * total_height - viewport_rect.height() * 0.5).clamp(0.0, max_scroll);
        *pending_scroll_y = Some(target);
        ui.ctx().request_repaint();
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_diff_file_header(
    ui: &Ui,
    p: &Palette,
    rect: Rect,
    path: &str,
    row: &FlatDiffRow,
    is_reviewed: bool,
    resp: &Response,
    check_resp: &Response,
    ruled: bool,
) {
    let FlatDiffRow::FileHeader {
        status,
        additions,
        deletions,
        collapsed,
        hidden,
        ..
    } = row
    else {
        return;
    };
    let painter = ui.painter();
    paint_hover(ui, p, resp.id, rect, CornerRadius::ZERO, resp.hovered() || resp.has_focus());
    paint_focus_ring(ui, p, rect, resp);
    if hidden.is_none() {
        resp.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::DisclosureTriangle,
                ui.is_enabled(),
                !collapsed,
                path,
            )
        });
    }
    if ruled {
        let y = rect.top() + 0.5;
        painter.hline(rect.x_range(), y, Stroke::new(1.0, p.border));
    }
    let cy = rect.center().y;
    let chevron = if *collapsed {
        Icon::ChevronRight
    } else {
        Icon::ChevronDown
    };
    if hidden.is_none() {
        let at = Pos2::new(rect.left() + 18.0, cy);
        paint_icon(ui, chevron, at, 14.0, p.foreground_muted);
    }
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let at = Pos2::new(rect.left() + 38.0, cy);
    paint_file_icon(ui, FileIcon::for_name(name), at, 16.0);

    let badge_center = Pos2::new(rect.right() - 10.0 - 7.0, cy);
    paint_change_status_icon(ui, *status, badge_center, p);

    let check_rect = check_resp.rect;
    let check_hot = check_resp.hovered() || check_resp.has_focus();
    let check_radius = theme_radius(p, 5);
    if is_reviewed {
        let alpha = if p.dark {
            if check_hot { 0.24 } else { 0.18 }
        } else if check_hot {
            0.20
        } else {
            0.14
        };
        painter.rect_filled(check_rect, check_radius, p.diff_add_text.gamma_multiply(alpha));
        if p.high_contrast {
            painter.rect_stroke(
                check_rect,
                check_radius,
                Stroke::new(1.0, p.border_accent),
                egui::StrokeKind::Inside,
            );
        }
    } else {
        paint_hover(ui, p, check_resp.id, check_rect, check_radius, check_hot);
    }
    let check_color = if is_reviewed {
        p.diff_add_text
    } else if check_hot {
        p.foreground
    } else {
        p.dimmed(p.foreground_extra_muted, 0.7)
    };
    paint_icon(ui, Icon::CircleCheck, check_rect.center(), 13.0, check_color);

    let left = rect.left() + 52.0;
    let mut right = check_rect.left() - 6.0;
    let small = ui_font(Weight::Regular, 11.5);
    if let Some(reason) = hidden {
        let galley = cached_no_wrap_galley(painter, reason, small.clone(), p.foreground_extra_muted);
        let w = galley.size().x;
        if right - w >= left + 32.0 {
            let at = Pos2::new(right - w, row_galley_top(painter, cy, &galley));
            painter.galley(at, galley, p.foreground_extra_muted);
            right -= w + 8.0;
        }
    } else if rect.width() >= 340.0 && right - left >= 140.0 && (*additions > 0 || *deletions > 0) {
        right = paint_diffstat_bar(painter, p, right, cy, *additions, *deletions);
    }
    right = paint_trailing_diff_stats(painter, p, left + 32.0, right, cy, *additions, *deletions);

    let width = (right - left).max(0.0);
    let font = ui_font(Weight::Medium, 13.0);
    let name_color = if is_reviewed {
        p.dimmed(p.foreground, 0.6)
    } else {
        p.foreground
    };
    lacks_for_file(painter, name, dir, width);
    let name_w = paint_truncated_text(painter, left, cy, width, name, font, name_color);
    paint_path(
        painter,
        left + name_w + 8.0,
        cy,
        (width - name_w - 8.0).max(0.0),
        dir,
        ui_font(Weight::Regular, 12.0),
        p.foreground_extra_muted,
    );
}

impl DiffLayout<'_> {
    #[inline]
    fn fits_single_line(&self, content: &str) -> bool {
        if content.is_empty() {
            return true;
        }
        if !content.is_ascii() || self.metrics.column_width <= 0.0 {
            return false;
        }
        (display_columns(content) as f32 + 1.0) * self.metrics.column_width <= self.wrap_width
    }

    fn text_inset(&self, galley: &Galley) -> f32 {
        let first_row_height = galley.rows.first().map_or(0.0, |row| row.size.y);
        (self.metrics.row_height - first_row_height).max(0.0) * 0.5
    }

    fn paint_cell(
        &self,
        ui: &Ui,
        rect: Rect,
        cell: Option<&SplitCell>,
        files: &[crate::protocol::ParsedDiffFile],
        syntax_key: Option<FileDiffSyntaxKey>,
        highlight: Option<WordHighlight>,
    ) {
        match cell {
            Some(cell) => with_file_diff_spans(
                syntax_key,
                cell.line_ref.hunk_idx as usize,
                cell.line_ref.line_idx as usize,
                |spans| {
                    self.paint_line(
                        ui,
                        rect,
                        cell.kind,
                        &[cell.line_num],
                        DiffCache::line_text(files, cell.line_ref),
                        spans,
                        highlight,
                    );
                },
            ),
            None => {
                ui.painter().rect_filled(
                    rect,
                    CornerRadius::ZERO,
                    self.p.foreground.gamma_multiply(0.025),
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_line(
        &self,
        ui: &Ui,
        rect: Rect,
        kind: DiffLineKind,
        numbers: &[Option<u32>],
        content: &str,
        spans: &[crate::highlight::Span],
        highlight: Option<WordHighlight>,
    ) {
        let p = self.p;
        let painter = ui.painter();
        let (fill, accent, sign) = match kind {
            DiffLineKind::Add => (p.diff_add_bg, p.diff_add_text, "+"),
            DiffLineKind::Remove => (p.diff_del_bg, p.diff_del_text, "−"),
            DiffLineKind::Context => (Color32::TRANSPARENT, p.foreground_muted, ""),
        };
        painter.rect_filled(rect, CornerRadius::ZERO, fill);
        if kind != DiffLineKind::Context {
            let accent_bar = Rect::from_min_max(
                rect.min,
                Pos2::new((rect.left() + 2.0).min(rect.right()), rect.bottom()),
            );
            painter.rect_filled(accent_bar, CornerRadius::ZERO, accent.gamma_multiply(0.85));
        }
        let cy = rect.top() + self.metrics.row_height * 0.5;
        let mut x = rect.left();
        for number in numbers {
            x += self.gutter;
            if let Some(number) = number {
                self.metrics
                    .paint_number(painter, x, cy, *number as usize, p);
            }
        }
        let font = self.metrics.font.clone();
        let sign_width = diff_sign_width(font.size);
        if !sign.is_empty() {
            let sign_at = Pos2::new(x + sign_width * 0.375, cy);
            paint_cached_text(painter, sign_at, Align2::CENTER_CENTER, sign, font, accent);
        }
        x += sign_width;

        // Two sides share the width.
        let sides = if numbers.len() == 1 { 2.0 } else { 1.0 };
        fit::lacks(painter, |width| {
            let line = self.metrics.line_width(content, width) + self.metrics.column_width;
            (line - self.wrap_width) * sides
        });
        let galley = cached_diff_galley(
            ui,
            p,
            self.surface,
            kind,
            content,
            spans,
            highlight,
            &self.metrics.font,
            self.wrap_width,
        );
        let first_row = galley.rows.first().map_or(0.0, |row| row.size.y);
        let top = code_top(cy, first_row);
        painter
            .with_clip_rect(rect.with_min_x(x).intersect(ui.clip_rect()))
            .galley(Pos2::new(x, top), galley, p.foreground);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resetting_review_marks_asks_first() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let frame = |events: Vec<egui::Event>| {
            let mut cleared = false;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(280.0, 200.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| cleared = show_review_progress(ui, &p, 2, 3));
            });
            out.textures_delta.clear();
            (out, cleared)
        };
        // Whether clicking the button `name` clears the marks.
        let click = |name: &str| {
            let (out, _) = frame(Vec::new());
            let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
            let bounds = nodes
                .iter()
                .find(|(_, node)| node.label() == Some(name))
                .and_then(|(_, node)| node.bounds())
                .unwrap_or_else(|| panic!("no button {name}"));
            let pos = Pos2::new(((bounds.x0 + bounds.x1) / 2.0) as f32, ((bounds.y0 + bounds.y1) / 2.0) as f32);
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(vec![egui::Event::PointerMoved(pos), button(true), button(false)]).1
        };
        assert!(!click("Reset reviewed files"));
        assert!(!click("Keep"));
        assert!(!click("Reset reviewed files"));
        assert!(click("Clear marks"));
    }
    use crate::diff_cache::{ProcessFoldMode, ProcessGroupMode, ProcessQuickFilter, ProcessSort};
    use crate::processes::{Owner, ProcessInfo};

    #[test]
    fn every_tab_ends_before_the_refresh_button() {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        ctx.set_fonts(crate::theme::fonts_of(false));
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        // The number of buttons, and whether the tabs have names.
        let buttons = |state: &mut AppState, width: f32| {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 200.0)));
            let input = egui::RawInput { screen_rect, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| _ = show_tabs(ui, state, &p));
            out.textures_delta.clear();
            let update = out.platform_output.accesskit_update.take().expect("accessible names");
            let mut spans: Vec<(f64, f64)> = update
                .nodes
                .iter()
                .filter(|(_, node)| matches!(node.role(), egui::accesskit::Role::Button | egui::accesskit::Role::RadioButton))
                .filter_map(|(_, node)| node.bounds().map(|bounds| (bounds.x0, bounds.x1)))
                .collect();
            spans.sort_by(|a, b| a.0.total_cmp(&b.0));
            assert!(spans.windows(2).all(|pair| pair[0].1 <= pair[1].0), "{width}: {spans:?}");
            let has_names = out.shapes.iter().any(|clipped| matches!(&clipped.shape, egui::Shape::Text(t) if t.galley.text() == "Processes"));
            (spans.len(), has_names)
        };

        let worker = crate::protocol::ProviderSubagentDescriptor { parent_agent_id: "agent-0".into(), ..Default::default() };
        state.selected_agent_id = Some("agent-0".into());
        for (workers, active) in [(0, ExplorerTab::Files), (12, ExplorerTab::Files), (12, ExplorerTab::Board), (12, ExplorerTab::Cua)] {
            state.provider_subagents.insert("agent-0".into(), vec![worker.clone(); workers]);
            state.explorer.active_tab = active;
            for width in (240..=640).step_by(20) {
                let (count, has_names) = buttons(&mut state, width as f32);
                assert!(count >= if workers > 0 { 6 } else { 5 }, "{count} buttons");
                // The usual width has room for the names of the common tabs.
                assert!(has_names || width < 340 || active != ExplorerTab::Files, "{width}");
            }
        }

        // The narrowest explorer has room for all nine tabs.
        let plugin = |id: &str| crate::plugins::PluginListItem {
            id: id.into(),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        };
        state.plugins = ["sortie", crate::cua::PLUGIN].map(plugin).into();
        state.connection = ConnectionState::Connected(Default::default());
        state.selected_workspace_id = Some("workspace-0".into());
        state.explorer.active_tab = ExplorerTab::Board;
        assert_eq!(buttons(&mut state, MIN_WIDTH - 1.0).0, 10);
    }

    #[test]
    fn gutter_digits_share_code_baselines_across_sizes_and_scales() {
        for scale in [1.0, 1.25, 1.5] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(scale);
            let p = Palette::for_theme(crate::theme::ThemeKind::Light);
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                for size in 10..=21 {
                    let metrics = CodeMetrics::new(ui, size as f32, 1.4);
                    let y = 20.0 + (size - 10) as f32 * 32.0;
                    let row = Rect::from_min_size(Pos2::new(40.0, y), Vec2::new(200.0, metrics.row_height));
                    metrics.paint_number(ui.painter(), row.left(), row.center().y, 12, &p);
                    let galley = cached_no_wrap_galley(ui.painter(), "12", metrics.font, p.foreground);
                    paint_code(ui, row, 0.0, galley, p.foreground, Color32::TRANSPARENT);
                }
            });
            output.textures_delta.clear();
            let baselines: Vec<_> = output.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.pos.y + super::super::widgets::first_baseline(&text.galley)),
                _ => None,
            }).collect();
            assert_eq!(baselines.len(), 24);
            for pair in baselines.chunks_exact(2) {
                assert_eq!(pair[0], pair[1], "scale {scale}");
            }
        }
    }

    #[test]
    fn code_fades_where_it_is_cut_and_the_gutter_does_not() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 200.0));
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let sides = |scroll: f32| {
            let mut found = Vec::new();
            for _ in 0..8 {
                let events = vec![
                    egui::Event::PointerMoved(screen.center()),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: Vec2::new(-scroll, 0.0),
                        source: egui::MouseWheelSource::Wheel,
                        phase: egui::TouchPhase::Move,
                        modifiers: egui::Modifiers::NONE,
                    },
                ];
                let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
                let mut output = ctx.run_ui(input, |ui| {
                    let long = "x".repeat(200);
                    show_source(ui, &p, Id::unique("source"), "a.txt", &format!("{long}\nshort"), 12.0);
                });
                output.textures_delta.clear();
                found = output
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Mesh(mesh) => Some(mesh.calc_bounds()),
                        _ => None,
                    })
                    .collect();
            }
            found
        };
        let unmoved = sides(0.0);
        assert_eq!(unmoved.len(), 1, "{unmoved:?}");
        assert_eq!(unmoved[0].right(), screen.right());
        let moved = sides(20.0);
        let first_row = moved.iter().filter(|fade| fade.top() < 10.0).count();
        assert_eq!(first_row, 2, "{moved:?}");
        assert!(moved.iter().all(|fade| fade.left() >= 30.0), "{moved:?}");
    }

    #[test]
    fn no_changes_are_only_reported_once_the_daemon_has_answered() {
        let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
        let (events, event_rx) = crossbeam_channel::unbounded();
        let ctx = egui::Context::default();
        let mut state = AppState::new(
            String::new(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            Some(crate::client::DaemonClientHandle { cmd_tx, event_rx }),
            crate::config::AppConfig::default(),
        );
        let workspace = serde_json::json!({ "id": "w", "workspaceDirectory": "/w" });
        state.workspaces.insert("w".into(), serde_json::from_value(workspace).unwrap());
        state.show_right_explorer = true;
        state.explorer.active_tab = ExplorerTab::Changes;
        let shows = |state: &mut AppState, text: &str| {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 480.0));
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| show_right_explorer(ui, state));
            out.textures_delta.clear();
            out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == text))
        };
        let answer = |state: &mut AppState, error: Option<&str>| {
            let (cwd, error) = ("/w".to_owned(), error.map(ToOwned::to_owned));
            let compare = crate::protocol::DiffCompare::uncommitted();
            let answer = crate::client::DaemonEvent::DiffLoaded {
                cwd,
                compare,
                epoch: 0,
                files: Vec::new(),
                error,
                complete: true,
            };
            events.send(answer).unwrap();
            state.drain_daemon_events(&ctx);
        };

        assert!(shows(&mut state, "No workspace open"));
        state.selected_workspace_id = Some("w".into());
        state.checkout_statuses.insert(
            "/w".into(),
            crate::protocol::CheckoutStatus {
                cwd: "/w".into(),
                is_git: true,
                ..Default::default()
            },
        );
        for _ in 0..2 {
            state.refresh_explorer_for_selected();
            assert!(matches!(sent.try_recv(), Ok(UiCommand::FetchCheckoutStatus { cwd }) if cwd == "/w"));
            assert!(matches!(sent.try_recv(), Ok(UiCommand::FetchDiff { cwd, .. }) if cwd == "/w"));
            assert!(shows(&mut state, "Loading changes"));
            assert!(!shows(&mut state, "No changes"));
            answer(&mut state, None);
            assert!(shows(&mut state, "No changes"));
        }
        answer(&mut state, Some("Not a git repository"));
        assert!(shows(&mut state, "Not a git repository"));
        state.connection = ConnectionState::Disconnected("gone".into());
        state.refresh_explorer_for_selected();
        assert!(shows(&mut state, "Not connected"));
        state.explorer.active_tab = ExplorerTab::Files;
        assert!(shows(&mut state, "Not connected") && !shows(&mut state, "Loading files"));
        state.connection = ConnectionState::Connecting(String::new());
        assert!(shows(&mut state, "Loading files"));
    }

    #[test]
    fn uncommitted_empty_state_offers_all_changes_when_branch_has_diff_stat() {
        let ctx = egui::Context::default();
        let (cmd_tx, _sent) = tokio::sync::mpsc::unbounded_channel();
        let (_events, event_rx) = crossbeam_channel::unbounded();
        let mut state = AppState::new(
            String::new(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            Some(crate::client::DaemonClientHandle { cmd_tx, event_rx }),
            crate::config::AppConfig::default(),
        );
        let workspace = serde_json::json!({
            "id": "w",
            "workspaceDirectory": "/w",
            "branch": "wip/feature",
            "diffStat": { "additions": 113000, "deletions": 85200 }
        });
        state.workspaces.insert("w".into(), serde_json::from_value(workspace).unwrap());
        state.selected_workspace_id = Some("w".into());
        state.checkout_statuses.insert(
            "/w".into(),
            crate::protocol::CheckoutStatus {
                cwd: "/w".into(),
                is_git: true,
                current_branch: Some("wip/feature".into()),
                is_dirty: Some(false),
                base_ref: Some("main".into()),
                comparison_base_ref: Some("refs/remotes/origin/main".into()),
                ahead: Some(5),
                behind: Some(0),
            },
        );
        state.show_right_explorer = true;
        state.explorer.active_tab = ExplorerTab::Changes;
        state.explorer.current_cwd = "/w".into();
        state.explorer.diff_scope = DiffScope::Uncommitted;
        state.explorer.diff_loaded = true;

        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 480.0));
        let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| show_right_explorer(ui, &mut state));
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t == "No uncommitted changes"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Show all changes"), "{texts:?}");
    }

    #[test]
    fn changes_tree_renders_compressed_folders_and_opens_file_diff_on_click() {
        let ctx = egui::Context::default();
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        state.selected_agent_id = Some("review".into());
        state.active_view = crate::state::ActiveView::Conversation;
        state.composer_text = "Existing draft".into();
        state.show_right_explorer = true;
        state.explorer.active_tab = ExplorerTab::Changes;
        state.explorer.diff_files = vec![
            serde_json::from_value(serde_json::json!({
                "path": ".github/workflows/release.yml",
                "additions": 141,
                "deletions": 26,
                "hunks": [{
                    "oldStart": 1,
                    "newStart": 1,
                    "header": "@@ -1,1 +1,2 @@",
                    "lines": [
                        { "type": "context", "content": "name: release" },
                        { "type": "add", "content": "on: push" }
                    ]
                }]
            }))
            .unwrap(),
            serde_json::from_value(serde_json::json!({
                "path": "native/hexu-ui/src/main.rs",
                "additions": 67320,
                "deletions": 16,
                "isNew": true,
                "hunks": []
            }))
            .unwrap(),
        ];

        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 480.0));
        let mut run = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                show_right_explorer(ui, &mut state);
                show_diff_popup(ui.ctx(), &mut state);
            });
            out.textures_delta.clear();
            out.shapes
        };

        let _ = run(Vec::new());
        let shapes = run(Vec::new());
        let text_pos = |needle: &str| {
            shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == needle => Some(t.pos),
                _ => None,
            })
        };
        assert!(text_pos(".github/workflows").is_some(), "should show compressed folder");
        assert!(text_pos("+67.3k").is_some(), "should format large counts with k suffix");
        let file_pos = text_pos("release.yml").expect("should show file basename");

        let click = |pressed| {
            vec![egui::Event::PointerButton {
                pos: file_pos + Vec2::new(10.0, 6.0),
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]
        };
        let _ = run(click(true));
        let _ = run(click(false));
        let shapes = run(Vec::new());
        assert!(
            shapes.iter().any(|s| match &s.shape {
                egui::Shape::Text(t) => t.galley.text().contains("on: push"),
                _ => false,
            }),
            "clicking a file row in the Changes tree should open its diff"
        );
        let pos = shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text().contains("on: push") => Some(t.pos + Vec2::new(4.0, 6.0)),
            _ => None,
        }).unwrap();
        run(vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            run(vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
        assert!(!is_diff_open(&state), "the popup makes way for the draft");
        assert_eq!(state.composer_text, "Existing draft\n\nReview .github/workflows/release.yml:2 (new)\n> on: push\n");
        assert!(state.focus_composer);
    }

    #[test]
    fn single_file_diff_supports_keyboard_navigation_and_reviewed_toggle() {
        let ctx = egui::Context::default();
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        state.show_right_explorer = true;
        state.right_explorer_width = 420.0;
        state.explorer.active_tab = ExplorerTab::Changes;
        state.explorer.diff_loaded = true;
        state.explorer.diff_files = vec![
            serde_json::from_value(serde_json::json!({
                "path": "src/alpha.rs",
                "additions": 1,
                "deletions": 0,
                "hunks": [{
                    "oldStart": 1,
                    "newStart": 1,
                    "header": "@@ -1,0 +1,1 @@",
                    "lines": [{ "type": "add", "content": "fn alpha() {}" }]
                }]
            }))
            .unwrap(),
            serde_json::from_value(serde_json::json!({
                "path": "src/beta.rs",
                "additions": 1,
                "deletions": 0,
                "hunks": [{
                    "oldStart": 1,
                    "newStart": 1,
                    "header": "@@ -1,0 +1,1 @@",
                    "lines": [{ "type": "add", "content": "fn beta() {}" }]
                }]
            }))
            .unwrap(),
        ];
        state.explorer.diff_version = 1;
        // Wide enough for the place among the files.
        state.right_explorer_width = 520.0;

        with_explorer_state(view_id(), |view| {
            view.changes_layout = ChangesLayout::Tree;
            view.selected_diff_file = Some("src/alpha.rs".to_owned());
            view.reviewed_files.clear();
            view.changes_filter.clear();
            view.changes_filter_open = false;
            view.changes_status_filter = DiffStatusFilter::All;
        });

        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 480.0));
        let mut run = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                show_right_explorer(ui, &mut state);
                show_diff_popup(ui.ctx(), &mut state);
            });
            out.textures_delta.clear();
            out.shapes
        };

        // The first frame only measures the popup.
        run(Vec::new());
        let shapes = run(Vec::new());
        assert!(shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains("fn alpha()"))));
        assert!(shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "1/2")));

        // Press 'v' to mark alpha.rs reviewed.
        let _ = run(vec![egui::Event::Key {
            key: Key::V,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        let alpha_reviewed = with_explorer_state(view_id(), |view| {
            view.reviewed_files.contains("src/alpha.rs")
        });
        assert!(alpha_reviewed, "pressing V should mark the current file reviewed");

        // Press ']' to advance to beta.rs.
        let _ = run(vec![egui::Event::Key {
            key: Key::CloseBracket,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        let shapes = run(Vec::new());
        assert!(shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains("fn beta()"))));
        assert!(shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "2/2")));

        // Press '[' to step back to alpha.rs.
        let _ = run(vec![egui::Event::Key {
            key: Key::OpenBracket,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        let shapes = run(Vec::new());
        assert!(shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains("fn alpha()"))));

        // Press Escape to return to the tree and verify reviewed progress displays "1/2 reviewed".
        let _ = run(vec![egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        let shapes = run(Vec::new());
        assert!(
            shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "1/2 reviewed")),
            "tree view should show reviewed progress strip"
        );
    }

    #[test]
    fn diff_modal_for_69_add_1_del_file_shows_hunks_across_lazy_load_and_summary_updates() {
        use crate::client::{DaemonClientHandle, DaemonEvent, UiCommand};
        use crate::protocol::{CheckoutStatus, DiffCompare, DiffHunk, DiffLine, ParsedDiffFile, WorkspaceDescriptor};

        let ctx = egui::Context::default();
        let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
        let (events, event_rx) = crossbeam_channel::unbounded();
        let mut state = AppState::new(
            String::new(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            Some(DaemonClientHandle { cmd_tx, event_rx }),
            crate::config::AppConfig::default(),
        );
        let ws: WorkspaceDescriptor =
            serde_json::from_value(serde_json::json!({ "id": "ws", "workspaceDirectory": "/repo" }))
                .unwrap();
        state.workspaces.insert("ws".into(), ws);
        state.selected_workspace_id = Some("ws".into());
        state.checkout_statuses.insert(
            "/repo".into(),
            CheckoutStatus {
                cwd: "/repo".into(),
                is_git: true,
                current_branch: Some("feature".into()),
                is_dirty: Some(true),
                base_ref: Some("main".into()),
                comparison_base_ref: Some("origin/main".into()),
                ahead: Some(2),
                behind: Some(0),
            },
        );
        state.show_right_explorer = true;
        state.right_explorer_width = 520.0;
        state.explorer.active_tab = ExplorerTab::Changes;
        state.explorer.diff_scope = DiffScope::All;

        state.sync_explorer_for_selected();
        let cmp = DiffCompare::all("origin/main".into());
        let epoch = match sent.try_recv() {
            Ok(UiCommand::FetchDiff { epoch, .. }) => epoch,
            other => panic!("expected All FetchDiff, got {other:?}"),
        };

        let target_path = "src/Develop/Units/d3/d3_scan.c";
        let make_files = |target_status: Option<&str>| -> Vec<ParsedDiffFile> {
            let mut list = Vec::with_capacity(21);
            for idx in 1..=21 {
                if idx == 18 {
                    list.push(ParsedDiffFile {
                        path: target_path.into(),
                        status: target_status.map(str::to_owned),
                        additions: 69,
                        deletions: 1,
                        ..Default::default()
                    });
                } else {
                    list.push(ParsedDiffFile {
                        path: format!("src/Develop/Units/d3/file_{idx:02}.c"),
                        status: Some(ParsedDiffFile::LOADING.into()),
                        additions: 1,
                        deletions: 0,
                        ..Default::default()
                    });
                }
            }
            list
        };
        let mut lines = vec![
            DiffLine {
                kind: std::borrow::Cow::Borrowed("remove"),
                content: "    return old_scan();".into(),
                old_line_number: None,
                new_line_number: None,
            },
        ];
        for i in 0..69 {
            lines.push(DiffLine {
                kind: std::borrow::Cow::Borrowed("add"),
                content: format!("    d3_scan_line({i});"),
                old_line_number: None,
                new_line_number: None,
            });
        }
        let target_hunk = DiffHunk {
            header: Some("@@ -10,1 +10,69 @@ int d3_scan(void)".into()),
            old_start: Some(10),
            new_start: Some(10),
            lines,
        };

        // 1. BEGIN arrives with 21 loading files (target is 18/21 with +69 -1).
        events
            .send(DaemonEvent::DiffListed {
                cwd: "/repo".into(),
                compare: cmp.clone(),
                epoch,
                files: make_files(Some(ParsedDiffFile::LOADING)),
                incremental: false,
            })
            .unwrap();
        state.drain_daemon_events(&ctx);

        with_explorer_state(view_id(), |view| {
            view.changes_layout = ChangesLayout::Tree;
            view.selected_diff_file = Some(target_path.to_owned());
            view.reviewed_files.clear();
            view.changes_filter.clear();
            view.changes_filter_open = false;
            view.changes_status_filter = DiffStatusFilter::All;
        });

        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 640.0));
        let run = |state: &mut AppState| -> Vec<String> {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                show_right_explorer(ui, state);
                show_diff_popup(ui.ctx(), state);
            });
            out.textures_delta.clear();
            out.shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                    _ => None,
                })
                .collect()
        };

        let _ = run(&mut state);
        let texts = run(&mut state);
        assert!(texts.iter().any(|t| t == "18/21"), "expected 18/21 counter: {texts:?}");
        assert!(
            texts.iter().any(|t| t.contains("Loading changes")),
            "loading file should show Loading changes, not No line changes: {texts:?}"
        );
        assert!(!texts.iter().any(|t| t == "No line changes"));

        // 2. Bodies arrive for d3_scan.c and revision completes -> modal shows actual hunks.
        events
            .send(DaemonEvent::DiffBodies {
                cwd: "/repo".into(),
                compare: cmp.clone(),
                epoch,
                updates: vec![(target_path.into(), vec![target_hunk.clone()])],
            })
            .unwrap();
        events
            .send(DaemonEvent::DiffFinished {
                cwd: "/repo".into(),
                compare: cmp.clone(),
                epoch,
                omitted: Vec::new(),
                error: None,
            })
            .unwrap();
        state.drain_daemon_events(&ctx);

        let texts = run(&mut state);
        assert!(
            texts.iter().any(|t| t.contains("d3_scan_line(0)")),
            "modal should show actual diff lines: {texts:?}"
        );
        assert!(!texts.iter().any(|t| t == "No line changes"));

        // 3. Summary incremental update arrives while modal is open (d3_scan.c unchanged, body=false).
        events
            .send(DaemonEvent::DiffListed {
                cwd: "/repo".into(),
                compare: cmp.clone(),
                epoch,
                files: make_files(None),
                incremental: true,
            })
            .unwrap();
        events
            .send(DaemonEvent::DiffFinished {
                cwd: "/repo".into(),
                compare: cmp.clone(),
                epoch,
                omitted: Vec::new(),
                error: None,
            })
            .unwrap();
        state.drain_daemon_events(&ctx);

        let texts = run(&mut state);
        assert!(
            texts.iter().any(|t| t.contains("d3_scan_line(0)")),
            "modal must keep showing hunks after incremental summary update: {texts:?}"
        );
        assert!(!texts.iter().any(|t| t == "No line changes"));

        // 4. Desynced incremental summary (missing committed cache) shows Loading changes and resyncs,
        // never "No line changes".
        state.explorer.committed_diff_files.clear();
        state.explorer.diff_files[17].hunks.clear();
        state.explorer.diff_files[17].status = Some(ParsedDiffFile::LOADING.into());
        events
            .send(DaemonEvent::DiffListed {
                cwd: "/repo".into(),
                compare: cmp.clone(),
                epoch,
                files: make_files(None),
                incremental: true,
            })
            .unwrap();
        state.drain_daemon_events(&ctx);

        let texts = run(&mut state);
        assert!(
            texts.iter().any(|t| t.contains("Loading changes")),
            "desynced incremental file should fall back to Loading changes: {texts:?}"
        );
        assert!(!texts.iter().any(|t| t == "No line changes"));
        let resync_epoch = match sent.try_recv() {
            Ok(UiCommand::FetchDiff { force: true, epoch: next, .. }) => next,
            other => panic!("expected forced resync FetchDiff, got {other:?}"),
        };
        events
            .send(DaemonEvent::DiffListed {
                cwd: "/repo".into(),
                compare: cmp.clone(),
                epoch: resync_epoch,
                files: make_files(Some(ParsedDiffFile::LOADING)),
                incremental: false,
            })
            .unwrap();
        events
            .send(DaemonEvent::DiffBodies {
                cwd: "/repo".into(),
                compare: cmp.clone(),
                epoch: resync_epoch,
                updates: vec![(target_path.into(), vec![target_hunk])],
            })
            .unwrap();
        events
            .send(DaemonEvent::DiffFinished {
                cwd: "/repo".into(),
                compare: cmp,
                epoch: resync_epoch,
                omitted: Vec::new(),
                error: None,
            })
            .unwrap();
        state.drain_daemon_events(&ctx);

        let texts = run(&mut state);
        assert!(
            texts.iter().any(|t| t.contains("d3_scan_line(0)")),
            "modal should show hunks once forced resync completes: {texts:?}"
        );
        assert!(!texts.iter().any(|t| t == "No line changes"));
    }

    fn test_process(
        pid: u32,
        parent: u32,
        name: &str,
        args: &str,
        owner: Owner,
        cpu: f32,
        ports: Vec<u16>,
    ) -> ProcessInfo {
        ProcessInfo {
            live_cwd: Some("/repo".into()),
            pid,
            parent,
            started: 1,
            started_at: 1_000,
            name: name.into(),
            args: args.into(),
            owner,
            cpu,
            memory: 64 * 1024 * 1024,
            disk: crate::processes::DiskUse::default(),
            net: crate::processes::NetUse::default(),
            gpu: 0.0,
            vram: 0,
            listening_ports: ports,
            active_connections: Vec::new(),
            open_scratch_paths: Vec::new(),
            threads: 2,
            open_fds: 12,
        }
    }

    fn test_agent_entry(id: &str, workspace_id: Option<&str>, cwd: &str, title: &str) -> crate::state::AgentEntry {
        let snap: crate::protocol::AgentSnapshot = serde_json::from_value(serde_json::json!({
            "id": id,
            "workspaceId": workspace_id,
            "provider": "claude",
            "cwd": cwd,
            "title": title,
            "status": "running",
        }))
        .unwrap();
        crate::state::AgentEntry::from_snapshot(snap, None)
    }

    #[test]
    fn workspace_spawned_processes_excludes_agent_itself_and_keeps_children_and_detached() {
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        let ws1 = serde_json::json!({ "id": "ws-1", "workspaceDirectory": "/repo" });
        let ws2 = serde_json::json!({ "id": "ws-2", "workspaceDirectory": "/repo" });
        state.workspaces.insert("ws-1".into(), serde_json::from_value(ws1).unwrap());
        state.workspaces.insert("ws-2".into(), serde_json::from_value(ws2).unwrap());
        state.agents.insert("a1".into(), test_agent_entry("a1", Some("ws-1"), "/repo", "Main agent"));
        state.agents.insert("a2".into(), test_agent_entry("a2", Some("ws-2"), "/repo", "Other ws agent"));
        state.selected_workspace_id = Some("ws-1".into());
        state.selected_agent_id = Some("a1".into());

        let agent1 = Owner::Agent { id: "a1".into(), cwd: Some("/repo".into()), workspace: Some("ws-1".into()) };
        let agent2 = Owner::Agent { id: "a2".into(), cwd: Some("/repo".into()), workspace: Some("ws-2".into()) };
        let archived1 = Owner::Agent { id: "old".into(), cwd: Some("/repo".into()), workspace: Some("ws-1".into()) };
        state.processes.snapshot.cores = 8;
        state.processes.snapshot.processes = vec![
            // Paseo daemon itself.
            test_process(10, 1, "paseo-bun", "daemon-worker.js", Owner::Paseo, 1.0, vec![]),
            // Agent 1 itself (direct child of daemon) -> excluded.
            test_process(20, 10, "claude", "--output-format stream-json", agent1.clone(), 5.0, vec![]),
            // Child and grandchild spawned by Agent 1 -> included.
            test_process(21, 20, "cargo", "build --locked", agent1.clone(), 42.0, vec![]),
            test_process(22, 21, "rustc", "--crate-name hexu-ui", agent1.clone(), 80.0, vec![]),
            // Detached server spawned by Agent 1 (reparented to init) -> included.
            test_process(30, 1, "vite", "--port 5173", agent1, 2.0, vec![5173]),
            // Detached process from an archived agent in the same workspace -> included.
            test_process(31, 1, "node", "server.mjs", archived1, 1.0, vec![3000]),
            // Agent 2 in a different workspace sharing /repo -> excluded.
            test_process(40, 10, "claude", "", agent2.clone(), 2.0, vec![]),
            test_process(41, 40, "bun", "test", agent2, 15.0, vec![]),
            // Workspace terminal and script -> excluded.
            test_process(50, 10, "zsh", "", Owner::Terminal { workspace: Some("ws-1".into()) }, 0.0, vec![]),
            test_process(51, 10, "npm", "run dev", Owner::Script { workspace: Some("ws-1".into()), name: "dev".into() }, 3.0, vec![]),
        ];

        let spawned = state.workspace_spawned_processes();
        let pids: Vec<u32> = spawned.iter().map(|p| p.pid).collect();
        assert_eq!(pids, vec![21, 22, 30, 31]);

        let built = processes::build_workspace_process_list(
            &state,
            &spawned,
            "",
            ProcessQuickFilter::All,
            ProcessSort::Cpu,
            ProcessGroupMode::Tree,
            ProcessFoldMode::Smart,
            &std::collections::BTreeSet::new(),
        );
        let order: Vec<(u32, u8)> = built
            .rows
            .iter()
            .filter_map(|r| match &r.kind {
                processes::WorkspaceProcessRowKind::Process { info, .. } => Some((info.pid, r.depth)),
                _ => None,
            })
            .collect();
        // cargo subtree (42+80=122% CPU) comes first with rustc nested at depth 1.
        assert_eq!(order, vec![(21, 0), (22, 1), (30, 0), (31, 0)]);
    }

    #[test]
    fn explorer_processes_tab_renders_spawned_tree_filters_and_empty_states() {
        let ctx = egui::Context::default();
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
            .unwrap_or_default()
            .trim()
            .to_owned();
        state.connection = ConnectionState::Connected(
            serde_json::from_value(serde_json::json!({ "hostname": host })).unwrap(),
        );
        state.show_right_explorer = true;
        state.right_explorer_width = 360.0;
        state.explorer.active_tab = ExplorerTab::Processes;

        let render = |state: &mut AppState| -> Vec<String> {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 480.0));
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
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

        // 1. No workspace open.
        let texts = render(&mut state);
        assert!(texts.iter().any(|t| t == "No workspace open"), "{texts:?}");

        // 2. Workspace open, waiting for first sample.
        let ws = serde_json::json!({ "id": "ws-1", "workspaceDirectory": "/repo" });
        state.workspaces.insert("ws-1".into(), serde_json::from_value(ws).unwrap());
        state.agents.insert("a1".into(), test_agent_entry("a1", Some("ws-1"), "/repo", "Builder"));
        state.selected_workspace_id = Some("ws-1".into());
        state.selected_agent_id = Some("a1".into());
        let texts = render(&mut state);
        assert!(texts.iter().any(|t| t == "Loading processes"), "{texts:?}");

        // 3. Only the agent itself is running -> empty state.
        let owner = Owner::Agent { id: "a1".into(), cwd: Some("/repo".into()), workspace: Some("ws-1".into()) };
        state.processes.snapshot.cores = 8;
        state.processes.snapshot.processes = vec![
            test_process(10, 1, "paseo-bun", "daemon-worker.js", Owner::Paseo, 0.5, vec![]),
            test_process(20, 10, "claude", "--stream", owner.clone(), 4.0, vec![]),
        ];
        with_explorer_state(view_id(), |view| view.process_filter.clear());
        let texts = render(&mut state);
        assert!(texts.iter().any(|t| t == "No spawned processes"), "{texts:?}");
        assert!(!texts.iter().any(|t| t.contains("claude")), "agent itself must not be listed: {texts:?}");

        // 4. Spawned child + detached server -> rendered with badge count and port, agent excluded.
        state.processes.snapshot.processes.push(test_process(
            21,
            20,
            "cargo",
            "test --locked",
            owner.clone(),
            50.0,
            vec![],
        ));
        state.processes.snapshot.processes.push(test_process(
            30,
            1,
            "vite",
            "--port 5173",
            owner,
            3.0,
            vec![5173],
        ));
        let texts = render(&mut state);
        assert!(texts.iter().any(|t| t == "Processes"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "2"), "tab count badge should show 2: {texts:?}");
        assert!(texts.iter().any(|t| t == "cargo"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "vite"), "{texts:?}");
        assert!(texts.iter().any(|t| t == ":5173"), "{texts:?}");
        assert!(!texts.iter().any(|t| t == "claude"), "{texts:?}");

        // Rows that are folded are not left out. The details of a row open under it.
        assert!(texts.iter().any(|t| t.starts_with("2 processes ")), "{texts:?}");
        with_explorer_state(view_id(), |view| view.process_inspected = Some("30:1".into()));
        let texts = render(&mut state);
        for text in ["vite --port 5173", "localhost:5173", "Started by", "Builder", "Open files", "12"] {
            assert!(texts.iter().any(|t| t == text), "{text}: {texts:?}");
        }

        // 5. Filtering by port shows only vite.
        with_explorer_state(view_id(), |view| view.process_filter = ":5173".into());
        let texts = render(&mut state);
        assert!(texts.iter().any(|t| t.starts_with("1 of 2 processes ")), "{texts:?}");
        assert!(texts.iter().any(|t| t == "vite"), "{texts:?}");
        assert!(!texts.iter().any(|t| t == "cargo"), "{texts:?}");
        with_explorer_state(view_id(), |view| view.process_filter.clear());
    }

    fn menu_pass(ctx: &egui::Context, events: Vec<egui::Event>, show: &mut dyn FnMut(&mut Ui)) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 500.0))),
            time: Some(ctx.input(|i| i.time) + 0.05),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| show(ui));
        out.textures_delta.clear();
        out
    }

    fn text_at(out: &egui::FullOutput, label: &str) -> Option<Pos2> {
        out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == label => Some(text.visual_bounding_rect().center()),
            _ => None,
        })
    }

    /// Clicks at `at`. Returns what was copied and the next frame.
    fn menu_click(
        ctx: &egui::Context,
        at: Pos2,
        button: egui::PointerButton,
        show: &mut dyn FnMut(&mut Ui),
    ) -> (Vec<String>, egui::FullOutput) {
        let press = |pressed| egui::Event::PointerButton { pos: at, button, pressed, modifiers: egui::Modifiers::NONE };
        let mut copied = Vec::new();
        for event in [egui::Event::PointerMoved(at), press(true), press(false)] {
            let out = menu_pass(ctx, vec![event], show);
            copied.extend(out.platform_output.commands.into_iter().filter_map(|command| match command {
                egui::OutputCommand::CopyText(text) => Some(text),
                _ => None,
            }));
        }
        menu_pass(ctx, Vec::new(), show);
        (copied, menu_pass(ctx, Vec::new(), show))
    }

    #[test]
    fn a_changed_row_offers_what_its_state_allows() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let file = |name: &str, status| DiffTreeRow::File {
            file_idx: 0, path: format!("src/{name}"), name: name.into(), status, additions: 1, deletions: 0, depth: 1,
        };
        let rows = [
            DiffTreeRow::Folder {
                dir_path: "src".into(), display_name: "src".into(), depth: 0, additions: 1, deletions: 0, collapsed: false,
            },
            file("kept.rs", FileStatusBadge::Modified),
            file("gone.rs", FileStatusBadge::Deleted),
        ];
        let reviewed = std::collections::BTreeSet::new();
        let cases: [(&str, &[&str], &[&str]); 3] = [
            ("src", &["Copy full path", "Open in file manager", "Duplicate"], &["Download"]),
            ("kept.rs", &["Open externally", "Show in file manager", "Add to message", "Download"], &[]),
            ("gone.rs", &["Copy full path"], &["Open externally", "Download", "Duplicate", "Add to message"]),
        ];
        for (row, offered, missing) in cases {
            let mut picked = None;
            let mut show = |ui: &mut Ui| {
                let action = show_changes_tree_rows(ui, &p, &rows, &reviewed, FileOffers::all(), |_, _, _| {});
                if let Some(ChangeTreeAction::File(action)) = action {
                    picked = Some(action);
                }
            };
            let out = menu_pass(&ctx, Vec::new(), &mut show);
            let at = text_at(&out, row).expect("the row");
            let (_, out) = menu_click(&ctx, at, egui::PointerButton::Secondary, &mut show);
            for label in offered {
                assert!(text_at(&out, label).is_some(), "{row} has no {label:?}");
            }
            for label in missing {
                assert!(text_at(&out, label).is_none(), "{row} has {label:?}");
            }
            menu_click(&ctx, text_at(&out, "Discard changes").expect("the last row"), egui::PointerButton::Primary, &mut show);
            let path = if row == "src" { "src".to_owned() } else { format!("src/{row}") };
            assert_eq!(picked, Some(FileAction::Discard(path)));
        }
    }

    #[test]
    fn a_diff_line_is_copied_from_its_menu() {
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let file: crate::protocol::ParsedDiffFile = serde_json::from_value(serde_json::json!({
            "path": "notes.txt",
            "hunks": [{ "oldStart": 1, "oldCount": 1, "newStart": 1, "newCount": 2, "lines": [
                { "type": "context", "content": "first line" },
                { "type": "add", "content": "  second line" },
            ] }],
        })).unwrap();
        let files = [file];
        for read_only in [false, true] {
            let ctx = egui::Context::default();
            let mut cache = DiffCache::default();
            cache.ensure_fresh_single(&files[0], DiffViewMode::Unified);
            let mut review = ReviewLine { read_only, ..Default::default() };
            let mut pending = None;
            let reviewed = std::collections::BTreeSet::new();
            let mut show = |ui: &mut Ui| {
                show_diff_rows(
                    ui, &p, &mut cache, &files, &reviewed, &mut pending, &mut review, DiffViewMode::Unified, 12.0,
                    "test_diff_menu",
                );
            };
            menu_pass(&ctx, Vec::new(), &mut show);
            let out = menu_pass(&ctx, Vec::new(), &mut show);
            let at = text_at(&out, "  second line").expect("the line");
            let (_, out) = menu_click(&ctx, at, egui::PointerButton::Secondary, &mut show);
            let copy = text_at(&out, "Copy line").expect("the menu stays open");
            assert_eq!(text_at(&out, "Add to review draft").is_none(), read_only);
            let (copied, out) = menu_click(&ctx, copy, egui::PointerButton::Primary, &mut show);
            assert_eq!(copied, ["  second line"]);
            assert!(text_at(&out, "Copy line").is_none(), "the menu closes");
            if !read_only {
                let (_, out) = menu_click(&ctx, at, egui::PointerButton::Secondary, &mut show);
                let add = text_at(&out, "Add to review draft").unwrap();
                menu_click(&ctx, add, egui::PointerButton::Primary, &mut show);
                assert!(review.reference.unwrap().starts_with("Review notes.txt:2 (new)"));
            } else {
                assert!(review.reference.is_none());
            }
        }
    }

    #[test]
    fn diff_rows_render_syntax_colors_in_unified_and_split_modes() {
        let ctx = egui::Context::default();
        while !is_ready("html", "<html><style>:root{}</style></html>", &ctx) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let file: crate::protocol::ParsedDiffFile = serde_json::from_value(serde_json::json!({
            "path": "docs/index.html",
            "additions": 2,
            "deletions": 1,
            "hunks": [{
                "oldStart": 1,
                "newStart": 1,
                "header": "@@ -1,5 +1,6 @@",
                "lines": [
                    { "type": "context", "content": "<html lang=\"en\">" },
                    { "type": "context", "content": "<style>" },
                    { "type": "context", "content": ":root {" },
                    { "type": "remove", "content": "  --bg: #0d1117;" },
                    { "type": "add", "content": "  --bg: #0a0d12;" },
                    { "type": "add", "content": "  --ink: #eef2f6;" }
                ]
            }]
        }))
        .unwrap();
        let files = [file];
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 400.0));
        let reviewed = std::collections::BTreeSet::new();

        for mode in [DiffViewMode::Unified, DiffViewMode::Split] {
            let mut cache = DiffCache::default();
            cache.ensure_fresh_single(&files[0], mode);
            let mut pending = None;
            let mut review = ReviewLine::default();
            let mut shapes = Vec::new();
            for _ in 0..20 {
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    show_diff_rows(
                        ui,
                        &p,
                        &mut cache,
                        &files,
                        &reviewed,
                        &mut pending,
                        &mut review,
                        mode,
                        12.0,
                        if mode == DiffViewMode::Unified {
                            "test_diff_unified"
                        } else {
                            "test_diff_split"
                        },
                    );
                });
                out.textures_delta.clear();
                shapes = out.shapes;
                if !ctx.has_requested_repaint() {
                    break;
                }
            }

            for needle in ["<html lang=\"en\">", "--bg: #0d1117;", "--bg: #0a0d12;"] {
                let galley = shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text().contains(needle) => Some(&t.galley),
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("{mode:?}: missing galley for {needle:?}"));
                let distinct: std::collections::HashSet<_> =
                    galley.job.sections.iter().map(|s| s.format.color).collect();
                assert!(
                    distinct.len() >= 2,
                    "{mode:?}: expected syntax-highlighted tokens for {needle:?}, got {distinct:?}"
                );
            }
        }
    }

    #[test]
    fn explorer_tab_strip_never_overflows_panel_bounds() {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 560.0));
        for width in [310.0_f32, 340.0, 360.0, 440.0] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut state = crate::ui::tests::test_ctx_and_state().1;
            state.selected_workspace_id = Some("w".into());
            state.show_right_explorer = true;
            state.right_explorer_width = width;
            state.explorer.active_tab = ExplorerTab::Files;
            state.connection = ConnectionState::Connected(
                serde_json::from_value(serde_json::json!({
                    "features": { "workspaceBoard": true }
                }))
                .unwrap(),
            );
            state.sync_board(true);
            let watch = state.board.watch();
            state.board.receive(
                watch,
                Ok(serde_json::from_value(serde_json::json!({
                    "posts": [{ "id": 1, "author": "Tests", "text": "Initial" }],
                    "members": []
                }))
                .unwrap()),
            );
            state.board.mark_read();
            let watch = state.board.watch();
            state.board.receive(
                watch,
                Ok(serde_json::from_value(serde_json::json!({
                    "posts": [
                        { "id": 1, "author": "Tests", "text": "Initial" },
                        { "id": 2, "author": "Tests", "text": "Unread" }
                    ],
                    "members": []
                }))
                .unwrap()),
            );

            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| show_right_explorer(ui, &mut state));
            out.textures_delta.clear();
            let tree = out
                .platform_output
                .accesskit_update
                .take()
                .expect("accessibility tree");
            let mut saw_board = false;
            let mut saw_refresh = false;
            for (_, node) in &tree.nodes {
                let Some(label) = node.label() else { continue };
                let Some(bounds) = node.bounds() else { continue };
                if matches!(
                    label,
                    "Files" | "Changes" | "Tasks" | "Disk" | "Processes" | "Board, 1 new message" | "Refresh"
                ) {
                    assert!(
                        bounds.x1 <= f64::from(screen.right()) + 0.5,
                        "width={width}: {label:?} overflowed right edge: {bounds:?}"
                    );
                    assert!(
                        bounds.x0 >= f64::from(screen.right() - width) - 1.0,
                        "width={width}: {label:?} overflowed left edge: {bounds:?}"
                    );
                    saw_board |= label == "Board, 1 new message";
                    saw_refresh |= label == "Refresh";
                }
            }
            assert!(saw_board, "width={width}: missing accessible Board unread tab");
            assert!(saw_refresh, "width={width}: missing Refresh button");
        }
    }

    #[test]
    fn explorer_tab_strip_wide_medium_and_narrow_tiers() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        ctx.set_fonts(crate::theme::fonts_of(false));
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);

        // Make all 10 tabs visible with count badges and a Board unread badge.
        let plugin = |id: &str| crate::plugins::PluginListItem {
            id: id.into(),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        };
        let worker = crate::protocol::ProviderSubagentDescriptor {
            parent_agent_id: "agent-0".into(),
            ..Default::default()
        };
        state.active_view = ActiveView::Conversation;
        state.manager.agent_id = Some("agent-0".into());
        state.manager.memory_count = 3;
        state.selected_agent_id = Some("agent-0".into());
        state.selected_workspace_id = Some("w".into());
        state.provider_subagents.insert("agent-0".into(), vec![worker; 4]);
        state.plugins = ["sortie", crate::cua::PLUGIN].map(plugin).into();
        state.connection = ConnectionState::Connected(
            serde_json::from_value(serde_json::json!({
                "features": { "workspaceBoard": true }
            }))
            .unwrap(),
        );
        state.sync_board(true);
        let watch = state.board.watch();
        state.board.receive(
            watch,
            Ok(serde_json::from_value(serde_json::json!({
                "posts": [{ "id": 1, "author": "Tests", "text": "Initial" }],
                "members": []
            }))
            .unwrap()),
        );
        state.board.mark_read();
        let watch = state.board.watch();
        state.board.receive(
            watch,
            Ok(serde_json::from_value(serde_json::json!({
                "posts": [
                    { "id": 1, "author": "Tests", "text": "Initial" },
                    { "id": 2, "author": "Tests", "text": "Unread 1" },
                    { "id": 3, "author": "Tests", "text": "Unread 2" }
                ],
                "members": []
            }))
            .unwrap()),
        );
        state.explorer.active_tab = ExplorerTab::Files;

        let tabs = [
            ("Memory", 3usize, 0usize),
            ("Files", 0, 0),
            ("Changes", 0, 0),
            ("Tasks", 0, 0),
            ("Disk", 0, 0),
            ("Processes", 0, 0),
            ("Agents", 4, 0),
            ("Board", 0, 2),
            ("Sortie", 0, 0),
            ("Computer Use", 0, 0),
        ];

        let mut tier_widths = [0.0_f32; TabStyle::ALL.len()];
        let measure_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 200.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(measure_input, |ui| {
            for (idx, style) in TabStyle::ALL.into_iter().enumerate() {
                let sum: f32 = tabs
                    .iter()
                    .map(|(label, count, unread)| {
                        TabText::new(ui, &p, style, label, *count, *unread).width(style) + style.gap
                    })
                    .sum();
                // show_bar subtracts 2 * MARGIN, show_tabs subtracts CONTROL_HEIGHT for Refresh.
                tier_widths[idx] = sum + 2.0 * MARGIN + CONTROL_HEIGHT;
            }
        });
        out.textures_delta.clear();

        // Style widths strictly descend from icon+label wide to label-only small.
        assert!(
            tier_widths.windows(2).all(|pair| pair[0] > pair[1]),
            "expected strictly decreasing tier widths: {tier_widths:?}"
        );
        let [icons_wide_w, icons_compact_w, wide_w, _compact_w, _no_counts_w, _small_w] = tier_widths;

        let icon_rects = |shapes: &[egui::epaint::ClippedShape]| -> Vec<Rect> {
            shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Mesh(mesh) => Some(mesh.calc_bounds()),
                    _ => None,
                })
                .collect()
        };
        let text_items = |shapes: &[egui::epaint::ClippedShape]| -> Vec<(String, Rect)> {
            shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some((
                        t.galley.text().to_owned(),
                        Rect::from_min_size(t.pos, t.galley.size()),
                    )),
                    _ => None,
                })
                .collect()
        };
        let expected_spoken = |label: &str, unread: usize| -> String {
            if unread > 0 {
                format!("{label}, {unread} new messages")
            } else {
                label.to_owned()
            }
        };

        let check_tier = |state: &mut AppState, width: f32, active_label: &str, expect_icons: bool, expect_labels: bool, expect_counts: bool| {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 200.0));
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| _ = show_tabs(ui, state, &p));
            out.textures_delta.clear();
            let tree = out
                .platform_output
                .accesskit_update
                .take()
                .expect("accessibility tree");
            let icons = icon_rects(&out.shapes);
            let texts = text_items(&out.shapes);

            let refresh_bounds = tree
                .nodes
                .iter()
                .find(|(_, node)| node.label() == Some("Refresh"))
                .and_then(|(_, node)| node.bounds())
                .expect("Refresh button bounds");

            let mut tab_spans: Vec<(String, Rect)> = Vec::new();
            for (label, count, unread) in tabs {
                let spoken = expected_spoken(label, unread);
                let (_, node) = tree
                    .nodes
                    .iter()
                    .find(|(_, node)| {
                        node.role() == egui::accesskit::Role::RadioButton
                            && node.label() == Some(spoken.as_str())
                    })
                    .unwrap_or_else(|| panic!("width={width}: missing tab node {spoken:?}"));
                let selected = node.is_selected() == Some(true)
                    || node.toggled() == Some(egui::accesskit::Toggled::True);
                assert_eq!(
                    selected,
                    label == active_label,
                    "width={width}: wrong selected state for {spoken:?}"
                );
                let bounds = node.bounds().expect("tab bounds");
                let rect = Rect::from_min_max(
                    Pos2::new(bounds.x0 as f32, bounds.y0 as f32),
                    Pos2::new(bounds.x1 as f32, bounds.y1 as f32),
                );
                assert!(
                    (rect.width() - rect.width().round()).abs() < 0.01,
                    "width={width}: tab {label:?} width is not whole-pixel: {}",
                    rect.width()
                );
                assert!(
                    bounds.x0 >= f64::from(screen.left()) - 0.5,
                    "width={width}: tab {label:?} overflowed left edge: {bounds:?}"
                );
                assert!(
                    bounds.x1 <= refresh_bounds.x0 + 0.5,
                    "width={width}: tab {label:?} overlapped Refresh: {bounds:?} vs {refresh_bounds:?}"
                );
                tab_spans.push((label.to_owned(), rect));

                let tab_icons: Vec<Rect> = icons
                    .iter()
                    .copied()
                    .filter(|r| rect.expand(1.0).contains(r.center()))
                    .collect();
                let label_rect = texts
                    .iter()
                    .find(|(text, r)| text == label && rect.expand(1.0).contains(r.center()))
                    .map(|(_, r)| *r);

                if expect_icons {
                    assert_eq!(
                        tab_icons.len(),
                        1,
                        "width={width}: expected 1 icon for {label:?}, got {tab_icons:?}"
                    );
                } else {
                    assert!(
                        tab_icons.is_empty(),
                        "width={width}: expected no icon for {label:?}, got {tab_icons:?}"
                    );
                }

                if expect_labels {
                    let lrect = label_rect.unwrap_or_else(|| {
                        panic!("width={width}: expected label {label:?} inside {rect:?}")
                    });
                    if expect_icons {
                        let irect = tab_icons[0];
                        assert!(
                            irect.right() <= lrect.left() + 0.5,
                            "width={width}: icon {irect:?} overlapped label {lrect:?} on {label:?}"
                        );
                    }
                    if expect_counts && count > 0 {
                        let count_str = count.to_string();
                        let crect = texts
                            .iter()
                            .find(|(text, r)| text == &count_str && rect.expand(1.0).contains(r.center()))
                            .map(|(_, r)| *r)
                            .unwrap_or_else(|| {
                                panic!("width={width}: expected count {count_str:?} on {label:?}")
                            });
                        assert!(
                            lrect.right() <= crect.left() + 0.5,
                            "width={width}: label {lrect:?} overlapped count {crect:?} on {label:?}"
                        );
                    }
                    if unread > 0 {
                        let unread_str = unread.to_string();
                        let urect = texts
                            .iter()
                            .find(|(text, r)| text == &unread_str && rect.expand(1.0).contains(r.center()))
                            .map(|(_, r)| *r)
                            .unwrap_or_else(|| {
                                panic!("width={width}: expected unread badge {unread_str:?} on {label:?}")
                            });
                        assert!(
                            lrect.right() <= urect.left() + 0.5,
                            "width={width}: label {lrect:?} overlapped unread badge {urect:?} on {label:?}"
                        );
                    }
                } else {
                    assert!(
                        label_rect.is_none(),
                        "width={width}: expected icon-only without label {label:?}"
                    );
                    if unread > 0 {
                        let unread_str = unread.to_string();
                        let has_corner_badge = texts.iter().any(|(text, r)| {
                            text == &unread_str && rect.expand(6.0).contains(r.center())
                        });
                        assert!(
                            has_corner_badge,
                            "width={width}: expected corner unread badge {unread_str:?} on {label:?}"
                        );
                    }
                }
            }

            tab_spans.sort_by(|a, b| a.1.left().total_cmp(&b.1.left()));
            for pair in tab_spans.windows(2) {
                assert!(
                    pair[0].1.right() <= pair[1].1.left() + 0.01,
                    "width={width}: tabs {:?} and {:?} overlapped: {:?} vs {:?}",
                    pair[0].0,
                    pair[1].0,
                    pair[0].1,
                    pair[1].1
                );
            }
        };

        for (tab, active_label) in [
            (ExplorerTab::Files, "Files"),
            (ExplorerTab::Changes, "Changes"),
        ] {
            state.explorer.active_tab = tab;
            // Wide tier: icons + labels + counts + unread badge.
            check_tier(&mut state, icons_wide_w + 80.0, active_label, true, true, true);
            // Compact wide tier: 1 px below ICONS_WIDE still shows icons + labels.
            check_tier(&mut state, icons_wide_w - 1.0, active_label, true, true, true);
            // Medium tier: 1 px below ICONS_COMPACT falls back to text-only labels.
            check_tier(&mut state, icons_compact_w - 1.0, active_label, false, true, true);
            // Exact WIDE boundary also stays clean text-only with counts.
            check_tier(&mut state, wide_w, active_label, false, true, true);
            // Narrow tier: icon-only fallback with no overflow and corner unread badge.
            check_tier(&mut state, MIN_WIDTH, active_label, true, false, false);
        }
    }

    #[test]
    fn preview_galley_cache_hits_invalidates_and_stays_bounded() {
        use crate::highlight::{Span, Token};

        let ctx = egui::Context::default();
        let light = Palette::for_theme(crate::theme::ThemeKind::Light);
        let dark = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let line = PreviewLine {
            text: "fn hello() -> u32 { 42 }".to_owned(),
            spans: vec![
                Span { range: 0..2, token: Token::Keyword },
                Span { range: 3..8, token: Token::Function },
                Span { range: 20..22, token: Token::Constant },
            ],
        };
        let font12 = FontId::monospace(12.0);
        let font14 = FontId::monospace(14.0);

        PREVIEW_GALLEY_CACHE.with(|c| {
            let mut cache = c.borrow_mut();
            cache.current.clear();
            cache.previous.clear();
        });
        PREVIEW_GALLEY_HITS.set(0);
        PREVIEW_GALLEY_MISSES.set(0);

        let mut run = |l: &PreviewLine, font: &FontId, p: &Palette, scale: f32| {
            ctx.set_pixels_per_point(scale);
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let _ = preview_galley(ui, l, font, p);
            });
            out.textures_delta.clear();
        };

        // First call misses; repeated steady-state calls hit cache.
        run(&line, &font12, &light, 1.0);
        assert_eq!((PREVIEW_GALLEY_HITS.get(), PREVIEW_GALLEY_MISSES.get()), (0, 1));
        for _ in 0..4 {
            run(&line, &font12, &light, 1.0);
        }
        assert_eq!((PREVIEW_GALLEY_HITS.get(), PREVIEW_GALLEY_MISSES.get()), (4, 1));

        // Changing palette, font size, or pixels_per_point invalidates cleanly.
        run(&line, &font12, &dark, 1.0);
        assert_eq!(PREVIEW_GALLEY_MISSES.get(), 2);
        run(&line, &font14, &dark, 1.0);
        assert_eq!(PREVIEW_GALLEY_MISSES.get(), 3);
        run(&line, &font14, &dark, 1.5);
        assert_eq!(PREVIEW_GALLEY_MISSES.get(), 4);

        // Cache stays bounded at 2 * MAX_PREVIEW_GALLEY_HALF even after many distinct lines.
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            for i in 0..(MAX_PREVIEW_GALLEY_HALF * 2 + 40) {
                let unique = PreviewLine {
                    text: format!("let value_{i} = {i};"),
                    spans: vec![Span { range: 0..3, token: Token::Keyword }],
                };
                let _ = preview_galley(ui, &unique, &font12, &light);
            }
        });
        out.textures_delta.clear();
        let len = PREVIEW_GALLEY_CACHE.with(|c| c.borrow().len());
        assert!(
            len <= MAX_PREVIEW_GALLEY_HALF * 2,
            "preview galley cache exceeded bound: {len}"
        );
    }

    #[test]
    fn changes_filter_strip_wraps_chips_and_counter_within_narrow_panel() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let mut view = crate::diff_cache::ExplorerViewState::default();
        view.changes_filter = "src".to_owned();
        view.changes_filter_open = true;
        view.changes_status_filter = DiffStatusFilter::Unreviewed;
        view.reviewed_files.insert("src/a.rs".to_owned());

        let width = MIN_WIDTH;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 200.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    let _ = show_changes_filter_strip(ui, &p, &mut view, 3, 12);
                });
        });
        out.textures_delta.clear();

        let tree = out
            .platform_output
            .accesskit_update
            .take()
            .expect("accessibility tree");
        for label in ["All", "Modified", "Added", "Deleted", "Unreviewed"] {
            let bounds = tree
                .nodes
                .iter()
                .find(|(_, node)| node.label() == Some(label))
                .and_then(|(_, node)| node.bounds())
                .unwrap_or_else(|| panic!("missing filter chip {label:?}"));
            assert!(
                bounds.x0 >= f64::from(MARGIN) - 1.0 && bounds.x1 <= f64::from(width - MARGIN) + 1.0,
                "chip {label:?} overflowed narrow panel bounds: {bounds:?}"
            );
        }
        let counter_rect = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "3/12" => {
                    Some(Rect::from_min_size(t.pos, t.galley.size()))
                }
                _ => None,
            })
            .expect("expected 3/12 counter");
        assert!(
            counter_rect.left() >= MARGIN - 1.0 && counter_rect.right() <= width - MARGIN + 1.0,
            "counter overflowed narrow panel bounds: {counter_rect:?}"
        );
    }
}
