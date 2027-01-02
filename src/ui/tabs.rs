//! Open agent tabs above or to the left of the content. Tabs can be grouped into collapsible colored
//! chips, split into side-by-side or stacked panes, or selected together for multi-tab messaging.
//! Top tabs shrink to share the strip, and once they are at their narrowest it scrolls, with an arrow
//! at each end and a menu of every tab.

use crate::ask::{Ask, RenameTarget};
use crate::compaction;
use crate::display::{format_compact_count, model_name, plural, provider_name, relative_time};
use crate::flow;
use crate::icons::Icon;
use crate::keybindings::ShortcutAction;
use crate::markdown::{CachedMarkdown, InlineSpan, preview_job};
use crate::motion::{self, Pill};
use crate::protocol::{AgentStatus, AgentUsage, WorkspaceDescriptor};
use crate::session::{kept_scroll, recall, remember};
use crate::state::{AgentEntry, AppState, TimelineRowKind};
use crate::tabs_layout::{PaneContent, SplitAxis, SplitPreset, StripEntry, TabGroup, TabGroupColor};
use crate::theme::{Palette, ui_font, ui_px, ui_row};
use crate::toast::Toast;
use crate::ui::composer::{latest_todos, usage_tone};
use crate::ui::fit::{self, FitPanel};
use crate::ui::paint_fade;
use crate::ui::sidebar::bar_bottom;
use crate::ui::split;
use crate::ui::tab_drag::{self, DragSource, TabBarDrag, VerticalTabDrag};
use crate::ui::widgets::{
    FieldStyle, IconButton, MENU_ROW_HEIGHT, MenuRow, ProjectMark, cached_no_wrap_galley, context_menu,
    has_open_menu, hover_fill, menu_row, menu_caption, menu_separator, muted, paint_focus_ring,
    paint_hover, paint_icon, paint_icon_at, paint_meter_mark, paint_status_indicator,
    paint_truncated_text, pointer_in, row_galley_top, selected_fill, text_field, tooltip,
    truncated_galley,
};
use egui::emath::TSTransform;
use egui::{
    Align2, Color32, CornerRadius, Id, LayerId, Order, Pos2, Rangef, Rect, Sense, Stroke, StrokeKind,
    Ui, Vec2,
};
use fastframe_fonts::Weight;
use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::RangeInclusive;
use std::time::Duration;

pub(super) const HEIGHT: f32 = 28.0;
/// Space around the tabs on the left. Their scroll bar lies in it, clear of the close buttons.
/// What follows in the toast of a new tab group.
pub(super) const RENAME_GROUP: &str = "Right-click the group to rename it";
const LEFT_TABS_MARGIN: f32 = 8.0;
pub(super) const GAP: f32 = 4.0;
pub(super) const WIDEST: f32 = 300.0;
/// Tabs shrink to this before the strip scrolls.
const NARROWEST: f32 = 140.0;
/// Room for the mark before the title and the close button after it.
pub(super) const MARK_W: f32 = 30.0;
pub(super) const CLOSE_W: f32 = 29.0;
pub(super) const PIN_W: f32 = 15.0;
const BACKGROUND_W: f32 = 24.0;
/// Edge fade width for overflowing tabs.
const FADE: f32 = 24.0;
/// The part of a cut tab at an edge that tells what it is: its mark and a letter.
pub(super) const PIECE: f32 = 40.0;
/// How much of the next tab shows beside the selected one.
const PEEK: f32 = 36.0;
/// Scroll-arrow / overflow-menu button width.
pub(super) const CONTROL: f32 = 26.0;
const MENU_WIDTH: f32 = 320.0;
const GROUP_CHIP_MAX_W: f32 = 148.0;
/// From one state in a closed group to the next.
const PIP_STEP: f32 = 7.0;
const CMD_CLICK: &str = if cfg!(target_os = "macos") { "Cmd+Click" } else { "Ctrl+Click" };

/// Action emitted by tab strip or its menus.
enum Action {
    Select(String),
    Rename(RenameTarget, String),
    TogglePin(String),
    Close(String),
    CloseOthers(String),
    CloseRight(String),
    CloseLeft(String),
    Reload(String),
    CopyResumeCommand(String),
    Archive(String),
    CopyDirectory(String),
    CopyId(String),
    ExportTranscript(String),
    SplitWith(String, SplitAxis),
    OpenInSplit(String),
    MoveToPane(String, u64),
    CloseSplitPane(u64),
    ShowOnly(String),
    ToggleBroadcast(String),
    NewGroup(String),
    AddToGroup(String, String),
    RemoveFromGroup(String),
    ToggleGroupCollapsed(String),
    RenameGroup(String, String),
    SetGroupColor(String, TabGroupColor),
    SplitGroupPreset(String, SplitPreset),
    BroadcastGroup(String),
    Ungroup(String),
    CloseGroup(String),
}

fn tab_radius(p: &Palette) -> CornerRadius {
    if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(6)
    }
}

/// Fades out the tabs that run on past the ends of `view`, which shows a row of `widths` from
/// `hidden` on. A piece that is too narrow to tell its tab is hidden.
pub(super) fn fade_ends(ui: &Ui, view: Rect, hidden: f32, widths: impl Iterator<Item = f32>, shell: Color32) {
    let clear = shell.gamma_multiply(0.0);
    let mut x = view.left() - hidden;
    for width in widths {
        if x >= view.right() {
            break;
        }
        let tab = egui::Rangef::new(x, x + width);
        x += width + GAP;
        if tab.min < view.left() - 1.0 && tab.max > view.left() {
            let (covered, faded) = cut_piece(tab.max - view.left());
            let end = view.left() + covered;
            if covered > 0.0 {
                ui.painter().rect_filled(view.with_max_x(end), CornerRadius::ZERO, shell);
            }
            if faded > 0.0 {
                paint_fade(ui, Rect::from_x_y_ranges(end..=end + faded, view.y_range()), shell, clear);
            }
        }
        if tab.max > view.right() + 1.0 && tab.min < view.right() {
            let (covered, faded) = cut_piece(view.right() - tab.min);
            let end = view.right() - covered;
            if covered > 0.0 {
                ui.painter().rect_filled(view.with_min_x(end), CornerRadius::ZERO, shell);
            }
            if faded > 0.0 {
                paint_fade(ui, Rect::from_x_y_ranges(end - faded..=end, view.y_range()), clear, shell);
            }
        }
    }
}

/// How much of the `visible` piece of a cut tab is hidden, and how much next to that fades.
fn cut_piece(visible: f32) -> (f32, f32) {
    let covered = visible * ((PIECE - visible) / 16.0).clamp(0.0, 1.0);
    (covered, FADE.min(visible - covered))
}

/// Narrows the widest tabs until all fit into `room`, but none below `narrowest`. Returns whether
/// they fit.
pub(super) fn fit_widths(widths: &mut [f32], room: f32, narrowest: f32) -> bool {
    let gaps = GAP * widths.len().saturating_sub(1) as f32;
    let room = room - gaps;
    if widths.iter().sum::<f32>() <= room {
        return true;
    }
    // If even the narrowest tab exceeds the first share, the sort cannot change the cap.
    let share = room / widths.len() as f32;
    if share <= narrowest && widths.iter().all(|w| *w > share) {
        for width in &mut *widths {
            *width = width.min(narrowest);
        }
        return widths.iter().sum::<f32>() <= room;
    }
    let mut sorted = widths.to_vec();
    sorted.sort_by(f32::total_cmp);
    // Tabs narrower than their share leave the rest of it to the others.
    let (mut left, mut cap) = (room, narrowest);
    for (i, width) in sorted.iter().enumerate() {
        let share = left / (sorted.len() - i) as f32;
        if *width > share {
            cap = share.floor();
            break;
        }
        left -= width;
    }
    let cap = cap.max(narrowest);
    for width in &mut *widths {
        *width = width.min(cap);
    }
    widths.iter().sum::<f32>() <= room
}

/// Selects tab `by` positions from current (wrapping).
pub fn step_tab(state: &mut AppState, by: isize) {
    let tabs = state.tab_groups.visual_tabs(state.displayed_workspace_tab_ids().iter().copied());
    if tabs.is_empty() {
        return;
    }
    let current = state.selected_agent_id.as_deref();
    let next = match current.and_then(|id| tabs.iter().position(|tab| tab == id)) {
        Some(at) => (at as isize + by).rem_euclid(tabs.len() as isize) as usize,
        None => 0,
    };
    state.select_agent(tabs[next].clone());
}

/// Selects a tab by number, starting at 1. Number 9 selects the last tab.
pub fn jump_to_tab(state: &mut AppState, number: usize) {
    let tabs = state.tab_groups.visual_tabs(state.displayed_workspace_tab_ids().iter().copied());
    let tab = if number == 9 {
        tabs.last()
    } else {
        tabs.get(number - 1)
    };
    if let Some(id) = tab {
        state.select_agent(id.clone());
    }
}

/// Most urgent status among offscreen tabs.
fn urgent(statuses: impl Iterator<Item = AgentStatus>) -> Option<AgentStatus> {
    let calls = |status: &AgentStatus| {
        matches!(
            status,
            AgentStatus::NeedsInput | AgentStatus::Failed | AgentStatus::RateLimited | AgentStatus::Unread
        )
    };
    let mut best = None;
    for status in statuses.filter(calls) {
        if status == AgentStatus::NeedsInput {
            return Some(status);
        }
        best = Some(best.map_or(status, |old: AgentStatus| old.min(status)));
    }
    best
}

/// Group chip label (adds count when collapsed).
fn group_chip_label(group: &TabGroup, visible_count: usize) -> String {
    let name = group.name.trim();
    if group.collapsed {
        if name.is_empty() {
            visible_count.to_string()
        } else {
            format!("{name} · {visible_count}")
        }
    } else {
        name.to_owned()
    }
}

/// The room for the states of the tabs in a closed group.
fn pips_width(count: usize) -> f32 {
    if count == 0 { 0.0 } else { count as f32 * PIP_STEP + 2.0 }
}

fn measure_group_chip(ui: &Ui, p: &Palette, group: &TabGroup, visible_count: usize) -> f32 {
    let label = group_chip_label(group, visible_count);
    let pips_w = pips_width(if group.collapsed { visible_count.min(4) } else { 0 });
    if label.is_empty() {
        return (26.0 + pips_w).ceil().min(ui_row(GROUP_CHIP_MAX_W));
    }
    let font = ui_font(Weight::Medium, 12.0);
    let text = cached_no_wrap_galley(ui.painter(), &label, font, p.foreground);
    // Left pad + dot + gap + text + status pips + right pad
    (22.0 + text.size().x + pips_w + 10.0)
        .ceil()
        .min(ui_row(GROUP_CHIP_MAX_W + 28.0))
}

/// Flat horizontal strip item (group chip or visible tab).
enum StripSlot<'a> {
    GroupChip {
        group_id: &'a String,
        members: &'a [String],
        width: f32,
        collapsed: bool,
    },
    Tab {
        id: &'a String,
        group_id: Option<&'a str>,
        group_color: Option<Color32>,
        tab_idx: usize,
    },
}

/// What a list that mixes projects calls a workspace, with its project unless that is the name.
fn workspace_label(workspace: &WorkspaceDescriptor) -> Cow<'_, str> {
    let title = workspace.title_across_projects();
    let project = workspace.effective_project_name();
    if title == project { title.into() } else { format!("{title} · {project}").into() }
}

/// Where an agent works, unless that is the workspace named above the tabs on the left.
fn place_elsewhere<'a>(state: &'a AppState, entry: &'a AgentEntry) -> Option<Cow<'a, str>> {
    let id = entry.snapshot.workspace_id.as_deref();
    if id.is_some() && id == state.selected_workspace_id.as_deref() {
        return None;
    }
    let workspace = id.and_then(|id| state.workspaces.get(id));
    Some(workspace.map_or(entry.project_label.as_str().into(), workspace_label))
}

/// The selected workspace followed by the open tab count.
fn show_left_header(ui: &mut Ui, state: &AppState, p: &Palette, count: usize) {
    let workspace = state.selected_workspace_id.as_ref().and_then(|id| state.workspaces.get(id));
    let heading = ui_font(Weight::Medium, 12.0);
    let regular = ui_font(Weight::Regular, 12.0);
    let (font, color) = if workspace.is_some() {
        (regular.clone(), p.foreground_muted)
    } else {
        (heading.clone(), p.foreground)
    };
    let width = (ui.available_width() - LEFT_TABS_MARGIN).max(0.0);
    let count = cached_no_wrap_galley(ui.painter(), &count.to_string(), regular, p.foreground_muted);
    let count_x = (width - 8.0 - count.size().x).max(0.0);
    let title = truncated_galley(ui.painter(), "Open tabs", font, color, (count_x - 16.0).max(0.0));
    let title_x = (count_x - 8.0 - title.size().x).max(0.0);
    let name_room = (title_x - 8.0 - MARK_W).max(0.0);
    // Keep the name legible in a narrow panel or with large UI text.
    let stacked = workspace.is_some() && name_room < ui_row(36.0);
    let extra = if stacked { ui_row(20.0) } else { 0.0 };
    let height = super::sidebar::BAR_HEIGHT - 8.0;
    let (header, resp) = ui.allocate_exact_size(Vec2::new(width, height + extra), Sense::hover());
    let painter = ui.painter();
    let cy = header.top() + height * 0.5 - 2.0;
    if let Some(ws) = workspace {
        let project = ws.effective_project_name();
        let image = ws
            .project_id
            .as_deref()
            .and_then(|id| state.project_icon_for_project_id(id))
            .or_else(|| state.project_icon_for_cwd(ws.directory()));
        ProjectMark { image, name: project }.paint(ui, Pos2::new(header.left() + 16.0, cy));
        let label = workspace_label(ws);
        let room = if stacked { (width - 8.0 - MARK_W).max(0.0) } else { name_room };
        fit::lacks(painter, |width| width(&label, &heading) - room);
        let name = truncated_galley(painter, &label, heading, p.foreground, room);
        if name.elided {
            tooltip(resp, p, &label, None);
        }
        let pos = Pos2::new(header.left() + MARK_W, row_galley_top(painter, cy, &name));
        painter.galley(pos, name, p.foreground);
    }
    let cy = cy + extra;
    let x = header.left() + if workspace.is_some() && !stacked { title_x } else { 8.0 };
    painter.galley(Pos2::new(x, row_galley_top(painter, cy, &title)), title, color);
    let pos = Pos2::new(header.left() + count_x, row_galley_top(painter, cy, &count));
    painter.galley(pos, count, p.foreground_muted);
    painter.hline(header.x_range(), header.bottom() - 1.0, Stroke::new(1.0, p.border));
}

pub fn show_left_tabs(ui: &mut Ui, state: &mut AppState) {
    let visibility = state.zen_panels.visibility();
    let p = state.palette;
    let mut action = None;
    let mut hovered_tab: Option<(String, Rect)> = None;
    let mut floating_tab: Option<(Rect, Rect, String, bool, bool, bool, Option<Color32>)> = None;
    let margin = egui::Margin { right: 0, ..egui::Margin::same(LEFT_TABS_MARGIN as i8) };
    let mut hovered_collapsed_group: Option<String> = None;

    let id = "paseo_left_tabs";
    let frame = egui::Frame::new().fill(if p.glass.is_some() { Color32::TRANSPARENT } else { p.surface_sidebar }).inner_margin(margin);
    let panel = egui::Panel::left(id)
        .default_size(240.0)
        .show_separator_line(false)
        .frame(frame);
    FitPanel { id, panel, widths: Rangef::new(160.0, 440.0) }
        .show_dock(ui, fit::DockEdge::Left, 240.0, frame, visibility, |ui| {
            let panel_rect = ui.max_rect();
            let rail_drag = tab_drag::vertical_tab_bar_drag(ui.ctx(), state, panel_rect);
            let editable = rail_drag.is_some()
                || state.has_spydr_tab()
                || state.has_cua_tab()
                || state.manager_row_visible();
            let (mut source, entries, pins, raw_count) = StripSource::prepare(state, editable);
            let state = source.state();
            let count = entries.iter().map(|entry| entry.tabs().len()).sum::<usize>();
            let last = entries.last().and_then(|entry| entry.tabs().last());
            let first = entries.iter().skip(pins).find_map(|entry| entry.tabs().first());
            let split_visible: HashSet<_> = state.split_visible_agents().into_iter().collect();
            let density = state.config.density;
            ui.spacing_mut().item_spacing.y = 0.0;
            show_left_header(
                ui,
                state,
                &p,
                raw_count + usize::from(state.has_spydr_tab()) + usize::from(state.has_cua_tab()),
            );
            ui.add_space(density.sidebar_section_gap());
            if let StripSource::Editable(state) = &mut source {
                let tools_width = (ui.available_width() - LEFT_TABS_MARGIN).max(40.0);
                let had_spydr = state.has_spydr_tab();
                let had_cua = state.has_cua_tab();
                if had_spydr {
                    super::spydr::show_left_tab(ui, state, &p, tools_width);
                    if had_cua {
                        ui.add_space(density.sidebar_row_spacing());
                    }
                }
                if had_cua {
                    super::cua::show_left_tab(ui, state, &p, tools_width);
                }
                if state.manager_row_visible() {
                    if had_spydr || had_cua {
                        ui.add_space(density.sidebar_row_spacing());
                    }
                    let row_width = (ui.available_width() - LEFT_TABS_MARGIN).max(40.0);
                    let mut mgr_action = None;
                    ui.allocate_ui(Vec2::new(row_width, 0.0), |ui| {
                        mgr_action = super::sidebar::show_pinned_manager_row(ui, state, &p, None, 0.0);
                    });
                    match mgr_action {
                        Some(super::sidebar::PinnedManagerAction::Unpin) => state.set_manager_pinned(false),
                        Some(super::sidebar::PinnedManagerAction::Rename) => state.open_manager_rename(),
                        Some(super::sidebar::PinnedManagerAction::OpenBeside) => state.open_manager_beside(),
                        Some(super::sidebar::PinnedManagerAction::Open) => state.open_manager_chat(),
                        None => {}
                    }
                    ui.add_space(density.sidebar_section_gap());
                } else if had_spydr || had_cua {
                    ui.add_space(density.sidebar_section_gap());
                }
            }
            let state = source.state();
            let selected = state.selected_agent_tab();
            if entries.is_empty() {
                let label = if state.tab_filter_query().is_some() && !state.workspace_tab_ids().is_empty() {
                    "No matching tabs"
                } else if state.has_spydr_tab() || state.has_cua_tab() {
                    "No open agent tabs"
                } else {
                    "No open tabs"
                };
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.label(muted(&p, label));
                });
                return;
            }

            let lookup = state.tab_groups.group_lookup();
            let mut slots: Vec<StripSlot> = Vec::with_capacity(entries.len());
            for entry in &entries {
                match entry {
                    StripEntry::Tab(id) => {
                        slots.push(StripSlot::Tab {
                            id,
                            group_id: None,
                            group_color: None,
                            tab_idx: 0,
                        });
                    }
                    StripEntry::Group { group_id, members } => {
                        let Some(group) = lookup(group_id) else {
                            continue;
                        };
                        let collapsed = group.collapsed;
                        let gcolor = group.color.color(p.dark);
                        slots.push(StripSlot::GroupChip {
                            group_id,
                            members,
                            width: 0.0,
                            collapsed,
                        });
                        if !collapsed {
                            for id in members.iter() {
                                slots.push(StripSlot::Tab {
                                    id,
                                    group_id: Some(group_id),
                                    group_color: Some(gcolor),
                                    tab_idx: 0,
                                });
                            }
                        }
                    }
                }
            }

            let reveal_id = ui.scope_id().with("revealed_tab");
            let reveal = ui.data_mut(|data| {
                let previous = data.remove_temp::<(String, crate::config::DensityPreset)>(reveal_id);
                let current = selected.map(|id| (id.to_owned(), density));
                let changed = current != previous;
                if let Some(current) = current {
                    data.insert_temp(reveal_id, current);
                }
                changed && rail_drag.is_none()
            });
            let auto_scroll_id = ui.scope_id().with("left_tabs_drag_scroll");
            let drag_scroll: Option<f32> = ui.data_mut(|d| d.remove_temp(auto_scroll_id));
            let mut slot_rects = Vec::with_capacity(if rail_drag.is_some() { slots.len() } else { 0 });

            let row_h = ui_row(density.sidebar_row_height());
            let group_h = ui_row(density.sidebar_row_height().min(32.0));
            let row_gap = density.sidebar_row_spacing();
            let group_gap = density.sidebar_group_gap();
            let mut slot_bounds: Vec<(f32, f32)> = Vec::with_capacity(slots.len());
            let mut total_h = 0.0f32;
            for (index, slot) in slots.iter().enumerate() {
                if index > 0 {
                    total_h += row_gap;
                }
                let h = match slot {
                    StripSlot::GroupChip { .. } => {
                        if index > 0 {
                            total_h += group_gap;
                        }
                        group_h
                    }
                    StripSlot::Tab { .. } => row_h,
                };
                slot_bounds.push((total_h, h));
                total_h += h;
            }
            let scroll_view = ui.available_rect_before_wrap();
            let scroll_out = egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .animated(rail_drag.is_none())
                .show_viewport(ui, |ui, viewport| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    if let Some(dy) = drag_scroll {
                        ui.scroll_with_delta(Vec2::new(0.0, -dy));
                    }
                    let pill = Pill::new(ui, Id::unique("left_tabs_pill"));
                    let strip_id = Id::unique(("left_tabs", &state.selected_workspace_id));
                    let content_top = ui.min_rect().top();
                    let full_w = ui.available_width() - LEFT_TABS_MARGIN;

                    let (first_idx, last_idx) = if rail_drag.is_some() {
                        (0, slots.len())
                    } else {
                        let reveal_pin_id = ui.data(|data| {
                            data.get_temp::<String>(Id::unique("reveal_pinned_tab"))
                        });
                        if reveal || reveal_pin_id.is_some() {
                            for (index, slot) in slots.iter().enumerate() {
                                let (top, h) = slot_bounds[index];
                                let target = match slot {
                                    StripSlot::Tab { id, .. } => {
                                        (reveal && selected == Some(id.as_str()))
                                            || reveal_pin_id.as_deref() == Some(id.as_str())
                                    }
                                    StripSlot::GroupChip { members, collapsed: true, .. } => {
                                        reveal && members.iter().any(|id| selected == Some(id.as_str()))
                                    }
                                    StripSlot::GroupChip { .. } => false,
                                };
                                if target {
                                    let peek = if matches!(slot, StripSlot::Tab { .. }) { PEEK } else { 0.0 };
                                    let rect = Rect::from_min_size(
                                        Pos2::new(ui.cursor().left(), content_top + top),
                                        Vec2::new(full_w, h),
                                    )
                                    .expand2(Vec2::new(0.0, peek));
                                    ui.scroll_to_rect(rect, None);
                                    break;
                                }
                            }
                        }
                        let pad = row_h * 2.0 + 48.0;
                        let min_y = viewport.min.y - pad;
                        let max_y = viewport.max.y + pad;
                        let first = slot_bounds.partition_point(|&(top, h)| top + h < min_y);
                        let last = slot_bounds.partition_point(|&(top, _)| top <= max_y);
                        (first, last)
                    };

                    let mut cursor_y = 0.0f32;
                    let targeted = state.broadcast.target_lookup(slots.len());
                    for (index, slot) in slots[first_idx..last_idx].iter().enumerate() {
                        let index = first_idx + index;
                        let (slot_top, slot_h) = slot_bounds[index];
                        if slot_top > cursor_y {
                            ui.add_space(slot_top - cursor_y);
                        }
                        cursor_y = slot_top + slot_h;
                        match slot {
                            StripSlot::GroupChip {
                                group_id,
                                members,
                                collapsed,
                                ..
                            } => {
                                let group_id = *group_id;
                                let Some(group) = lookup(group_id) else {
                                    if rail_drag.is_some() {
                                        slot_rects.push(Rect::NOTHING);
                                    }
                                    continue;
                                };
                                let is_dragged_group = rail_drag.as_ref().is_some_and(|rd| {
                                    matches!(&rd.source, DragSource::Group { group_id: gid } if gid == group_id)
                                });
                                let y = ui.cursor().top();
                                let drop_target_chip = *collapsed
                                    && rail_drag.as_ref().is_some_and(|rd| {
                                        matches!(&rd.source, DragSource::Tab { id } if !state.tab_groups.is_pinned(id))
                                            && rd.pointer_y >= y + 5.0
                                            && rd.pointer_y <= y + group_h - 5.0
                                    });
                                if drop_target_chip {
                                    hovered_collapsed_group = Some(group_id.clone());
                                }
                                let (rect, asked) = show_group_chip(
                                    ui,
                                    state,
                                    &p,
                                    group,
                                    members,
                                    Vec2::new(full_w, group_h),
                                    is_dragged_group || drop_target_chip,
                                    true,
                                );
                                if rail_drag.is_some() {
                                    slot_rects.push(rect);
                                }
                                action = asked.or(action.take());
                                if group.collapsed
                                    && reveal
                                    && members.iter().any(|id| selected == Some(id.as_str()))
                                {
                                    ui.scroll_to_rect(rect, None);
                                }
                            }
                            StripSlot::Tab {
                                id,
                                group_id,
                                group_color,
                                ..
                            } => {
                                let id = *id;
                                let indent = if group_id.is_some() { 14.0 } else { 0.0 };
                                let active = selected == Some(id.as_str());
                                let in_split = state.is_split() && split_visible.contains(id);
                                let in_broadcast = targeted(id);
                                let dragged_in_rail = rail_drag.as_ref().filter(|rd| {
                                    matches!(&rd.source, DragSource::Tab { id: did } if did == id)
                                });
                                let entry = &state.agents[id];
                                let row_w = (full_w - indent).max(40.0);
                                let tab = Tab {
                                    id,
                                    entry,
                                    width: row_w,
                                    height: row_h,
                                    strip_cut: false,
                                    active,
                                    in_split,
                                    in_broadcast,
                                    group_color: *group_color,
                                    reveal,
                                    pinned: index < pins,
                                    is_last: last == Some(id),
                                    is_first: index < pins || first == Some(id),
                                    is_only: count == 1,
                                    vertical: true,
                                };
                                let (key, place) = (strip_id.with(id), ui.cursor().top() - content_top);
                                let shift = if dragged_in_rail.is_none() {
                                    let dy = flow::toward(key, place, 0.3) - place;
                                    (dy != 0.0).then(|| (Vec2::new(0.0, dy), motion::mark(ui), pill.place()))
                                } else {
                                    None
                                };
                                let rect = ui
                                    .horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 0.0;
                                        if indent > 0.0 {
                                            ui.add_space(indent);
                                        }
                                        if let Some(rd) = dragged_in_rail {
                                            let (rect, _) = ui.allocate_exact_size(
                                                Vec2::new(row_w, row_h),
                                                Sense::click_and_drag(),
                                            );
                                            ui.painter().rect_stroke(
                                                rect.shrink(1.0),
                                                tab_radius(&p),
                                                Stroke::new(1.0, p.border.gamma_multiply(0.55)),
                                                StrokeKind::Inside,
                                            );
                                            let drag_top = (rd.pointer_y - rd.grab_offset_y).clamp(
                                                scroll_view.top(),
                                                (scroll_view.bottom() - row_h)
                                                    .max(scroll_view.top()),
                                            );
                                            let drag_rect = Rect::from_min_size(
                                                Pos2::new(rect.left(), drag_top),
                                                Vec2::new(row_w, row_h),
                                            );
                                            flow::pin(key, drag_top - content_top);
                                            if active {
                                                pill.select(ui, Id::unique(("tab", id)), drag_rect);
                                            }
                                            floating_tab = Some((
                                                drag_rect,
                                                scroll_view,
                                                id.clone(),
                                                active,
                                                in_split,
                                                in_broadcast,
                                                *group_color,
                                            ));
                                            rect
                                        } else {
                                            let (rect, asked, preview_hover) =
                                                show_tab(ui, state, &p, &pill, &tab, shift.is_some());
                                            if preview_hover {
                                                hovered_tab = Some((id.clone(), rect));
                                            }
                                            action = asked.or(action.take());
                                            if let Some((by, from, before)) = shift {
                                                motion::shift(
                                                    ui,
                                                    from,
                                                    TSTransform::from_translation(by),
                                                    ui.clip_rect(),
                                                );
                                                if pill.place() != before {
                                                    pill.carry(by, Rect::EVERYTHING);
                                                }
                                            }
                                            rect
                                        }
                                    })
                                    .inner;
                                if rail_drag.is_some() {
                                    slot_rects.push(rect);
                                }
                            }
                        }
                    }
                    if total_h > cursor_y {
                        ui.add_space(total_h - cursor_y);
                    }
                    pill.paint_styled(ui, &p, 6, p.surface_sidebar.blend(p.surface_sidebar_selected));
                });

            if let Some((drag_rect, clip_rect, drag_id, is_active, in_split, in_broadcast, group_color)) =
                floating_tab.take()
                && let Some(entry) = state.agents.get(&drag_id)
            {
                paint_floating_tab(
                    ui.ctx(),
                    state,
                    &p,
                    drag_rect,
                    clip_rect,
                    entry,
                    is_active,
                    in_split,
                    in_broadcast,
                    group_color,
                    true,
                );
            }

            drop(lookup);
            if let (Some(rd), StripSource::Editable(state)) = (rail_drag, &mut source) {
                tab_drag::set_hovered_collapsed_group(ui.ctx(), hovered_collapsed_group.clone());
                let hidden_top = scroll_out.state.clamped_offset().y;
                let hidden_bottom =
                    scroll_out.content_size.y - scroll_out.inner_rect.height() - hidden_top;
                const EDGE_ZONE: f32 = 28.0;
                const SCROLL_STEP: f32 = 8.0;
                if rd.pointer_y < scroll_out.inner_rect.top() + EDGE_ZONE && hidden_top > 0.5 {
                    ui.data_mut(|d| d.insert_temp(auto_scroll_id, -SCROLL_STEP));
                    ui.ctx().request_repaint();
                } else if rd.pointer_y > scroll_out.inner_rect.bottom() - EDGE_ZONE
                    && hidden_bottom > 0.5
                {
                    ui.data_mut(|d| d.insert_temp(auto_scroll_id, SCROLL_STEP));
                    ui.ctx().request_repaint();
                }
                if (state.tab_filter_query().is_none()
                    || raw_count == state.workspace_tab_ids().len())
                    && apply_vertical_bar_reorder(
                        state,
                        &rd,
                        &entries,
                        count,
                        &slots,
                        &slot_rects,
                        scroll_out.inner_rect,
                        hovered_collapsed_group.is_some(),
                    )
                {
                    tab_drag::mark_reordered_in_bar(ui.ctx());
                    ui.ctx().request_repaint();
                }
            }
        });
    update_and_paint_tab_preview(ui.ctx(), state, &p, hovered_tab, true);
    apply_action(ui, state, action);
}

/// The room in which every open tab shows its whole title.
pub fn whole_width(ui: &Ui, state: &AppState, p: &Palette) -> f32 {
    let mut width = 0.0;
    let lookup = state.tab_groups.group_lookup();
    let (entries, pins) = state.tab_groups.strip_with_pins(state.displayed_workspace_tab_ids().iter().copied());
    for (index, entry) in entries.into_iter().enumerate() {
        match entry {
            StripEntry::Tab(id) => width += tab_width(ui, state, &id, index < pins) + GAP,
            StripEntry::Group { group_id, members } => {
                let Some(group) = lookup(&group_id) else {
                    continue;
                };
                width += measure_group_chip(ui, p, group, members.len()) + GAP;
                if !group.collapsed {
                    width += members.iter().map(|id| tab_width(ui, state, id, false) + GAP).sum::<f32>();
                }
            }
        }
    }
    width
}

// Header actions and drag reordering can mutate the workspace while the original strip
// is still on screen. Take an owned snapshot only when one of these actions is possible.
enum StripSource<'a> {
    Borrowed(&'a AppState),
    Editable(&'a mut AppState),
}

impl<'a> StripSource<'a> {
    fn prepare(state: &'a mut AppState, editable: bool) -> (Self, Vec<StripEntry<'a>>, usize, usize) {
        fn strip(state: &AppState) -> (Vec<StripEntry<'_>>, usize, usize) {
            let raw = state.displayed_workspace_tab_ids();
            let raw_count = raw.len();
            let (entries, pins) = state.tab_groups.strip_with_pins(raw.iter().copied());
            (entries, pins, raw_count)
        }
        if editable {
            let (entries, pins, raw_count) = strip(state);
            let owned = entries.into_iter().map(StripEntry::into_owned).collect();
            (Self::Editable(state), owned, pins, raw_count)
        } else {
            let (entries, pins, raw_count) = strip(state);
            (Self::Borrowed(state), entries, pins, raw_count)
        }
    }

    fn state(&self) -> &AppState {
        match self {
            Self::Borrowed(state) => state,
            Self::Editable(state) => state,
        }
    }
}

/// Draws the open tabs within `span` and returns the right edge of what it took. A wheel anywhere
/// over `bar` scrolls them.
pub fn show_tabs(
    ui: &mut Ui,
    app: &mut AppState,
    p: &Palette,
    bar: Rect,
    span: RangeInclusive<f32>,
    cy: f32,
) -> f32 {
    let (left, right) = (*span.start(), *span.end());
    // Scrolls the tabs also beside them.
    crate::pane::wheel(bar, true);
    let bar_drag = tab_drag::tab_bar_drag(ui.ctx(), app, bar);
    if right - left < 40.0 {
        app.prefetch_hovered_tab(ui.ctx(), None);
        return left;
    }
    let (mut source, entries, pins, raw_count) = StripSource::prepare(app, bar_drag.is_some());
    if raw_count == 0 {
        app.prefetch_hovered_tab(ui.ctx(), None);
        return left;
    }
    let state = source.state();
    let selected = state.selected_agent_tab().map(str::to_owned);
    let split_visible: HashSet<String> = state.split_visible_agents().into_iter().collect();
    let count = entries.iter().map(|entry| entry.tabs().len()).sum::<usize>();
    let last_tab = entries.last().and_then(|entry| entry.tabs().last());
    let first_tab = entries.iter().skip(pins).find_map(|entry| entry.tabs().first());

    // Flatten visible slots so group chips keep their exact width and visible tabs share the rest.
    let lookup = state.tab_groups.group_lookup();
    let mut slots: Vec<StripSlot> = Vec::with_capacity(entries.len());
    let mut tab_widths = Vec::with_capacity(entries.len());
    let mut chip_total_w = 0.0f32;
    for (index, entry) in entries.iter().enumerate() {
        match entry {
            StripEntry::Tab(id) => {
                let tab_idx = tab_widths.len();
                tab_widths.push(tab_width(ui, state, id, index < pins));
                slots.push(StripSlot::Tab {
                    id,
                    group_id: None,
                    group_color: None,
                    tab_idx,
                });
            }
            StripEntry::Group { group_id, members } => {
                let Some(group) = lookup(group_id) else {
                    continue;
                };
                let chip_w = measure_group_chip(ui, p, group, members.len());
                chip_total_w += chip_w;
                let collapsed = group.collapsed;
                let gcolor = group.color.color(p.dark);
                slots.push(StripSlot::GroupChip {
                    group_id,
                    members,
                    width: chip_w,
                    collapsed,
                });
                if !collapsed {
                    for id in members.iter() {
                        let tab_idx = tab_widths.len();
                        tab_widths.push(tab_width(ui, state, id, false));
                        slots.push(StripSlot::Tab {
                            id,
                            group_id: Some(group_id),
                            group_color: Some(gcolor),
                            tab_idx,
                        });
                    }
                }
            }
        }
    }
    let natural = tab_widths.clone();
    let total_gaps = GAP * slots.len().saturating_sub(1) as f32;
    let tab_only_gaps = GAP * tab_widths.len().saturating_sub(1) as f32;
    let extra_fixed = chip_total_w + (total_gaps - tab_only_gaps).max(0.0);
    let room_for_tabs = (right - left - extra_fixed).max(0.0);
    let scrolls = if tab_widths.is_empty() {
        chip_total_w + total_gaps > right - left
    } else if extra_fixed > right - left {
        true
    } else {
        // A single ungrouped tab has no others to scroll to; keep a legible floor when a group chip shares the strip.
        let narrowest = if tab_widths.len() == 1 && chip_total_w == 0.0 {
            NARROWEST.min(room_for_tabs.floor()).max(40.0)
        } else {
            NARROWEST
        };
        !fit_widths(&mut tab_widths, room_for_tabs, narrowest)
    };
    // A strip too short for the arrows keeps the menu.
    let arrows = scrolls && right - left >= 240.0;
    let mut strip = left..=right;
    if scrolls {
        let before = if arrows { CONTROL } else { 0.0 };
        let after = if arrows { 2.0 * CONTROL } else { CONTROL };
        strip = left + before..=right - after;
    }
    let tab_height = ui_row(HEIGHT).min((bar.height() - 2.0).max(HEIGHT));
    let row = Rect::from_x_y_ranges(strip, cy - tab_height * 0.5..=cy + tab_height * 0.5);

    // Bring the selected tab into view when it changes or the strip shrinks, not while the user scrolls.
    let reveal_id = Id::unique("tabs_revealed_mem");
    let last = ui
        .data(|d| d.get_temp::<(Option<String>, f32)>(reveal_id))
        .or_else(|| recall::<(Option<String>, f32)>("tabs/revealed"));
    let reveal = last
        .as_ref()
        .is_none_or(|(tab, width)| *tab != selected || row.width() < *width);
    if last
        .as_ref()
        .is_none_or(|(tab, width)| *tab != selected || (*width - row.width()).abs() > 0.01)
    {
        ui.data_mut(|d| d.insert_temp(reveal_id, (selected.clone(), row.width())));
        remember("tabs/revealed", (&selected, row.width()));
    }

    let mut action = None;
    let page_id = Id::unique("tabs_page");
    let page: Option<f32> = ui.data_mut(|d| d.remove_temp(page_id));
    let mut slot_rects = Vec::with_capacity(if bar_drag.is_some() { slots.len() } else { 0 });
    let mut floating_tab: Option<(Rect, String, bool, bool, bool, Option<Color32>)> = None;
    let mut hovered_collapsed_group: Option<String> = None;
    let mut hovered_tab: Option<(String, Rect)> = None;
    // The scroll area takes the wheel over the tabs only, not beside them or at the screen's edge.
    let beside = scrolls && ui.rect_contains_pointer(bar) && !ui.rect_contains_pointer(row);
    let wheel = if beside {
        ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta))
    } else {
        Vec2::ZERO
    };
    let wheel = wheel.x + wheel.y;
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(row));
    // A wheel turns the strip sideways.
    child.style_mut().always_scroll_the_only_direction = true;
    // The strip paints its own fades. Those of the area flash when a tab at an end is revealed.
    child.spacing_mut().scroll.fade.strength = 0.0;
    let area = egui::ScrollArea::horizontal()
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
    let output = kept_scroll(&mut child, "tabs", area, |ui, area| {
        // The wheel is smooth already.
        let area = if wheel == 0.0 && bar_drag.is_none() {
            area
        } else {
            area.animated(false)
        };
        area.show(ui, |ui| {
            if wheel != 0.0 {
                ui.scroll_with_delta(Vec2::new(wheel, 0.0));
            }
            if let Some(page) = page {
                ui.scroll_with_delta(Vec2::new(-page, 0.0));
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                let pill = Pill::new(ui, Id::unique("tabs_pill"));
                let strip = Id::unique(("tabs", &state.selected_workspace_id));
                let stays = flow::stays(strip);
                let content_left = ui.min_rect().left();
                // Track bounding X spans of expanded groups to paint a continuous colored underline.
                let mut group_spans: Vec<(Color32, f32, f32, f32)> = Vec::new();
                let mut active_span: Option<(String, Color32, f32, f32, f32)> = None;

                let targeted = state.broadcast.target_lookup(slots.len());
                for (index, slot) in slots.iter().enumerate() {
                    match slot {
                        StripSlot::GroupChip {
                            group_id,
                            members,
                            width,
                            collapsed,
                        } => {
                            if let Some((_, c, x0, x1, y)) = active_span.take() {
                                group_spans.push((c, x0, x1, y));
                            }
                            let group_id = *group_id;
                            if let Some(group) = lookup(group_id) {
                                let is_dragged_group = bar_drag.as_ref().is_some_and(|bd| {
                                    matches!(&bd.source, DragSource::Group { group_id: gid } if gid == group_id)
                                });
                                let drop_target_chip = *collapsed
                                    && bar_drag.as_ref().is_some_and(|bd| {
                                        matches!(&bd.source, DragSource::Tab { id } if !state.tab_groups.is_pinned(id))
                                            && {
                                                let x = ui.cursor().left();
                                                let margin = (*width * 0.2).min(12.0);
                                                bd.pointer_x >= x + margin
                                                    && bd.pointer_x <= x + *width - margin
                                            }
                                    });
                                if drop_target_chip {
                                    hovered_collapsed_group = Some(group_id.clone());
                                }
                                let (rect, asked) = show_group_chip(
                                    ui,
                                    state,
                                    p,
                                    group,
                                    members,
                                    Vec2::new(*width, tab_height),
                                    is_dragged_group || drop_target_chip,
                                    false,
                                );
                                if bar_drag.is_some() {
                                    slot_rects.push(rect);
                                }
                                if asked.is_some() {
                                    action = asked;
                                }
                                if !*collapsed {
                                    active_span = Some((
                                        group_id.clone(),
                                        group.color.color(p.dark),
                                        rect.left(),
                                        rect.right(),
                                        rect.bottom(),
                                    ));
                                }
                            } else {
                                if bar_drag.is_some() {
                                    slot_rects.push(Rect::NOTHING);
                                }
                            }
                        }
                        StripSlot::Tab {
                            id,
                            group_id,
                            group_color,
                            tab_idx,
                        } => {
                            let id = *id;
                            let is_active = selected.as_deref() == Some(id.as_str());
                            let in_split = state.is_split() && split_visible.contains(id);
                            let in_broadcast = targeted(id);
                            let is_last = last_tab == Some(id) || count == 1;
                            let dragged_in_bar = bar_drag.as_ref().filter(|bd| {
                                matches!(&bd.source, DragSource::Tab { id: did } if did == id)
                            });
                            let tab = Tab {
                                id,
                                entry: &state.agents[id],
                                width: tab_widths[*tab_idx],
                                height: tab_height,
                                strip_cut: tab_widths[*tab_idx] < natural[*tab_idx]
                                    || natural[*tab_idx] >= ui_row(WIDEST),
                                active: is_active,
                                in_split,
                                in_broadcast,
                                group_color: *group_color,
                                reveal: reveal && bar_drag.is_none(),
                                is_last,
                                is_first: index < pins || first_tab == Some(id),
                                pinned: index < pins,
                                is_only: count == 1,
                                vertical: false,
                            };
                            let left = ui.cursor().left();
                            let (key, place) = (strip.with(id), left - content_left);
                            let (rect, asked) = if let Some(bd) = dragged_in_bar {
                                let (rect, _) = ui.allocate_exact_size(
                                    Vec2::new(tab.width, tab_height),
                                    Sense::click_and_drag(),
                                );
                                ui.painter().rect_stroke(
                                    rect.shrink(1.0),
                                    tab_radius(p),
                                    Stroke::new(1.0, p.border.gamma_multiply(0.55)),
                                    StrokeKind::Inside,
                                );
                                let drag_left = (bd.pointer_x - bd.grab_offset_x)
                                    .clamp(row.left(), (row.right() - tab.width).max(row.left()));
                                let drag_rect = Rect::from_min_size(
                                    Pos2::new(drag_left, rect.top()),
                                    Vec2::new(tab.width, tab_height),
                                );
                                flow::pin(key, drag_left - content_left);
                                if is_active {
                                    pill.select(ui, Id::unique(("tab", id)), drag_rect);
                                }
                                floating_tab = Some((
                                    drag_rect,
                                    id.clone(),
                                    is_active,
                                    in_split,
                                    in_broadcast,
                                    *group_color,
                                ));
                                (rect, None)
                            } else {
                                let by = Vec2::new(flow::toward(key, place, 0.3) - place, 0.0);
                                let start = if stays { 0.0 } else { tab.width };
                                let width = flow::toward_from(key.with("width"), start, tab.width, 0.3);
                                let shift = (by.x != 0.0 || width != tab.width)
                                    .then(|| (motion::mark(ui), pill.place()));
                                let (rect, asked, preview_hover) =
                                    show_tab(ui, state, p, &pill, &tab, shift.is_some());
                                if preview_hover {
                                    hovered_tab = Some((id.clone(), rect));
                                }
                                if let Some((from, before)) = shift {
                                    let clip = ui
                                        .clip_rect()
                                        .with_min_x(left + by.x)
                                        .with_max_x(left + by.x + width);
                                    let clip = clip.intersect(ui.clip_rect());
                                    motion::shift(ui, from, TSTransform::from_translation(by), clip);
                                    if pill.place() != before {
                                        pill.carry(by, Rect::EVERYTHING);
                                    }
                                }
                                (rect, asked)
                            };
                            if bar_drag.is_some() {
                                slot_rects.push(rect);
                            }
                            if asked.is_some() {
                                action = asked;
                            }
                            if let Some((ref cur_gid, _, _, ref mut x1, _)) = active_span {
                                if group_id.as_deref() == Some(cur_gid.as_str()) {
                                    *x1 = rect.right();
                                } else if let Some((_, c, x0, prev_x1, y)) = active_span.take() {
                                    group_spans.push((c, x0, prev_x1, y));
                                }
                            }
                        }
                    }
                }
                pill.paint_styled(ui, &p, 6, p.surface_sidebar.blend(p.surface_sidebar_selected));
                if let Some((_, c, x0, x1, y)) = active_span.take() {
                    group_spans.push((c, x0, x1, y));
                }
                for (color, x0, x1, bottom) in group_spans {
                    let bar = Rect::from_min_max(
                        Pos2::new(x0 + 2.0, bottom - 2.0),
                        Pos2::new(x1 - 2.0, bottom),
                    );
                    ui.painter().rect_filled(
                        bar,
                        CornerRadius::same(1),
                        color.gamma_multiply(0.85),
                    );
                }
            });
        })
    });

    if let Some((drag_rect, drag_id, is_active, in_split, in_broadcast, group_color)) = floating_tab
        && let Some(entry) = state.agents.get(&drag_id)
    {
        paint_floating_tab(
            ui.ctx(),
            state,
            p,
            drag_rect,
            row,
            entry,
            is_active,
            in_split,
            in_broadcast,
            group_color,
            false,
        );
    }

    let view = output.inner_rect;
    let hidden_left = output.state.clamped_offset().x;
    let hidden_right = output.content_size.x - view.width() - hidden_left;

    drop(lookup);
    if let (Some(bd), StripSource::Editable(state)) = (&bar_drag, &mut source) {
        tab_drag::set_hovered_collapsed_group(ui.ctx(), hovered_collapsed_group.clone());
        if scrolls {
            const EDGE_ZONE: f32 = 28.0;
            const SCROLL_STEP: f32 = 8.0;
            if bd.pointer_x < row.left() + EDGE_ZONE && hidden_left > 0.5 {
                ui.data_mut(|d| d.insert_temp(page_id, -SCROLL_STEP));
                ui.ctx().request_repaint();
            } else if bd.pointer_x > row.right() - EDGE_ZONE && hidden_right > 0.5 {
                ui.data_mut(|d| d.insert_temp(page_id, SCROLL_STEP));
                ui.ctx().request_repaint();
            }
        }
        // Reordering the strip needs every open tab to preserve the full order.
        if (state.tab_filter_query().is_none() || raw_count == state.workspace_tab_ids().len())
            && apply_bar_reorder(
                state,
                bd,
                &entries,
                count,
                &slots,
                &slot_rects,
                row,
                hovered_collapsed_group.is_some(),
            )
        {
            tab_drag::mark_reordered_in_bar(ui.ctx());
            ui.ctx().request_repaint();
        }
    }
    let state = source.state();
    let shell = p.surface_sidebar;
    let width_of = |slot: &StripSlot<'_>| match slot {
        StripSlot::GroupChip { width, .. } => *width,
        StripSlot::Tab { tab_idx, .. } => tab_widths[*tab_idx],
    };
    if p.glass.is_none() {
        fade_ends(ui, view, hidden_left, slots.iter().map(width_of), shell);
    }
    if arrows {
        let mut x = -hidden_left;
        let (mut before, mut after) = (None, None);
        for slot in &slots {
            let w = width_of(slot);
            let middle = x + w * 0.5;
            x += w + GAP;
            let side = if middle < 0.0 && hidden_left > 1.0 {
                &mut before
            } else if middle > view.width() && hidden_right > 1.0 {
                &mut after
            } else {
                continue;
            };
            if *side == Some(AgentStatus::NeedsInput) {
                continue;
            }
            let ids = match slot {
                StripSlot::Tab { id, .. } => std::slice::from_ref(*id),
                StripSlot::GroupChip { members, collapsed: true, .. } => *members,
                StripSlot::GroupChip { .. } => continue,
            };
            *side = urgent(side.iter().copied().chain(ids.iter().map(|id| state.agents[id].snapshot.agent_status())));
        }
        let step = (view.width() * 0.8).max(NARROWEST);
        let sides = [
            (
                Icon::ChevronLeft,
                "Earlier tabs",
                row.left() - CONTROL * 0.5,
                hidden_left,
                before,
                -step,
            ),
            (
                Icon::ChevronRight,
                "Later tabs",
                row.right() + CONTROL * 0.5,
                hidden_right,
                after,
                step,
            ),
        ];
        for (icon, tip, x, hidden, status, step) in sides {
            let center = Pos2::new(x, cy);
            if hidden <= 1.0 {
                let faint = p.foreground_extra_muted.gamma_multiply(0.45);
                paint_icon(ui, icon, center, 14.0, faint);
                continue;
            }
            let button = IconButton::new(icon, tip).small();
            if button
                .show_at(ui, p, center, ui.scope_id().with(tip))
                .clicked()
            {
                ui.data_mut(|d| d.insert_temp(page_id, step));
                ui.ctx().request_repaint();
            }
            if let Some(status) = status {
                let at = center + Vec2::new(8.0, -8.0);
                ui.painter().circle(at, 3.5, dot_color(p, status), (1.5, shell));
            }
        }
    }
    if scrolls {
        let center = Pos2::new(right - CONTROL * 0.5, cy);
        if let Some(asked) =
            show_all_tabs(ui, state, p, center, &entries, count, pins, selected.as_deref())
        {
            action = Some(asked);
        }
    }

    update_and_paint_tab_preview(ui.ctx(), app, p, hovered_tab, false);
    apply_action(ui, app, action);
    if scrolls {
        right
    } else {
        left + output.content_size.x
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_floating_tab(
    ctx: &egui::Context,
    state: &AppState,
    p: &Palette,
    rect: Rect,
    clip_row: Rect,
    entry: &AgentEntry,
    active: bool,
    in_split: bool,
    in_broadcast: bool,
    group_color: Option<Color32>,
    vertical: bool,
) {
    let layer = LayerId::new(Order::Foreground, Id::unique("hexu_ui_dragged_tab"));
    let painter = ctx.layer_painter(layer).with_clip_rect(clip_row.expand2(Vec2::new(2.0, 2.0)));
    let radius = tab_radius(p);
    painter.add(ctx.global_style().visuals.popup_shadow.as_shape(rect, radius));
    let fill = p.surface_sidebar.blend(p.surface_sidebar_selected);
    painter.rect_filled(rect, radius, fill);
    let border = if in_broadcast {
        p.accent_bright
    } else {
        group_color.unwrap_or(if active { p.accent_bright } else { p.border_accent })
    };
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, border.gamma_multiply(0.85)),
        StrokeKind::Inside,
    );
    let p = &p.on_selection();
    let cy = rect.center().y;
    let mark_pos = Pos2::new(rect.left() + 16.0, cy);
    let status = entry.snapshot.agent_status();
    if status != AgentStatus::Idle {
        paint_status_indicator(&painter, mark_pos, status, p, state.anim_time());
    } else {
        let icon = if state.subagents.owner(&entry.snapshot.id).is_some() {
            Icon::Bot
        } else {
            Icon::for_provider(&entry.snapshot.provider)
        };
        paint_icon_at(ctx, &painter, icon, mark_pos, 14.0, p.foreground_muted);
    }
    let mut tail = if in_broadcast || in_split { 18.0 } else { 10.0 };
    if entry.snapshot.background_tasks() > 0 {
        let center = Pos2::new(rect.right() - tail - BACKGROUND_W * 0.5, cy);
        paint_background_badge(ctx, &painter, p, center);
        tail += BACKGROUND_W;
    }
    let at = Pos2::new(rect.left() + MARK_W, cy);
    let width = (rect.width() - MARK_W - tail).max(0.0);
    paint_title(&painter, state, at, width, entry, vertical, p.foreground);
    if in_broadcast {
        painter.circle_filled(Pos2::new(rect.right() - 10.0, cy), 3.0, p.accent_bright);
    }
}

/// Paints a classic tab down to the top edge of its sheet.
pub(super) fn paint_classic_tab(ui: &Ui, p: &Palette, rect: Rect, active: bool, lit: bool, sheet: Color32) {
    let shape = rect.with_max_y(bar_bottom(ui, rect.center().y));
    if p.macos9 {
        return crate::macos9::tab(ui.painter(), shape, active, lit);
    }
    if p.nextstep {
        return crate::nextstep::tab(ui.painter(), shape, active, lit);
    }
    if p.winxp {
        let shape = shape.with_min_y(rect.top() + 1.0);
        crate::winxp::paint_tab(ui.painter(), shape, active, lit && !active, sheet);
        return;
    }
    let shape = shape.with_min_y(rect.top() + if active { 1.0 } else { 3.0 });
    crate::win2k::paint_tab(ui.painter(), shape, active);
    if lit {
        crate::win2k::paint_focus(ui.painter(), rect.shrink2(Vec2::new(3.0, 5.0)), p.foreground);
    }
}

/// Materialize an owned order only when dragging actually crosses a reorder threshold.
fn flatten_strip(entries: &[StripEntry], count: usize, swap: Option<(usize, usize)>) -> Vec<String> {
    let mut out = Vec::with_capacity(count);
    for i in 0..entries.len() {
        let at = match swap {
            Some((a, b)) if i == a => b,
            Some((a, b)) if i == b => a,
            _ => i,
        };
        out.extend_from_slice(entries[at].tabs());
    }
    out
}

fn move_in_list(entries: &[StripEntry], count: usize, item: &str, anchor: &str, after: bool) -> Vec<String> {
    let mut out = Vec::with_capacity(count);
    out.extend(entries.iter().flat_map(StripEntry::tabs).filter(|id| id.as_str() != item).cloned());
    if let Some(pos) = out.iter().position(|id| id == anchor) {
        let idx = if after { pos + 1 } else { pos };
        out.insert(idx, item.to_owned());
    } else {
        out.push(item.to_owned());
    }
    out
}

fn member_pos_without(state: &AppState, group_id: &str, anchor: &str, exclude: &str) -> usize {
    state
        .tab_groups
        .get(group_id)
        .and_then(|g| {
            g.members
                .iter()
                .filter(|m| m.as_str() != exclude)
                .position(|m| m == anchor)
        })
        .unwrap_or(0)
}

#[allow(clippy::too_many_arguments)]
fn apply_bar_reorder(
    state: &mut AppState,
    bd: &TabBarDrag,
    entries: &[StripEntry],
    count: usize,
    slots: &[StripSlot<'_>],
    slot_rects: &[Rect],
    row: Rect,
    hovering_collapsed: bool,
) -> bool {
    if slots.len() != slot_rects.len() {
        return false;
    }
    match &bd.source {
        DragSource::Tab { id: drag_id } => {
            let Some(cur_idx) = slots
                .iter()
                .position(|s| matches!(s, StripSlot::Tab { id, .. } if *id == drag_id))
            else {
                return false;
            };
            let pinned = state.tab_groups.is_pinned(drag_id);
            let cur_gid = match &slots[cur_idx] {
                StripSlot::Tab { group_id, .. } => group_id.as_deref(),
                StripSlot::GroupChip { .. } => None,
            };
            let cur_rect = slot_rects[cur_idx];
            let drag_w = cur_rect.width();
            let raw_left = bd.pointer_x - bd.grab_offset_x;
            let drag_left = raw_left.clamp(row.left(), (row.right() - drag_w).max(row.left()));
            let drag_center_x = drag_left + drag_w * 0.5;

            // Check moving right
            if let Some(next_slot) = slots.get(cur_idx + 1) {
                let next_rect = slot_rects[cur_idx + 1];
                match next_slot {
                    StripSlot::Tab {
                        id: next_id,
                        group_id: next_gid,
                        ..
                    } if pinned == state.tab_groups.is_pinned(next_id)
                        && drag_center_x > next_rect.center().x => {
                        let new_visual = move_in_list(entries, count, drag_id, next_id, true);
                        let target_group = next_gid.as_deref().map(|gid| {
                            let idx = member_pos_without(state, gid, next_id, drag_id) + 1;
                            (gid, idx)
                        });
                        state.reorder_tab(drag_id, new_visual, target_group);
                        return true;
                    }
                    StripSlot::GroupChip {
                        group_id: next_gid,
                        members,
                        collapsed,
                        ..
                    } if !pinned => {
                        if !*collapsed && drag_center_x > next_rect.center().x {
                            let new_visual = members.first().map_or_else(
                                || flatten_strip(entries, count, None),
                                |first| move_in_list(entries, count, drag_id, first, false),
                            );
                            state.reorder_tab(drag_id, new_visual, Some((next_gid.as_str(), 0)));
                            return true;
                        }
                        if *collapsed
                            && !hovering_collapsed
                            && drag_center_x > next_rect.right()
                            && let Some(last) = members.last()
                        {
                            let new_visual = move_in_list(entries, count, drag_id, last, true);
                            state.reorder_tab(drag_id, new_visual, None);
                            return true;
                        }
                    }
                    _ => {}
                }
            } else if cur_gid.is_some() && raw_left + drag_w > cur_rect.right() + 18.0 {
                // Pulled a grouped tab past the right edge of the strip to leave its group.
                state.reorder_tab(drag_id, flatten_strip(entries, count, None), None);
                return true;
            }

            // Check moving left
            if let Some(prev_idx) = cur_idx.checked_sub(1) {
                let prev_rect = slot_rects[prev_idx];
                match &slots[prev_idx] {
                    StripSlot::Tab {
                        id: prev_id,
                        group_id: prev_gid,
                        ..
                    } if pinned == state.tab_groups.is_pinned(prev_id)
                        && drag_center_x < prev_rect.center().x => {
                        let new_visual = move_in_list(entries, count, drag_id, prev_id, false);
                        let target_group = prev_gid.as_deref().map(|gid| {
                            let idx = member_pos_without(state, gid, prev_id, drag_id);
                            (gid, idx)
                        });
                        state.reorder_tab(drag_id, new_visual, target_group);
                        return true;
                    }
                    StripSlot::GroupChip {
                        members,
                        collapsed,
                        ..
                    } if !pinned => {
                        if !*collapsed && drag_center_x < prev_rect.center().x {
                            let anchor = members.iter().find(|m| m.as_str() != drag_id);
                            let new_visual = anchor.map_or_else(
                                || flatten_strip(entries, count, None),
                                |a| move_in_list(entries, count, drag_id, a, false),
                            );
                            state.reorder_tab(drag_id, new_visual, None);
                            return true;
                        }
                        if *collapsed
                            && !hovering_collapsed
                            && drag_center_x < prev_rect.left()
                            && let Some(first) = members.first()
                        {
                            let new_visual = move_in_list(entries, count, drag_id, first, false);
                            state.reorder_tab(drag_id, new_visual, None);
                            return true;
                        }
                    }
                    _ => {}
                }
            }
            false
        }
        DragSource::Group { group_id: drag_gid } => {
            // Compute each StripEntry's bounding horizontal span in slot_rects.
            let mut spans: Vec<(f32, f32)> = Vec::with_capacity(entries.len());
            let mut slot_i = 0usize;
            for entry in entries {
                match entry {
                    StripEntry::Tab(_) => {
                        let r = slot_rects.get(slot_i).copied().unwrap_or(Rect::NOTHING);
                        spans.push((r.left(), r.right()));
                        slot_i += 1;
                    }
                    StripEntry::Group { members, .. } => {
                        let collapsed = matches!(slots.get(slot_i), Some(StripSlot::GroupChip { collapsed: true, .. }));
                        let count = if collapsed { 1 } else { 1 + members.len() };
                        let first = slot_rects.get(slot_i).copied().unwrap_or(Rect::NOTHING);
                        let last = slot_rects
                            .get(slot_i + count.saturating_sub(1))
                            .copied()
                            .unwrap_or(first);
                        spans.push((first.left(), last.right()));
                        slot_i += count;
                    }
                }
            }
            let Some(e_idx) = entries
                .iter()
                .position(|e| matches!(e, StripEntry::Group { group_id, .. } if group_id == drag_gid))
            else {
                return false;
            };
            let swap_with = if e_idx + 1 < spans.len()
                && bd.pointer_x > (spans[e_idx + 1].0 + spans[e_idx + 1].1) * 0.5
            {
                Some(e_idx + 1)
            } else if e_idx > 0
                && bd.pointer_x < (spans[e_idx - 1].0 + spans[e_idx - 1].1) * 0.5
            {
                Some(e_idx - 1)
            } else {
                None
            };
            if let Some(other) = swap_with
                && !matches!(&entries[other], StripEntry::Tab(id) if state.tab_groups.is_pinned(id))
            {
                state.set_workspace_tab_order(flatten_strip(entries, count, Some((e_idx, other))));
                return true;
            }
            false
        }
        DragSource::SplitPane { .. } | DragSource::Content { .. } => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_vertical_bar_reorder(
    state: &mut AppState,
    rd: &VerticalTabDrag,
    entries: &[StripEntry],
    count: usize,
    slots: &[StripSlot<'_>],
    slot_rects: &[Rect],
    view: Rect,
    hovering_collapsed: bool,
) -> bool {
    if slots.len() != slot_rects.len() {
        return false;
    }
    match &rd.source {
        DragSource::Tab { id: drag_id } => {
            let Some(cur_idx) = slots
                .iter()
                .position(|s| matches!(s, StripSlot::Tab { id, .. } if *id == drag_id))
            else {
                return false;
            };
            let pinned = state.tab_groups.is_pinned(drag_id);
            let cur_gid = match &slots[cur_idx] {
                StripSlot::Tab { group_id, .. } => group_id.as_deref(),
                StripSlot::GroupChip { .. } => None,
            };
            let cur_rect = slot_rects[cur_idx];
            let drag_h = cur_rect.height();
            let raw_top = rd.pointer_y - rd.grab_offset_y;
            let drag_top = raw_top.clamp(view.top(), (view.bottom() - drag_h).max(view.top()));
            let drag_center_y = drag_top + drag_h * 0.5;

            // Check moving down
            if let Some(next_slot) = slots.get(cur_idx + 1) {
                let next_rect = slot_rects[cur_idx + 1];
                match next_slot {
                    StripSlot::Tab {
                        id: next_id,
                        group_id: next_gid,
                        ..
                    } if pinned == state.tab_groups.is_pinned(next_id)
                        && drag_center_y > next_rect.center().y => {
                        let new_visual = move_in_list(entries, count, drag_id, next_id, true);
                        let target_group = next_gid.as_deref().map(|gid| {
                            let idx = member_pos_without(state, gid, next_id, drag_id) + 1;
                            (gid, idx)
                        });
                        state.reorder_tab(drag_id, new_visual, target_group);
                        return true;
                    }
                    StripSlot::GroupChip {
                        group_id: next_gid,
                        members,
                        collapsed,
                        ..
                    } if !pinned => {
                        if !*collapsed && drag_center_y > next_rect.center().y {
                            let new_visual = members.first().map_or_else(
                                || flatten_strip(entries, count, None),
                                |first| move_in_list(entries, count, drag_id, first, false),
                            );
                            state.reorder_tab(drag_id, new_visual, Some((next_gid.as_str(), 0)));
                            return true;
                        }
                        if *collapsed
                            && !hovering_collapsed
                            && drag_center_y > next_rect.bottom()
                            && let Some(last) = members.last()
                        {
                            let new_visual = move_in_list(entries, count, drag_id, last, true);
                            state.reorder_tab(drag_id, new_visual, None);
                            return true;
                        }
                    }
                    _ => {}
                }
            } else if cur_gid.is_some() && raw_top + drag_h > cur_rect.bottom() + 18.0 {
                state.reorder_tab(drag_id, flatten_strip(entries, count, None), None);
                return true;
            }

            // Check moving up
            if let Some(prev_idx) = cur_idx.checked_sub(1) {
                let prev_rect = slot_rects[prev_idx];
                match &slots[prev_idx] {
                    StripSlot::Tab {
                        id: prev_id,
                        group_id: prev_gid,
                        ..
                    } if pinned == state.tab_groups.is_pinned(prev_id)
                        && drag_center_y < prev_rect.center().y => {
                        let new_visual = move_in_list(entries, count, drag_id, prev_id, false);
                        let target_group = prev_gid.as_deref().map(|gid| {
                            let idx = member_pos_without(state, gid, prev_id, drag_id);
                            (gid, idx)
                        });
                        state.reorder_tab(drag_id, new_visual, target_group);
                        return true;
                    }
                    StripSlot::GroupChip {
                        members,
                        collapsed,
                        ..
                    } if !pinned => {
                        if !*collapsed && drag_center_y < prev_rect.center().y {
                            let anchor = members.iter().find(|m| m.as_str() != drag_id);
                            let new_visual = anchor.map_or_else(
                                || flatten_strip(entries, count, None),
                                |a| move_in_list(entries, count, drag_id, a, false),
                            );
                            state.reorder_tab(drag_id, new_visual, None);
                            return true;
                        }
                        if *collapsed
                            && !hovering_collapsed
                            && drag_center_y < prev_rect.top()
                            && let Some(first) = members.first()
                        {
                            let new_visual = move_in_list(entries, count, drag_id, first, false);
                            state.reorder_tab(drag_id, new_visual, None);
                            return true;
                        }
                    }
                    _ => {}
                }
            }
            false
        }
        DragSource::Group { group_id: drag_gid } => {
            let mut spans: Vec<(f32, f32)> = Vec::with_capacity(entries.len());
            let mut slot_i = 0usize;
            for entry in entries {
                match entry {
                    StripEntry::Tab(_) => {
                        let r = slot_rects.get(slot_i).copied().unwrap_or(Rect::NOTHING);
                        spans.push((r.top(), r.bottom()));
                        slot_i += 1;
                    }
                    StripEntry::Group { members, .. } => {
                        let collapsed = matches!(slots.get(slot_i), Some(StripSlot::GroupChip { collapsed: true, .. }));
                        let count = if collapsed { 1 } else { 1 + members.len() };
                        let first = slot_rects.get(slot_i).copied().unwrap_or(Rect::NOTHING);
                        let last = slot_rects
                            .get(slot_i + count.saturating_sub(1))
                            .copied()
                            .unwrap_or(first);
                        spans.push((first.top(), last.bottom()));
                        slot_i += count;
                    }
                }
            }
            let Some(e_idx) = entries
                .iter()
                .position(|e| matches!(e, StripEntry::Group { group_id, .. } if group_id == drag_gid))
            else {
                return false;
            };
            let swap_with = if e_idx + 1 < spans.len()
                && rd.pointer_y > (spans[e_idx + 1].0 + spans[e_idx + 1].1) * 0.5
            {
                Some(e_idx + 1)
            } else if e_idx > 0
                && rd.pointer_y < (spans[e_idx - 1].0 + spans[e_idx - 1].1) * 0.5
            {
                Some(e_idx - 1)
            } else {
                None
            };
            if let Some(other) = swap_with
                && !matches!(&entries[other], StripEntry::Tab(id) if state.tab_groups.is_pinned(id))
            {
                state.set_workspace_tab_order(flatten_strip(entries, count, Some((e_idx, other))));
                return true;
            }
            false
        }
        DragSource::SplitPane { .. } | DragSource::Content { .. } => false,
    }
}

#[derive(Clone, Debug, Default)]
struct TabHoverPreviewState {
    tab_id: Option<String>,
    since: f64,
    last_shown_at: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SnippetTone {
    Normal,
    Running,
    Warning,
    Danger,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TabSnippet {
    prefix: Option<String>,
    body: Vec<InlineSpan>,
    tone: SnippetTone,
}

pub fn clean_snippet(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars + 4));
    let mut prev_space = true;
    let mut count = 0usize;
    // The marks of headings go, but not the one of "#42".
    let lines = raw.split_inclusive('\n').map(|line| {
        let text = line.trim_start_matches('#');
        if text.starts_with(' ') { text } else { line }
    });
    for ch in lines.flat_map(str::chars).filter(|ch| *ch != '`') {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
                count += 1;
            }
        } else {
            out.push(ch);
            prev_space = false;
            count += 1;
        }
        if count >= max_chars {
            let trimmed = out.trim_end();
            out.truncate(trimmed.len());
            out.push('…');
            return out;
        }
    }
    out.trim().to_owned()
}

/// The start of an agent's message on one line, with its inline styles.
pub fn message_snippet(md: &CachedMarkdown, max_chars: usize) -> Vec<InlineSpan> {
    let spans = md.preview_spans(max_chars);
    if !spans.is_empty() {
        return spans;
    }
    // Only code, a table or an image.
    let text = clean_snippet(&md.source, max_chars);
    if text.is_empty() { Vec::new() } else { vec![InlineSpan::Text(text)] }
}

fn latest_tab_snippet(state: &AppState, id: &str) -> Option<TabSnippet> {
    let plain = |text: String| if text.is_empty() { Vec::new() } else { vec![InlineSpan::Text(text)] };
    if let Some(entry) = state.agents.get(id)
        && let Some(perms) = entry.snapshot.pending_permissions.as_ref()
        && let Some(perm) = perms.first()
    {
        let label = perm
            .title
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| perm.description.as_deref().filter(|s| !s.trim().is_empty()))
            .unwrap_or(&perm.name);
        return Some(TabSnippet {
            prefix: Some("Needs approval".to_owned()),
            body: plain(clean_snippet(label, 140)),
            tone: SnippetTone::Warning,
        });
    }
    let is_running = state.agents.get(id).is_some_and(|e| e.snapshot.is_running());
    let tl = state.timelines.get(id)?;
    let mut fallback_user: Option<TabSnippet> = None;
    for (offset, row) in tl.rows.iter().rev().take(16).enumerate() {
        match &row.kind {
            TimelineRowKind::ToolCall {
                name,
                status,
                summary,
                ..
            } if is_running && crate::core_services::activity_presentation().is_active(status) => {
                let body = if summary.trim().is_empty() {
                    name.clone()
                } else {
                    clean_snippet(summary, 140)
                };
                return Some(TabSnippet {
                    prefix: Some(format!("Running {name}")),
                    body: plain(body),
                    tone: SnippetTone::Running,
                });
            }
            TimelineRowKind::Error { message } if offset < 2 && !message.trim().is_empty() => {
                return Some(TabSnippet {
                    prefix: Some("Error".to_owned()),
                    body: plain(clean_snippet(message, 150)),
                    tone: SnippetTone::Danger,
                });
            }
            TimelineRowKind::Assistant { md, .. } => {
                let body = message_snippet(md, 170);
                if !body.is_empty() {
                    return Some(TabSnippet {
                        prefix: None,
                        body,
                        tone: SnippetTone::Normal,
                    });
                }
            }
            TimelineRowKind::User { text, .. } if fallback_user.is_none() => {
                let cleaned = clean_snippet(text, 150);
                if !cleaned.is_empty() {
                    fallback_user = Some(TabSnippet {
                        prefix: Some("You".to_owned()),
                        body: plain(cleaned),
                        tone: SnippetTone::Normal,
                    });
                }
            }
            _ => {}
        }
    }
    fallback_user
}

fn tab_context_use(usage: &AgentUsage) -> Option<(u64, u64)> {
    let most = usage.context_window_max_tokens.filter(|m| *m > 0)?;
    Some((usage.context_window_used_tokens?.min(most), most))
}

fn status_badge_text(status: AgentStatus) -> Option<&'static str> {
    match status {
        AgentStatus::Running => Some("Running"),
        AgentStatus::NeedsInput => Some("Needs input"),
        AgentStatus::Unread => Some("Unread"),
        AgentStatus::Failed => Some("Failed"),
        AgentStatus::RateLimited => Some("Rate limited"),
        AgentStatus::Idle => None,
    }
}

fn update_and_paint_tab_preview(
    ctx: &egui::Context,
    state: &mut AppState,
    p: &Palette,
    hovered: Option<(String, Rect)>,
    vertical: bool,
) {
    const HOVER_DELAY: f64 = 0.28;
    const HOVER_GRACE: f64 = 0.25;

    let hovering = !tab_drag::is_active(ctx) && !egui::Popup::is_any_open(ctx);
    let hovered = hovered.filter(|_| hovering);
    state.prefetch_hovered_tab(ctx, hovered.as_ref().map(|(id, _)| id.as_str()));

    let mem_id = Id::unique("hexu_ui_tab_hover_preview");
    let mut hover = ctx
        .data(|d| d.get_temp::<TabHoverPreviewState>(mem_id))
        .unwrap_or_default();

    let Some((tab_id, anchor)) = hovered else {
        hover.tab_id = None;
        ctx.data_mut(|d| d.insert_temp(mem_id, hover));
        return;
    };

    let now = ctx.input(|i| i.time);
    if hover.tab_id.as_deref() != Some(tab_id.as_str()) {
        hover.tab_id = Some(tab_id.clone());
        hover.since = now;
    }
    let recently_shown = hover.last_shown_at > 0.0 && (now - hover.last_shown_at) <= HOVER_GRACE;
    let elapsed = now - hover.since;
    if recently_shown || elapsed >= HOVER_DELAY {
        hover.last_shown_at = now;
        ctx.data_mut(|d| d.insert_temp(mem_id, hover));
        paint_tab_preview_card(ctx, state, p, &tab_id, anchor, vertical);
    } else {
        ctx.data_mut(|d| d.insert_temp(mem_id, hover));
        let wait = (HOVER_DELAY - elapsed).clamp(0.016, HOVER_DELAY);
        ctx.request_repaint_after(Duration::from_secs_f64(wait));
    }
}

fn paint_tab_preview_card(
    ctx: &egui::Context,
    state: &AppState,
    p: &Palette,
    tab_id: &str,
    anchor: Rect,
    vertical: bool,
) {
    let Some(entry) = state.agents.get(tab_id) else {
        return;
    };

    let screen = ctx.viewport_rect().shrink(8.0);
    let card_w = ui_row(304.0).min(screen.width().max(160.0));
    const PAD: f32 = 12.0;
    let inner_w = card_w - PAD * 2.0;
    let layer = LayerId::new(Order::Tooltip, Id::unique("hexu_ui_tab_preview_card"));
    let painter = ctx.layer_painter(layer);
    crate::pane::stays_live();

    let status = entry.snapshot.agent_status();
    if matches!(status, AgentStatus::Running | AgentStatus::NeedsInput) {
        crate::render_cache::mark_dynamic_animation();
    }
    let group_color = state
        .tab_groups
        .group_of(tab_id)
        .map(|g| g.color.color(p.dark));
    let in_split = state.is_split() && state.split_visible_agents().iter().any(|id| id == tab_id);
    let in_broadcast = state.broadcast.is_targeted(tab_id);

    // Status pill or relative time on top-right
    let quiet_secs = (status == AgentStatus::Running)
        .then(|| state.agent_quiet_secs(tab_id, state.frame_now_secs))
        .flatten()
        .filter(|&secs| secs >= crate::state::QUIET_WORKING_THRESHOLD_SECS);
    let status_badge = if let Some(secs) = quiet_secs {
        Some((
            format!("Quiet {}", crate::display::format_duration_secs((secs / 60) * 60)),
            p.dot_warning,
        ))
    } else {
        status_badge_text(status).map(|label| (label.to_owned(), dot_color(p, status)))
    };
    let updated_rel = entry
        .updated_secs
        .map(|secs| relative_time(secs, state.frame_now_secs))
        .filter(|s| !s.is_empty());
    let right_tag_w = if let Some((ref label, _)) = status_badge {
        (cached_no_wrap_galley(&painter, label, ui_font(Weight::Medium, 10.5), p.foreground)
            .size()
            .x
            + 16.0)
            .min(inner_w * 0.55)
    } else if let Some(ref rel) = updated_rel {
        cached_no_wrap_galley(&painter, rel, ui_font(Weight::Regular, 11.0), p.foreground_extra_muted)
            .size()
            .x
            + 6.0
    } else {
        0.0
    };

    // Wrapped title (up to 2 lines)
    let title_w = (inner_w - 22.0 - right_tag_w - 6.0).max(80.0);
    let mut title_job = egui::text::LayoutJob::simple(
        entry.snapshot.display_title().to_owned(),
        ui_font(Weight::Medium, 13.0),
        p.foreground,
        title_w,
    );
    title_job.wrap.max_rows = 2;
    let title_galley = painter.layout_job(title_job);

    // Metadata line: provider · model · folder
    let prov = provider_name(&state.providers, &entry.snapshot.provider);
    let mut meta_parts: Vec<String> = vec![prov];
    if let Some(model_id) = entry.snapshot.model.as_deref()
        && !model_id.is_empty()
    {
        let m = model_name(&state.providers, &entry.snapshot.provider, model_id);
        if !m.is_empty() {
            meta_parts.push(m.into_owned());
        }
    }
    if !entry.snapshot.cwd.is_empty()
        && let Some(leaf) = std::path::Path::new(&entry.snapshot.cwd)
            .file_name()
            .and_then(|s| s.to_str())
        && !leaf.is_empty()
    {
        meta_parts.push(leaf.to_owned());
    }
    let meta_text = meta_parts.join(" · ");
    let mut extra_tags = Vec::new();
    if let Some(secs) = quiet_secs {
        extra_tags.push((
            format!(
                "No activity for {} · inspect or Stop",
                crate::display::format_duration_secs((secs / 60) * 60)
            ),
            p.dot_warning,
        ));
    }
    let background = entry.snapshot.background_tasks();
    if background > 0 {
        let label = format!("{} running", plural(background, "background task"));
        extra_tags.push((label, p.dot_running));
    }
    if in_split {
        extra_tags.push(("Split".to_owned(), p.border_accent));
    }
    if in_broadcast {
        extra_tags.push(("Multi-send".to_owned(), p.accent_bright));
    }

    // Context usage
    let context = entry
        .snapshot
        .last_usage
        .as_ref()
        .and_then(tab_context_use);

    // Live snippet
    let prefix_h = ui_row(15.0);
    let snippet = latest_tab_snippet(state, tab_id);
    let snippet_layout = snippet.as_ref().map(|snip| {
        let mut body_job = preview_job(&snip.body, ui_px(11.5), p.foreground_muted);
        body_job.wrap.max_width = inner_w - 16.0;
        body_job.wrap.max_rows = 3;
        let body_galley = painter.layout_job(body_job);
        let box_h = 12.0 + if snip.prefix.is_some() { prefix_h } else { 0.0 } + body_galley.size().y;
        (snip, body_galley, box_h)
    });

    // Todos summary
    let todos_summary = latest_todos(state, tab_id).map(|items| {
        let done = items.iter().filter(|t| t.is_done()).count();
        (done, items.len())
    });

    // Wrap extra tags into rows that fit within `inner_w` so pills never overflow the card border.
    let tag_h = ui_row(16.0);
    let tag_step = tag_h + 4.0;
    let mut tag_rows: Vec<Vec<(String, Color32, f32)>> = Vec::new();
    for (tag, color) in extra_tags {
        let g = cached_no_wrap_galley(&painter, &tag, ui_font(Weight::Medium, 10.5), color);
        let tw = (g.size().x + 10.0).min(inner_w);
        let fits_current = tag_rows.last().is_some_and(|row| {
            let used: f32 = row.iter().map(|(_, _, w)| *w + 5.0).sum();
            used + tw <= inner_w
        });
        if fits_current {
            tag_rows.last_mut().unwrap().push((tag, color, tw));
        } else {
            tag_rows.push(vec![(tag, color, tw)]);
        }
    }

    // Total dynamic card height
    let meta_h = ui_row(16.0);
    let badge_h = ui_row(18.0);
    let ctx_label_h = ui_row(13.0);
    let todo_h = ui_row(14.0);
    let footer_h = ui_row(18.0);
    let header_h = title_galley.size().y.max(badge_h);
    let mut card_h = PAD + header_h + 6.0 + meta_h;
    if !tag_rows.is_empty() {
        card_h += tag_rows.len() as f32 * tag_step + 2.0;
    }
    if context.is_some() {
        card_h += 6.0 + ctx_label_h + 5.0;
    }
    if let Some((_, _, box_h)) = &snippet_layout {
        card_h += 8.0 + *box_h;
    }
    if todos_summary.is_some() {
        card_h += 6.0 + todo_h;
    }
    card_h += 8.0 + footer_h + 4.0;

    let desired = if vertical {
        let x = (anchor.right() + 8.0).min(screen.right() - card_w).max(screen.left());
        let y = anchor.top().clamp(screen.top(), (screen.bottom() - card_h).max(screen.top()));
        Rect::from_min_size(Pos2::new(x, y), Vec2::new(card_w, card_h))
    } else {
        let x = anchor.left().clamp(screen.left(), (screen.right() - card_w).max(screen.left()));
        let y = (anchor.bottom() + 6.0).min((screen.bottom() - card_h).max(screen.top()));
        Rect::from_min_size(Pos2::new(x, y), Vec2::new(card_w, card_h))
    };
    let card = motion::settle(
        Id::unique("hexu_ui_tab_preview_rect"),
        Id::unique(("tab_preview_target", tab_id)).value(),
        desired,
    );

    // Shadow & surface
    let classic = p.win2k || p.macos9 || p.nextstep;
    let card_radius = if classic {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(10)
    };
    painter.add(ctx.global_style().visuals.popup_shadow.as_shape(card, card_radius));
    painter.rect_filled(card, card_radius, p.surface1);
    let border_color = group_color
        .map(|c| c.gamma_multiply(0.55))
        .unwrap_or(p.border_accent);
    painter.rect_stroke(
        card,
        card_radius,
        Stroke::new(1.0, border_color),
        StrokeKind::Inside,
    );
    if let Some(gc) = group_color {
        let accent_bar = Rect::from_min_max(
            Pos2::new(card.left() + 10.0, card.top()),
            Pos2::new(card.right() - 10.0, card.top() + 2.5),
        );
        let accent_radius = if classic { CornerRadius::ZERO } else { CornerRadius::same(2) };
        painter.rect_filled(accent_bar, accent_radius, gc.gamma_multiply(0.9));
    }

    let mut y = card.top() + PAD;
    let x0 = card.left() + PAD;
    let x1 = card.right() - PAD;

    // 1. Header: mark + wrapped title + status pill / relative time
    let mark_pos = Pos2::new(x0 + 7.0, y + 8.5);
    if status != AgentStatus::Idle {
        paint_status_indicator(&painter, mark_pos, status, p, state.anim_time());
    } else {
        let icon = if state.subagents.owner(tab_id).is_some() {
            Icon::Bot
        } else {
            Icon::for_provider(&entry.snapshot.provider)
        };
        paint_icon_at(ctx, &painter, icon, mark_pos, 14.0, p.foreground_muted);
    }
    painter.galley(Pos2::new(x0 + 21.0, y), title_galley, p.foreground);
    if let Some((label, color)) = status_badge {
        let fill = color.gamma_multiply(0.16);
        let ink = p.status_text(color, p.surface1.blend(fill));
        let g = cached_no_wrap_galley(&painter, &label, ui_font(Weight::Medium, 10.5), ink);
        let bw = (g.size().x + 12.0).min(inner_w * 0.55);
        let badge = Rect::from_min_size(Pos2::new(x1 - bw, y), Vec2::new(bw, badge_h));
        let badge_radius = if classic { CornerRadius::ZERO } else { CornerRadius::same(9) };
        painter.rect_filled(badge, badge_radius, fill);
        painter.rect_stroke(
            badge,
            badge_radius,
            Stroke::new(1.0, color.gamma_multiply(0.45)),
            StrokeKind::Inside,
        );
        if g.size().x <= bw - 12.0 {
            painter.galley(
                Pos2::new(
                    (badge.center().x - g.size().x * 0.5).round(),
                    (badge.center().y - g.size().y * 0.5).round(),
                ),
                g,
                ink,
            );
        } else {
            paint_truncated_text(
                &painter,
                badge.left() + 6.0,
                badge.center().y,
                (bw - 12.0).max(0.0),
                &label,
                ui_font(Weight::Medium, 10.5),
                ink,
            );
        }
    } else if let Some(rel) = updated_rel {
        painter.text(
            Pos2::new(x1, y + 8.5),
            Align2::RIGHT_CENTER,
            rel,
            ui_font(Weight::Regular, 11.0),
            p.foreground_extra_muted,
        );
    }
    y += header_h + 6.0;

    // 2. Metadata row
    paint_truncated_text(
        &painter,
        x0,
        y + meta_h * 0.5,
        inner_w,
        &meta_text,
        ui_font(Weight::Regular, 11.5),
        p.foreground_muted,
    );
    y += meta_h;

    // Optional Split / Multi-send pills (wrapped cleanly inside card bounds)
    if !tag_rows.is_empty() {
        let tag_radius = if classic { CornerRadius::ZERO } else { CornerRadius::same(4) };
        y += 4.0;
        for (row_idx, row) in tag_rows.into_iter().enumerate() {
            if row_idx > 0 {
                y += 4.0;
            }
            let mut tx = x0;
            for (tag, color, tw) in row {
                let fill = color.gamma_multiply(0.14);
                let ink = p.status_text(color, p.surface1.blend(fill));
                let pill = Rect::from_min_size(Pos2::new(tx, y), Vec2::new(tw, tag_h));
                painter.rect_filled(pill, tag_radius, fill);
                painter.rect_stroke(
                    pill,
                    tag_radius,
                    Stroke::new(1.0, color.gamma_multiply(0.4)),
                    StrokeKind::Inside,
                );
                paint_truncated_text(
                    &painter,
                    pill.left() + 5.0,
                    pill.center().y,
                    (tw - 10.0).max(0.0),
                    &tag,
                    ui_font(Weight::Medium, 10.5),
                    ink,
                );
                tx += tw + 5.0;
            }
            y += tag_h;
        }
        y += 2.0;
    }

    // 3. Context window meter
    if let Some((used, most)) = context {
        y += 6.0;
        let share = (used as f32 / most as f32).clamp(0.0, 1.0);
        let full = compaction::fullness(&entry.snapshot).unwrap_or(share);
        let fill_color = usage_tone(f64::from(full) * 100.0)
            .map_or(p.meter(), |tone| tone.fill(p));
        let tokens = |n: u64| format_compact_count(usize::try_from(n).unwrap_or(usize::MAX));
        let label = format!("{}% · {} / {}", (share * 100.0).round() as u32, tokens(used), tokens(most));
        let label_cy = y + ctx_label_h * 0.5;
        let val_g = cached_no_wrap_galley(&painter, &label, ui_font(Weight::Regular, 10.5), p.foreground_muted);
        let left_room = (inner_w - val_g.size().x - 8.0).max(0.0);
        if left_room >= 28.0 {
            paint_truncated_text(
                &painter,
                x0,
                label_cy,
                left_room,
                "Context",
                ui_font(Weight::Medium, 10.5),
                p.foreground_extra_muted,
            );
            painter.galley(
                Pos2::new(x1 - val_g.size().x, row_galley_top(&painter, label_cy, &val_g)),
                val_g,
                p.foreground_muted,
            );
        } else {
            paint_truncated_text(
                &painter,
                x0,
                label_cy,
                inner_w,
                &label,
                ui_font(Weight::Regular, 10.5),
                p.foreground_muted,
            );
        }
        let bar = Rect::from_min_size(Pos2::new(x0, y + ctx_label_h), Vec2::new(inner_w, 4.0));
        let bar_radius = if classic { CornerRadius::ZERO } else { CornerRadius::same(2) };
        painter.rect_filled(bar, bar_radius, p.surface0);
        if share > 0.0 {
            let filled = bar.with_max_x(bar.left() + (bar.width() * share).max(4.0));
            painter.rect_filled(filled, bar_radius, fill_color);
        }
        if let Some(at) = compaction::mark(&entry.snapshot) {
            paint_meter_mark(&painter, p, bar, at);
        }
        y += ctx_label_h + 5.0;
    }

    // 4. Live conversation / tool / approval snippet
    if let Some((snip, body_galley, box_h)) = snippet_layout {
        y += 8.0;
        let box_rect = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(inner_w, box_h));
        let box_radius = if classic { CornerRadius::ZERO } else { CornerRadius::same(6) };
        let (box_fill, box_stroke, prefix_color) = match snip.tone {
            SnippetTone::Normal => (p.surface0, p.border, p.foreground_muted),
            SnippetTone::Running => (
                p.dot_running.gamma_multiply(0.10),
                p.dot_running.gamma_multiply(0.45),
                p.dot_running,
            ),
            SnippetTone::Warning => (
                p.dot_warning.gamma_multiply(0.12),
                p.dot_warning.gamma_multiply(0.50),
                p.dot_warning,
            ),
            SnippetTone::Danger => (
                p.dot_danger.gamma_multiply(0.12),
                p.dot_danger.gamma_multiply(0.50),
                p.dot_danger,
            ),
        };
        painter.rect_filled(box_rect, box_radius, box_fill);
        painter.rect_stroke(
            box_rect,
            box_radius,
            Stroke::new(1.0, box_stroke),
            StrokeKind::Inside,
        );
        let mut sy = box_rect.top() + 6.0;
        if let Some(ref prefix) = snip.prefix {
            let prefix_ink = if snip.tone == SnippetTone::Normal {
                prefix_color
            } else {
                p.status_text(prefix_color, p.surface1.blend(box_fill))
            };
            paint_truncated_text(
                &painter,
                box_rect.left() + 8.0,
                sy + prefix_h * 0.4,
                box_rect.width() - 16.0,
                prefix,
                ui_font(Weight::Medium, 10.5),
                prefix_ink,
            );
            sy += prefix_h;
        }
        painter.galley(Pos2::new(box_rect.left() + 8.0, sy), body_galley, p.foreground_muted);
        y += box_h;
    }

    // 5. Todo progress
    if let Some((done, total)) = todos_summary {
        y += 6.0;
        let label = format!("Tasks: {done}/{total} done");
        paint_truncated_text(
            &painter,
            x0,
            y + todo_h * 0.5,
            inner_w,
            &label,
            ui_font(Weight::Medium, 10.5),
            p.foreground_muted,
        );
        y += todo_h;
    }

    // 6. Footer hint
    y += 8.0;
    painter.hline(x0..=x1, y, Stroke::new(1.0, p.border.gamma_multiply(0.6)));
    let hint = if vertical {
        "Drag right to split · Middle-click to close"
    } else {
        "Drag down to split · Middle-click to close"
    };
    paint_truncated_text(
        &painter,
        x0,
        y + footer_h * 0.5 + 2.0,
        inner_w,
        hint,
        ui_font(Weight::Regular, 10.5),
        p.foreground_extra_muted,
    );
}

fn apply_action(ui: &Ui, state: &mut AppState, action: Option<Action>) {
    match action {
        Some(Action::ExportTranscript(id)) => crate::transcript_export::start(state, ui.ctx(), id),
        Some(Action::Archive(id)) => {
            state.ask_to_archive_agent(id);
            state.sidebar_tree.mark_dirty();
        }
        Some(Action::CloseOthers(id)) => state.close_other_tabs(&id),
        Some(Action::CloseRight(id)) => state.close_tabs_to_right(&id),
        Some(Action::CloseLeft(id)) => state.close_tabs_to_left(&id),
        Some(Action::Reload(agent_id)) => {
            if state.ask_or_warn(Ask::ReloadAgent { agent_id }, "Agent not reloaded") {
                state.show_toast(Toast::working("Reloading the agent"));
            }
        }
        Some(Action::CopyResumeCommand(command)) => {
            crate::clipboard::write_clipboard_text(ui.ctx(), &command);
            state.show_toast(Toast::done("Copied resume command"));
        }
        Some(Action::Close(id)) => state.ask_to_close_tab(&id),
        Some(Action::Select(id)) => state.select_agent(id),
        Some(Action::Rename(target, name)) => state.rename(target, name),
        Some(Action::TogglePin(id)) => {
            state.tab_groups.toggle_pin(&id);
            if state.tab_groups.is_pinned(&id) {
                ui.data_mut(|data| data.insert_temp(Id::unique("reveal_pinned_tab"), id));
            }
            ui.ctx().request_repaint();
        }
        Some(Action::CopyDirectory(dir)) => {
            crate::clipboard::write_clipboard_text(ui.ctx(), &dir);
            state.show_toast(Toast::done("Copied path"));
        }
        Some(Action::CopyId(id)) => {
            crate::clipboard::write_clipboard_text(ui.ctx(), &id);
            state.show_toast(Toast::done("Copied ID"));
        }
        Some(Action::SplitWith(id, axis)) => {
            state.split_content_tab(PaneContent::agent(id), axis);
        }
        Some(Action::OpenInSplit(id)) => {
            state.open_content_in_split(PaneContent::agent(id), SplitAxis::Horizontal);
        }
        Some(Action::MoveToPane(id, pane_id)) => {
            state.set_split_pane_content(pane_id, PaneContent::agent(id));
        }
        Some(Action::CloseSplitPane(pane_id)) => {
            state.close_split_pane(pane_id);
        }
        Some(Action::ShowOnly(id)) => {
            state.unsplit_all(Some(id));
        }
        Some(Action::ToggleBroadcast(id)) => {
            state.toggle_broadcast_target(&id);
        }
        Some(Action::NewGroup(id)) => {
            let gid = state.create_tab_group(Some(id), None);
            let name = state
                .tab_groups
                .get(&gid)
                .map(|g| g.name.clone())
                .unwrap_or_default();
            state.show_toast(Toast::done(format!("Added to {name}")).detail(RENAME_GROUP));
        }
        Some(Action::AddToGroup(id, gid)) => {
            state.add_tab_to_group(&id, &gid);
        }
        Some(Action::RemoveFromGroup(id)) => {
            state.remove_tab_from_group(&id);
        }
        Some(Action::ToggleGroupCollapsed(gid)) => {
            state.toggle_tab_group_collapsed(&gid);
        }
        Some(Action::RenameGroup(gid, name)) => {
            state.rename_tab_group(&gid, name);
        }
        Some(Action::SetGroupColor(gid, color)) => {
            state.set_tab_group_color(&gid, color);
        }
        Some(Action::SplitGroupPreset(gid, preset)) => {
            let members = state
                .tab_groups
                .get(&gid)
                .map(|g| g.members.clone())
                .unwrap_or_default();
            state.apply_split_preset(members, preset);
        }
        Some(Action::BroadcastGroup(gid)) => {
            state.broadcast_to_group(&gid);
        }
        Some(Action::Ungroup(gid)) => {
            state.ungroup_tabs(&gid);
        }
        Some(Action::CloseGroup(gid)) => {
            state.close_tab_group(&gid);
        }
        None => {}
    }
}

/// Only four pips fit. Once all four need input no later member can change them.
fn group_pips(statuses: impl Iterator<Item = AgentStatus>) -> impl Iterator<Item = AgentStatus> {
    let mut pips = [AgentStatus::Idle; 4];
    let mut count = 0;
    for status in statuses {
        count = (count + 1).min(pips.len());
        if status < pips[3] {
            pips[3] = status;
            pips.sort_unstable();
            if pips[3] == AgentStatus::NeedsInput {
                break;
            }
        }
    }
    pips.into_iter().take(count)
}

fn show_group_chip(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    group: &TabGroup,
    visible_members: &[String],
    size: Vec2,
    highlighted: bool,
    vertical: bool,
) -> (Rect, Option<Action>) {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    crate::render_cache::record_widget(&resp);
    if resp.is_pointer_button_down_on()
        && ui.input(|i| i.pointer.primary_pressed())
        && let Some(pos) = ui.input(|i| i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()))
    {
        tab_drag::begin_group_press(
            ui.ctx(),
            state,
            group.id.clone(),
            pos,
            Vec2::new(
                (pos.x - rect.left()).clamp(0.0, size.x),
                (pos.y - rect.top()).clamp(0.0, size.y),
            ),
        );
    }
    let color = group.color.color(p.dark);
    let hot = highlighted || resp.hovered() || resp.has_focus() || has_open_menu(ui, &resp);
    let pill_rect = rect.shrink2(Vec2::new(0.0, 2.0));
    let bg_alpha = if highlighted {
        if p.dark { 0.34 } else { 0.26 }
    } else if hot {
        if p.dark { 0.28 } else { 0.20 }
    } else if group.collapsed {
        if p.dark { 0.20 } else { 0.14 }
    } else if p.dark {
        0.15
    } else {
        0.11
    };
    let chip_radius = tab_radius(p);
    let chip_fill = color.gamma_multiply(bg_alpha);
    ui.painter().rect_filled(pill_rect, chip_radius, chip_fill);
    if highlighted || group.collapsed || hot {
        let stroke_w = if highlighted { 1.5 } else { 1.0 };
        let alpha = if highlighted {
            0.95
        } else if hot {
            0.75
        } else {
            0.45
        };
        ui.painter().rect_stroke(
            pill_rect,
            chip_radius,
            Stroke::new(stroke_w, color.gamma_multiply(alpha)),
            StrokeKind::Inside,
        );
    }
    paint_focus_ring(ui, p, pill_rect, &resp);
    let cy = pill_rect.center().y;
    let label = group_chip_label(group, visible_members.len());
    let pip_count = if group.collapsed { visible_members.len().min(4) } else { 0 };
    let pips_w = pips_width(pip_count);
    let dot_x = if !vertical && label.is_empty() && pip_count == 0 {
        pill_rect.center().x
    } else {
        pill_rect.left() + 11.0
    };
    ui.painter().circle_filled(Pos2::new(dot_x, cy), 3.5, color);
    if !label.is_empty() {
        let label_color = if p.dark {
            p.status_text(color, p.surface_sidebar.blend(chip_fill))
        } else {
            p.foreground
        };
        fit::paint_text(
            ui.painter(),
            pill_rect.left() + 20.0,
            cy,
            (pill_rect.width() - 26.0 - pips_w).max(0.0),
            &label,
            ui_font(Weight::Medium, 12.0),
            label_color,
        );
    }
    if pip_count > 0 {
        // Live mini status pips show the heartbeat of hidden tabs inside the collapsed group.
        let statuses = visible_members
            .iter()
            .filter_map(|id| state.agents.get(id))
            .map(|a| a.snapshot.agent_status());
        let start_x = pill_rect.right() - 10.0 - (pip_count.saturating_sub(1) as f32) * PIP_STEP;
        for (idx, status) in group_pips(statuses).enumerate() {
            let px = start_x + idx as f32 * PIP_STEP;
            let fill = if status == AgentStatus::Idle {
                p.dimmed(p.foreground_extra_muted, 0.55)
            } else {
                dot_color(p, status)
            };
            crate::ui::widgets::paint_status_pip(ui.painter(), Pos2::new(px, cy), status, p, fill);
        }
    }

    let mut action = None;
    egui::Popup::context_menu(&resp)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let member_count = if state.tab_filter_query().is_some() {
                let workspace_tabs: HashSet<&str> = state
                    .workspace_tab_ids()
                    .into_iter()
                    .map(String::as_str)
                    .collect();
                group
                    .members
                    .iter()
                    .filter(|id| workspace_tabs.contains(id.as_str()))
                    .count()
            } else {
                visible_members.len()
            };
            if let Some(asked) = show_group_menu(ui, p, group, member_count, &resp) {
                ui.close();
                action = Some(asked);
            }
        });
    if resp.clicked() && action.is_none() && !tab_drag::is_active(ui.ctx()) {
        action = Some(Action::ToggleGroupCollapsed(group.id.clone()));
    }
    let name = if group.name.trim().is_empty() { "Tab group" } else { group.name.trim() };
    let tabs = crate::display::plural(visible_members.len(), "tab");
    resp.widget_info(|| {
        let open = !group.collapsed;
        egui::WidgetInfo::selected(egui::Role::DisclosureTriangle, true, open, format!("{name}, {tabs}"))
    });
    if group.collapsed
        && resp.hovered()
        && !has_open_menu(ui, &resp)
        && !tab_drag::is_active(ui.ctx())
    {
        paint_group_hover_card(ui, state, p, group, visible_members, pill_rect, vertical);
    } else {
        let tip_state = if group.collapsed { "click to expand" } else { "click to collapse" };
        tooltip(resp, p, &format!("{name} ({tabs}): {tip_state}, right-click to edit"), None);
    }
    (rect, action)
}

/// Floating live preview card shown when hovering a collapsed tab group chip.
fn paint_group_hover_card(
    ui: &Ui,
    state: &AppState,
    p: &Palette,
    group: &TabGroup,
    members: &[String],
    anchor: Rect,
    vertical: bool,
) {
    const MAX_SHOWN: usize = 6;
    const MARK_X: f32 = 18.0;
    const TEXT_X: f32 = 32.0;
    let screen = ui.ctx().viewport_rect();
    let card_w = ui_row(248.0).min((screen.width() - 16.0).max(160.0));
    let row_h = ui_row(22.0);
    let head_h = ui_row(32.0);

    let shown = members.len().min(MAX_SHOWN);
    let extra = members.len().saturating_sub(shown);
    let statuses: Vec<_> =
        members.iter().filter_map(|id| Some(state.agents.get(id)?.snapshot.agent_status())).collect();
    crate::pane::stays_live();
    if statuses
        .iter()
        .take(shown)
        .any(|s| matches!(s, AgentStatus::Running | AgentStatus::NeedsInput))
    {
        crate::render_cache::mark_dynamic_animation();
    }

    let rows = shown + usize::from(extra > 0);
    let card_h = (head_h + 4.0 + (rows + 1) as f32 * row_h + 4.0).ceil();
    let origin = if vertical {
        Pos2::new(
            (anchor.right() + 8.0).min(screen.right() - card_w - 8.0).max(8.0),
            anchor.top().min(screen.bottom() - card_h - 8.0).max(8.0),
        )
    } else {
        Pos2::new(
            anchor.left().clamp(8.0, (screen.right() - card_w - 8.0).max(8.0)),
            (anchor.bottom() + 6.0).min(screen.bottom() - card_h - 8.0).max(8.0),
        )
    };
    let card = Rect::from_min_size(origin.round(), Vec2::new(card_w, card_h));
    let color = group.color.color(p.dark);
    let layer = LayerId::new(Order::Tooltip, Id::unique("hexu_ui_group_hover_card"));
    let painter = ui.ctx().layer_painter(layer);

    let card_radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(10)
    };
    painter.add(ui.visuals().popup_shadow.as_shape(card, card_radius));
    painter.rect(
        card,
        card_radius,
        p.surface1,
        Stroke::new(1.0, p.border_accent),
        StrokeKind::Inside,
    );
    let title = if group.name.trim().is_empty() {
        "Tab group"
    } else {
        group.name.trim()
    };
    let header_y = card.top() + head_h * 0.5;
    painter.circle_filled(Pos2::new(card.left() + MARK_X, header_y), 3.5, color);
    let most_urgent = super::subagents::busy_parts(&statuses).into_iter().next();
    let summary = most_urgent.map_or_else(|| crate::display::plural(members.len(), "tab"), |(_, text)| text);
    let summary_color = p.foreground_muted;
    let sum_g = cached_no_wrap_galley(&painter, &summary, ui_font(Weight::Medium, 11.0), summary_color);
    let title_room = (card_w - TEXT_X - sum_g.size().x - 20.0).max(24.0);
    paint_truncated_text(
        &painter,
        card.left() + TEXT_X,
        header_y,
        title_room,
        title,
        ui_font(Weight::SemiBold, 12.5),
        p.foreground,
    );
    painter.galley(
        Pos2::new(card.right() - 12.0 - sum_g.size().x, row_galley_top(&painter, header_y, &sum_g)),
        sum_g,
        summary_color,
    );

    let line = Rect::from_min_size(card.left_top() + Vec2::new(1.0, head_h), Vec2::new(card_w - 2.0, 1.0));
    painter.rect_filled(line, CornerRadius::ZERO, p.border);

    let mut y = card.top() + head_h + 4.0;
    for id in members.iter().take(shown) {
        let Some(entry) = state.agents.get(id) else {
            continue;
        };
        let row_cy = y + row_h * 0.5;
        let status = entry.snapshot.agent_status();
        let mark_pos = Pos2::new(card.left() + MARK_X, row_cy);
        if status != AgentStatus::Idle {
            paint_status_indicator(&painter, mark_pos, status, p, state.anim_time());
        } else {
            let icon = if state.subagents.owner(id).is_some() {
                Icon::Bot
            } else {
                Icon::for_provider(&entry.snapshot.provider)
            };
            paint_icon_at(ui.ctx(), &painter, icon, mark_pos, 13.0, p.foreground_muted);
        }
        paint_truncated_text(
            &painter,
            card.left() + TEXT_X,
            row_cy,
            card_w - TEXT_X - 12.0,
            entry.snapshot.display_title(),
            ui_font(Weight::Regular, 12.0),
            p.foreground,
        );
        y += row_h;
    }
    if extra > 0 {
        paint_truncated_text(
            &painter,
            card.left() + TEXT_X,
            y + row_h * 0.5,
            card_w - TEXT_X - 12.0,
            &format!("+{extra} more"),
            ui_font(Weight::Regular, 12.0),
            p.foreground_muted,
        );
        y += row_h;
    }
    paint_truncated_text(
        &painter,
        card.left() + TEXT_X,
        y + row_h * 0.5,
        card_w - TEXT_X - 12.0,
        "Click to expand · Right-click to edit",
        ui_font(Weight::Regular, 11.0),
        p.foreground_extra_muted,
    );
}

fn show_group_menu(
    ui: &mut Ui,
    p: &Palette,
    group: &TabGroup,
    visible_count: usize,
    trigger: &egui::Response,
) -> Option<Action> {
    let mut action = None;
    // Name field fills available width.
    let menu_w = ui_row(218.0).min((ui.ctx().viewport_rect().width() - 24.0).max(180.0));
    ui.set_width(menu_w);

    let draft_id = trigger.id.with("rename_draft");
    let opened = trigger.secondary_clicked();
    let mut draft = if opened {
        group.name.clone()
    } else {
        ui.data(|data| data.get_temp::<String>(draft_id)).unwrap_or_else(|| group.name.clone())
    };
    let edit_resp = text_field(
        ui,
        p,
        ("group_rename", &group.id),
        &mut draft,
        "Group name",
        ui.available_width(),
        FieldStyle::default(),
    );
    if opened {
        edit_resp.request_focus();
        super::composer::select_all(ui.ctx(), edit_resp.id, &draft);
    }
    if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        trigger.request_focus();
        ui.close();
        return None;
    }
    let was_editing = ui.memory(|m| m.had_focus_last_frame(edit_resp.id));
    let entered = was_editing && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    let rename = MenuRow { icon: Some(Icon::Pencil), label: "Rename", shortcut: "Enter", ..Default::default() };
    let changed = draft.trim() != group.name;
    let clicked = ui.add_enabled_ui(changed, |ui| menu_row(ui, p, rename).clicked()).inner;
    if entered || clicked {
        trigger.request_focus();
        ui.close();
        return changed.then(|| Action::RenameGroup(group.id.clone(), draft.trim().to_owned()));
    }
    ui.data_mut(|data| data.insert_temp(draft_id, draft));

    // Color swatch picker
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(6.0);
        ui.add_space(6.0);
        for color in TabGroupColor::ALL {
            let selected = group.color == color;
            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
            let fill = color.color(p.dark);
            let center = rect.center();
            ui.painter().circle_filled(center, 6.5, fill);
            if selected {
                ui.painter()
                    .circle_stroke(center, 8.5, Stroke::new(1.5, p.foreground));
            } else if resp.hovered() {
                ui.painter()
                    .circle_stroke(center, 8.5, Stroke::new(1.0, p.border_accent));
            }
            super::widgets::paint_focus_ring(ui, p, rect, &resp);
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), selected, color.label()));
            if tooltip(resp, p, color.label(), None).clicked() {
                action = Some(Action::SetGroupColor(group.id.clone(), color));
            }
        }
    });
    ui.add_space(4.0);
    menu_separator(ui, p);

    let row = |ui: &mut Ui, icon: Icon, label: &str, danger: bool| {
        menu_row(
            ui,
            p,
            MenuRow {
                icon: Some(icon),
                label,
                danger,
                ..Default::default()
            },
        )
        .clicked()
    };

    let collapse_label = if group.collapsed {
        "Expand group"
    } else {
        "Collapse group"
    };
    let collapse_icon = if group.collapsed {
        Icon::ChevronRight
    } else {
        Icon::ChevronDown
    };
    if row(ui, collapse_icon, collapse_label, false) {
        action = Some(Action::ToggleGroupCollapsed(group.id.clone()));
    }
    if visible_count >= 2 {
        menu_separator(ui, p);
        menu_caption(ui, p, "Layout");
        if let Some(preset) = split::show_preset_strip(ui, p, ("group_presets", &group.id)) {
            action = Some(Action::SplitGroupPreset(group.id.clone(), preset));
            ui.close();
        }
        ui.add_space(4.0);
        if row(ui, Icon::Users, "Multi-send to group", false) {
            action = Some(Action::BroadcastGroup(group.id.clone()));
        }
    }
    menu_separator(ui, p);
    if row(ui, Icon::Unlink, "Ungroup tabs", false) {
        action = Some(Action::Ungroup(group.id.clone()));
    }
    if row(ui, Icon::X, "Close group tabs", true) {
        action = Some(Action::CloseGroup(group.id.clone()));
    }
    action
}

pub const fn dot_color(p: &Palette, status: AgentStatus) -> Color32 {
    match status {
        AgentStatus::NeedsInput => p.dot_warning,
        AgentStatus::Running => p.dot_running,
        AgentStatus::Failed => p.dot_danger,
        AgentStatus::RateLimited => p.dot_rate_limit,
        AgentStatus::Unread => p.dot_success,
        AgentStatus::Idle => p.dot_idle,
    }
}

/// The state of an agent, or what it is while there is nothing to report.
fn paint_mark(ui: &Ui, state: &AppState, p: &Palette, entry: &AgentEntry, at: Pos2) {
    let status = entry.snapshot.agent_status();
    let at = at + motion::paint_moment(ui.painter(), p, at, &entry.snapshot.id);
    if status != AgentStatus::Idle {
        paint_status_indicator(ui.painter(), at, status, p, state.anim_time());
        return;
    }
    let icon = if state.subagents.owner(&entry.snapshot.id).is_some() {
        Icon::Bot
    } else {
        Icon::for_provider(&entry.snapshot.provider)
    };
    paint_icon(ui, icon, at, 14.0, p.foreground_muted);
}

struct Tab<'a> {
    id: &'a str,
    entry: &'a AgentEntry,
    width: f32,
    height: f32,
    /// Whether the top strip had to shorten this tab.
    strip_cut: bool,
    active: bool,
    /// Whether the tab is currently displayed in any split pane.
    in_split: bool,
    /// Whether the tab is selected for multi-tab broadcast.
    in_broadcast: bool,
    group_color: Option<Color32>,
    /// Whether to scroll to the active tab.
    reveal: bool,
    pinned: bool,
    is_last: bool,
    /// Whether no tab before it can be closed with the others. Pinned tabs stay.
    is_first: bool,
    is_only: bool,
    vertical: bool,
}

/// Returns whether a side tab needs a tooltip for its full title.
fn paint_title(
    painter: &egui::Painter,
    state: &AppState,
    at: Pos2,
    width: f32,
    entry: &AgentEntry,
    vertical: bool,
    color: Color32,
) -> bool {
    let title = entry.snapshot.display_title();
    let font = ui_font(Weight::Regular, 13.0);
    if !vertical {
        fit::paint_text(painter, at.x, at.y, width, title, font, color);
        return false;
    }

    const LABEL_GAP: f32 = 6.0;
    let stacked = state.config.density.is_two_line_sidebar();
    let place = place_elsewhere(state, entry);
    let detail_font = ui_font(Weight::Regular, 11.0);
    let muted = state.palette.foreground_muted;
    let room = if !stacked && let Some(place) = &place {
        // Reserve up to 40% for the workspace, plus any space the title leaves.
        let size = cached_no_wrap_galley(painter, place, detail_font.clone(), muted).size();
        fit::lacks(painter, |measure| measure(title, &font) + LABEL_GAP + size.x - width);
        width - LABEL_GAP - size.x.min(width * 0.4)
    } else {
        fit::lacks(painter, |measure| measure(title, &font) - width);
        width
    };
    let y = if stacked { at.y - ui_row(8.0) } else { at.y };
    let label = truncated_galley(painter, title, font, color, room);
    let used = label.size().x + LABEL_GAP;
    let cut = label.elided;
    let pos = Pos2::new(at.x, row_galley_top(painter, y, &label));
    painter.galley(pos, label, color);
    if stacked {
        let detail = place.unwrap_or_else(|| crate::sidebar_tree::agent_meta(state, entry).into());
        fit::paint_text(painter, at.x, at.y + ui_row(9.0), width, &detail, detail_font, muted);
    } else if let Some(place) = place {
        paint_truncated_text(painter, at.x + used, at.y, width - used, &place, detail_font, muted);
    }
    cut
}

/// Room after the title of a tab. A cut title runs on below the hidden close button.
pub(super) const fn title_tail(cut: bool, trailing: f32) -> f32 {
    if cut { 8.0 } else { trailing }
}

/// Fades out the end of a cut title where the close button shows.
pub(super) fn cover_title_end(ui: &Ui, tab: Rect, fill: Color32) {
    let is_classic = crate::win2k::is_active()
        || crate::winxp::is_active()
        || crate::macos9::is_active()
        || crate::nextstep::is_active();
    // The edges of a classic tab stay clear.
    let tab = if is_classic { tab.shrink2(Vec2::new(2.0, 5.0)) } else { tab };
    if tab.width() <= 0.0 || tab.height() <= 0.0 {
        return;
    }
    let solid_min_x = (tab.right() - CLOSE_W + 3.0).max(tab.left());
    let solid = tab.with_min_x(solid_min_x);
    let right = if is_classic { 0 } else { 6 };
    let radius = CornerRadius {
        ne: right,
        se: right,
        ..CornerRadius::ZERO
    };
    let fade_min_x = (solid.left() - 14.0).max(tab.left());
    if solid.left() > fade_min_x {
        let fade = Rect::from_x_y_ranges(fade_min_x..=solid.left(), tab.y_range());
        paint_fade(ui, fade, fill.gamma_multiply(0.0), fill);
    }
    if solid.width() > 0.0 {
        ui.painter().rect_filled(solid, radius, fill);
    }
}

fn tab_width(ui: &Ui, state: &AppState, id: &str, pinned: bool) -> f32 {
    let agent = &state.agents[id].snapshot;
    let title = agent.display_title();
    let text = cached_no_wrap_galley(ui.painter(), title, ui_font(Weight::Regular, 13.0), Color32::PLACEHOLDER);
    (MARK_W + text.size().x + tab_trailing_width(pinned, agent.background_tasks() > 0)).ceil().min(ui_row(WIDEST))
}

fn tab_trailing_width(pinned: bool, has_background: bool) -> f32 {
    let pin = if pinned { PIN_W } else { 0.0 };
    let background = if has_background { BACKGROUND_W } else { 0.0 };
    CLOSE_W + pin + background
}

fn paint_background_badge(ctx: &egui::Context, painter: &egui::Painter, p: &Palette, center: Pos2) {
    if !p.win2k {
        let badge = Rect::from_center_size(center, Vec2::splat(20.0));
        painter.rect_filled(badge, CornerRadius::same(5), p.dot_running.gamma_multiply(0.18));
    }
    paint_icon_at(ctx, painter, Icon::SquareTerminal, center, 15.0, p.dot_running);
}

/// Holds the tab that the last press of the mouse selected, whose release has nothing left to do.
fn selected_by_press() -> Id {
    Id::unique("tab_selected_by_press")
}

fn show_tab(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    pill: &Pill,
    tab: &Tab<'_>,
    moving: bool,
) -> (Rect, Option<Action>, bool) {
    let Tab { id, entry, active, .. } = *tab;
    let mut action = None;
    let title = entry.snapshot.display_title();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(tab.width, tab.height), Sense::click_and_drag());
    crate::render_cache::record_widget(&resp);
    let cy = rect.center().y;
    let close_rect = Rect::from_center_size(Pos2::new(rect.right() - 14.0, cy), Vec2::splat(20.0));
    if resp.is_pointer_button_down_on()
        && ui.input(|i| i.pointer.primary_pressed())
        && let Some(pos) = ui.input(|i| i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()))
        && !close_rect.contains(pos)
    {
        tab_drag::begin_tab_press(
            ui.ctx(),
            state,
            id.to_owned(),
            pos,
            Vec2::new(
                (pos.x - rect.left()).clamp(0.0, tab.width),
                (pos.y - rect.top()).clamp(0.0, tab.height),
            ),
        );
        // A finger may be about to scroll, and Ctrl+Click is for multi-send. Both wait for the release.
        let selects = ui.input(|i| !i.any_touches() && !i.modifiers.command);
        if selects {
            action = Some(Action::Select(id.to_owned()));
        }
        ui.data_mut(|data| data.insert_temp(selected_by_press(), selects.then(|| id.to_owned())));
    } else if resp.drag_started_by(egui::PointerButton::Primary)
        && !tab_drag::is_tracking(ui.ctx())
        && let Some(origin) = ui.input(|i| {
            i.pointer
                .press_origin()
                .or_else(|| i.pointer.interact_pos())
        })
        && !close_rect.contains(origin)
    {
        tab_drag::begin_tab_press(
            ui.ctx(),
            state,
            id.to_owned(),
            origin,
            Vec2::new(
                (origin.x - rect.left()).clamp(0.0, tab.width),
                (origin.y - rect.top()).clamp(0.0, tab.height),
            ),
        );
    }
    let reveal_pin = ui.data_mut(|data| {
        let key = Id::unique("reveal_pinned_tab");
        let reveal = data.get_temp::<String>(key).as_deref() == Some(id);
        if reveal {
            data.remove::<String>(key);
        }
        reveal
    });
    if reveal_pin || (active && tab.reveal) {
        let peek = if tab.vertical { Vec2::new(0.0, PEEK) } else { Vec2::new(PEEK, 0.0) };
        ui.scroll_to_rect(rect.expand2(peek), None);
    }
    let close_id = ui.scope_id().with(("close_tab", id));
    let lit = resp.has_focus()
        || ui.memory(|m| m.has_focus(close_id))
        || has_open_menu(ui, &resp)
        || pointer_in(ui, rect);
    let hot = active || lit;
    // Until the pill is there, the tab under the pointer stays lit.
    let classic = p.classic_controls() && !tab.vertical;
    let radius = tab_radius(p);
    let bare = !active || (!classic && pill.select(ui, Id::unique(("tab", id)), rect));
    let marked = if tab.in_broadcast {
        p.accent_tint(0.14)
    } else {
        tab.group_color.map_or(Color32::TRANSPARENT, |gc| gc.gamma_multiply(if p.dark { 0.07 } else { 0.06 }))
    };
    if !active && marked != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, radius, marked);
    }
    if active || !tab.in_broadcast {
        paint_hover(ui, p, resp.id, rect, radius, lit && bare && !classic);
    }
    if !classic {
        paint_focus_ring(ui, p, rect, &resp);
    }
    let fill = if classic {
        paint_classic_tab(ui, p, rect, active, lit, crate::winxp::WINDOW);
        if p.macos9 || p.nextstep {
            if lit { p.surface_hover } else if active { p.surface1 } else { p.surface3 }
        } else if p.winxp {
            if active { crate::winxp::WINDOW } else { crate::winxp::FACE }
        } else {
            crate::win2k::FACE
        }
    } else {
        p.surface_sidebar.blend(if active {
            p.surface_sidebar_selected
        } else if tab.in_broadcast {
            marked
        } else {
            marked.blend(hover_fill(p))
        })
    };
    let p = &p.when_selected(tab.vertical && active);
    if tab.in_broadcast {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, p.accent_bright.gamma_multiply(0.75)),
            StrokeKind::Inside,
        );
    } else if tab.in_split && !active && !p.win2k {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, p.border_accent),
            StrokeKind::Inside,
        );
    }
    if tab.vertical {
        let rail_color = if active { Some(p.accent_bright) } else { tab.group_color };
        if let Some(color) = rail_color {
            let rail = Rect::from_center_size(
                Pos2::new(rect.left() + 3.0, cy),
                Vec2::new(2.0, 14.0),
            );
            ui.painter().rect_filled(rail, CornerRadius::same(1), color);
        }
    }
    // Animated tabs can move into the clip after painting. Keep their full draw, and
    // leave room for completion sparks on settled tabs. Input and focus still run for all.
    let paint = moving || hot || ui.clip_rect().expand(48.0).intersects(rect);
    if paint {
        paint_mark(ui, state, p, entry, Pos2::new(rect.left() + 16.0, cy));
    }
    let background = entry.snapshot.background_tasks();
    let pinned = tab.pinned;
    let runs_on = tab.strip_cut && !pinned && background == 0;
    let tail = title_tail(runs_on, tab_trailing_width(pinned, background > 0));
    let color = if hot || tab.in_broadcast || tab.in_split {
        p.foreground
    } else {
        p.foreground_muted
    };
    let at = Pos2::new(rect.left() + MARK_W, cy);
    let width = (tab.width - MARK_W - tail + 1.0).max(0.0);
    let cut = if !paint {
        if !tab.vertical {
            fit::lacks(ui.painter(), |measure| measure(title, &ui_font(Weight::Regular, 13.0)) - width);
        }
        false
    } else {
        (!tab.vertical || ui.is_rect_visible(rect))
            && paint_title(ui.painter(), state, at, width, entry, tab.vertical, color)
    };
    if paint && background > 0 {
        let center = Pos2::new(rect.right() - tail + BACKGROUND_W * 0.5, cy);
        paint_background_badge(ui.ctx(), ui.painter(), p, center);
    }
    if runs_on && hot && !(active && bare) {
        cover_title_end(ui, rect, fill);
    }
    if paint && pinned {
        let at = Pos2::new(rect.right() - 31.0, cy);
        paint_icon(ui, Icon::Pin, at, 12.0, p.accent_bright);
    }
    if hot {
        let center = Pos2::new(rect.right() - 14.0, cy);
        let close = IconButton::new(Icon::X, "Close tab").tiny();
        let close_key = if active { state.config.keybindings.display_for(ShortcutAction::CloseTab) } else { String::new() };
        let close = close.shortcut(&close_key);
        if close
            .show_at(ui, p, center, close_id)
            .clicked()
        {
            action = Some(Action::Close(id.to_owned()));
        }
    } else if tab.in_broadcast {
        let dot = Pos2::new(rect.right() - 10.0, cy);
        ui.painter().circle_filled(dot, 3.0, p.accent_bright);
    }
    let status_label = (background > 0)
        .then(|| format!("{title} · {} running", plural(background, "background task")));
    let accessible_title = status_label.as_deref().unwrap_or(title);
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), active, accessible_title)
    });
    context_menu(&resp, |ui| {
        let target = RenameTarget::Agent(id.to_owned());
        if let Some((target, name)) = super::workspace_tab::rename_menu(ui, state, &resp, target, title) {
            action = Some(Action::Rename(target, name));
        }
        if let Some(asked) = show_tab_menu(ui, state, p, tab) {
            action = Some(asked);
        }
    });
    if resp.middle_clicked() {
        action = Some(Action::Close(id.to_owned()));
    } else if resp.clicked() && action.is_none() && !tab_drag::is_active(ui.ctx()) {
        let (ctrl, released) = ui.input(|i| (i.modifiers.command, i.pointer.primary_released()));
        let pressed = ui.data_mut(|data| data.remove_temp::<Option<String>>(selected_by_press())).flatten();
        if ctrl {
            action = Some(Action::ToggleBroadcast(id.to_owned()));
        } else if !released || pressed.as_deref() != Some(id) {
            action = Some(Action::Select(id.to_owned()));
        }
    }
    crate::pane::zone(close_rect);
    let pointer_over_tab = !active
        && resp.hovered()
        && !has_open_menu(ui, &resp)
        && !tab_drag::is_active(ui.ctx())
        && !ui.input(|i| {
            i.pointer
                .hover_pos()
                .is_some_and(|pos| close_rect.contains(pos))
        });
    if active && (background > 0 || tab.strip_cut || cut || tab.in_broadcast || tab.in_split) {
        let mut tip = accessible_title.to_owned();
        if tab.in_broadcast {
            tip.push_str(&format!("\nGets multi-send messages. {CMD_CLICK} takes it out."));
        } else if tab.in_split {
            tip.push_str("\nShown in the split view");
        }
        tooltip(resp, p, &tip, None);
    }
    (rect, action, pointer_over_tab)
}

fn pin_action(state: &AppState, id: &str) -> (Icon, &'static str) {
    if state.tab_groups.is_pinned(id) {
        (Icon::PinOff, "Unpin tab")
    } else {
        (Icon::Pin, "Pin tab")
    }
}

fn show_tab_menu(ui: &mut Ui, state: &AppState, p: &Palette, tab: &Tab<'_>) -> Option<Action> {
    let id = tab.id.to_owned();
    let row = |ui: &mut Ui, icon: Icon, label: &str, shortcut: &str, danger: bool| {
        let row = MenuRow {
            icon: Some(icon),
            label,
            shortcut,
            danger,
            ..Default::default()
        };
        menu_row(ui, p, row).clicked()
    };
    let mut action = None;

    let (icon, label) = pin_action(state, &id);
    if row(ui, icon, label, "", false) {
        action = Some(Action::TogglePin(id.clone()));
    }

    // Split actions. The keys work on the active tab only.
    let keys = &state.config.keybindings;
    let key = |action| if tab.active { keys.display_for(action) } else { String::new() };
    if row(ui, Icon::Columns2, "Split right", &key(ShortcutAction::SplitRight), false) {
        action = Some(Action::SplitWith(id.clone(), SplitAxis::Horizontal));
    }
    if row(ui, Icon::Rows2, "Split down", &key(ShortcutAction::SplitDown), false) {
        action = Some(Action::SplitWith(id.clone(), SplitAxis::Vertical));
    }
    let split_visible = state.is_split_visible();
    let pane_id = if split_visible {
        state
            .split_layout
            .as_ref()
            .and_then(|l| l.pane_for_agent(&id))
    } else {
        None
    };
    if pane_id.is_none() && row(ui, Icon::LayoutGrid, "Open in split", "", false) {
        action = Some(Action::OpenInSplit(id.clone()));
    }
    if let Some(target_pane) = split::replace_rows(ui, state, p, pane_id) {
        action = Some(Action::MoveToPane(id.clone(), target_pane));
    }
    if let Some(pane_id) = pane_id {
        if row(ui, Icon::SquareMinus, "Show only this pane", &key(ShortcutAction::UnsplitAll), false) {
            action = Some(Action::ShowOnly(id.clone()));
        }
        if row(ui, Icon::X, "Close pane", &key(ShortcutAction::CloseSplitPane), false) {
            action = Some(Action::CloseSplitPane(pane_id));
        }
    }
    menu_separator(ui, p);
    let bc_label = if tab.in_broadcast {
        "Remove from multi-send"
    } else {
        "Add to multi-send"
    };
    if row(ui, Icon::Users, bc_label, CMD_CLICK, false) {
        action = Some(Action::ToggleBroadcast(id.clone()));
    }

    // Tab group actions
    if row(ui, Icon::Group, "Add tab to new group", &key(ShortcutAction::NewTabGroup), false) {
        action = Some(Action::NewGroup(id.clone()));
    }
    let group_id = state.tab_groups.group_of(&id).map(|group| group.id.as_str());
    let workspace_tabs: HashSet<&str> = if state.tab_groups.groups.is_empty() {
        HashSet::new()
    } else {
        state
            .workspace_tab_ids()
            .into_iter()
            .map(String::as_str)
            .collect()
    };
    for group in &state.tab_groups.groups {
        if group_id == Some(group.id.as_str())
            || !group
                .members
                .iter()
                .any(|member| workspace_tabs.contains(member.as_str()))
        {
            continue;
        }
        let gname = if group.name.trim().is_empty() {
            "Unnamed group"
        } else {
            group.name.trim()
        };
        let label = format!("Add to {gname}");
        let color = group.color.color(p.dark);
        let r = MenuRow {
            swatch: Some([color, color]),
            label: &label,
            ..Default::default()
        };
        if menu_row(ui, p, r).clicked() {
            action = Some(Action::AddToGroup(id.clone(), group.id.clone()));
        }
    }
    if group_id.is_some() && row(ui, Icon::Unlink, "Remove from group", "", false) {
        action = Some(Action::RemoveFromGroup(id.clone()));
    }

    if crate::transcript_export::SUPPORTED
        && row(ui, Icon::FileText, "Export transcript to Downloads", "", false)
    {
        action = Some(Action::ExportTranscript(id.clone()));
    }
    let providers = state.daemon_config.as_ref().map(|config| &config.providers);
    let resume = crate::resume_command::of(&tab.entry.snapshot, providers);
    let cwd = &tab.entry.snapshot.cwd;
    menu_separator(ui, p);
    if let Some(command) = resume
        && row(ui, Icon::SquareTerminal, "Copy resume command", "", false)
    {
        action = Some(Action::CopyResumeCommand(command));
    }
    if !cwd.is_empty() && row(ui, Icon::Copy, "Copy path", "", false) {
        action = Some(Action::CopyDirectory(cwd.clone()));
    }
    if row(ui, Icon::Copy, "Copy ID", "", false) {
        action = Some(Action::CopyId(id.clone()));
    }
    menu_separator(ui, p);
    if row(ui, Icon::RefreshCw, "Reload agent", "", false) {
        action = Some(Action::Reload(id.clone()));
    }
    if row(
        ui,
        Icon::X,
        "Close tab",
        &key(ShortcutAction::CloseTab),
        false,
    ) {
        action = Some(Action::Close(id.clone()));
    }
    if !tab.is_only && row(ui, Icon::X, "Close other tabs", "", false) {
        action = Some(Action::CloseOthers(id.clone()));
    }
    let (icon, label) = if tab.vertical {
        (Icon::ArrowUp, "Close tabs above")
    } else {
        (Icon::ArrowLeft, "Close tabs to the left")
    };
    if !tab.is_first && row(ui, icon, label, "", false) {
        action = Some(Action::CloseLeft(id.clone()));
    }
    let (icon, label) = if tab.vertical {
        (Icon::ArrowDown, "Close tabs below")
    } else {
        (Icon::ArrowRight, "Close tabs to the right")
    };
    if !tab.is_last && row(ui, icon, label, "", false) {
        action = Some(Action::CloseRight(id.clone()));
    }
    let is_subagent = state.subagents.owner(tab.id).is_some();
    let archive = if is_subagent {
        "Archive subagent"
    } else {
        "Archive agent"
    };
    if row(ui, Icon::Archive, archive, "", true) {
        action = Some(Action::Archive(id));
    }
    action
}

/// Overflow menu button listing all tabs.
fn show_all_tabs(
    ui: &Ui,
    state: &AppState,
    p: &Palette,
    center: Pos2,
    entries: &[StripEntry],
    tab_count: usize,
    pins: usize,
    selected: Option<&str>,
) -> Option<Action> {
    enum AllTabsRow<'a> {
        Group { group_id: &'a str, top: f32, height: f32 },
        Tab { id: &'a str, indented: bool, pinned: bool, top: f32, height: f32 },
    }

    let popup_id = ui.scope_id().with("all_tabs");
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let escape_pressed = open && ui.input(|i| i.key_pressed(egui::Key::Escape));
    let tip = format!("All {tab_count} tabs");
    let button = IconButton::new(Icon::ChevronDown, &tip).small().active(open);
    let resp = button.show_at(ui, p, center, ui.scope_id().with("all_tabs_button"));
    let mut action = None;
    egui::Popup::menu(&resp)
        .id(popup_id)
        .gap(4.0)
        .align(egui::RectAlign::BOTTOM_END)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let screen = ui.ctx().viewport_rect();
            let menu_w = ui_row(MENU_WIDTH).min((screen.width() - 24.0).max(200.0));
            let max_h = 420.0_f32.min((screen.height() - 80.0).max(120.0));
            ui.set_width(menu_w);
            ui.spacing_mut().item_spacing.y = 0.0;

            let lookup = state.tab_groups.group_lookup();
            let group_h = ui_row(22.0);
            let row_h = ui_row(MENU_ROW_HEIGHT);
            let mut rows = Vec::with_capacity(tab_count + entries.len());
            let mut total_h = 0.0f32;
            let mut selected_span = None;
            for (index, entry) in entries.iter().enumerate() {
                match entry {
                    StripEntry::Tab(id) => {
                        if selected == Some(id.as_str()) {
                            selected_span = Some((total_h, row_h));
                        }
                        rows.push(AllTabsRow::Tab {
                            id: id.as_str(),
                            indented: false,
                            pinned: index < pins,
                            top: total_h,
                            height: row_h,
                        });
                        total_h += row_h;
                    }
                    StripEntry::Group { group_id, members } => {
                        if lookup(group_id).is_some() {
                            rows.push(AllTabsRow::Group {
                                group_id: group_id.as_str(),
                                top: total_h,
                                height: group_h,
                            });
                            total_h += group_h;
                        }
                        for id in members.iter() {
                            if selected == Some(id.as_str()) {
                                selected_span = Some((total_h, row_h));
                            }
                            rows.push(AllTabsRow::Tab {
                                id: id.as_str(),
                                indented: true,
                                pinned: false,
                                top: total_h,
                                height: row_h,
                            });
                            total_h += row_h;
                        }
                    }
                }
            }

            let just_opened = !open;
            egui::ScrollArea::vertical()
                .max_height(max_h)
                .show_viewport(ui, |ui, viewport| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let content_top = ui.min_rect().top();
                    if just_opened && let Some((sel_top, sel_h)) = selected_span {
                        let target = Rect::from_min_size(
                            Pos2::new(ui.cursor().left(), content_top + sel_top),
                            Vec2::new(ui.available_width(), sel_h),
                        );
                        ui.scroll_to_rect(target, Some(egui::Align::Center));
                    }
                    let first = rows.partition_point(|r| match r {
                        AllTabsRow::Group { top, height, .. }
                        | AllTabsRow::Tab { top, height, .. } => *top + *height < viewport.min.y - row_h,
                    });
                    let last = rows.partition_point(|r| match r {
                        AllTabsRow::Group { top, .. } | AllTabsRow::Tab { top, .. } => {
                            *top <= viewport.max.y + row_h
                        }
                    });
                    let mut cursor_y = 0.0f32;
                    for row in &rows[first..last] {
                        match *row {
                            AllTabsRow::Group { group_id, top, height } => {
                                if top > cursor_y {
                                    ui.add_space(top - cursor_y);
                                }
                                cursor_y = top + height;
                                if let Some(group) = lookup(group_id) {
                                    let (hrect, _) = ui.allocate_exact_size(
                                        Vec2::new(ui.available_width(), height),
                                        Sense::hover(),
                                    );
                                    let color = group.color.color(p.dark);
                                    let label_color = p.status_text(color, p.surface1);
                                    let cy = hrect.center().y;
                                    ui.painter()
                                        .circle_filled(Pos2::new(hrect.left() + 12.0, cy), 3.5, color);
                                    let label = if group.name.trim().is_empty() {
                                        "Tab group"
                                    } else {
                                        group.name.trim()
                                    };
                                    paint_truncated_text(
                                        ui.painter(),
                                        hrect.left() + 22.0,
                                        cy,
                                        (hrect.width() - 30.0).max(0.0),
                                        label,
                                        ui_font(Weight::Medium, 11.5),
                                        label_color,
                                    );
                                }
                            }
                            AllTabsRow::Tab { id, indented, pinned, top, height } => {
                                if top > cursor_y {
                                    ui.add_space(top - cursor_y);
                                }
                                cursor_y = top + height;
                                let asked = menu_tab(
                                    ui,
                                    state,
                                    p,
                                    id,
                                    selected == Some(id),
                                    false,
                                    indented,
                                    pinned,
                                );
                                if matches!(asked, Some(Action::Select(_))) {
                                    ui.close();
                                }
                                action = asked.or(action.take());
                            }
                        }
                    }
                    if total_h > cursor_y {
                        ui.add_space(total_h - cursor_y);
                    }
                });
        });
    let closed_now = open && !egui::Popup::is_id_open(ui.ctx(), popup_id);
    if matches!(action, Some(Action::Select(_))) || (closed_now && escape_pressed) {
        resp.request_focus();
    }
    action
}

fn menu_tab(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    id: &str,
    selected: bool,
    just_opened: bool,
    indented: bool,
    pinned: bool,
) -> Option<Action> {
    let entry = &state.agents[id];
    let title = entry.snapshot.display_title();
    let size = Vec2::new(ui.available_width(), ui_row(MENU_ROW_HEIGHT));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if selected && just_opened {
        ui.scroll_to_rect(rect, Some(egui::Align::Center));
    }
    let pin_id = resp.id.with("pin");
    let close_id = resp.id.with("close");
    let hot = resp.has_focus()
        || ui.memory(|m| m.has_focus(pin_id) || m.has_focus(close_id))
        || pointer_in(ui, rect);
    let row_radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(5)
    };
    if hot || selected {
        let fill = if selected {
            selected_fill(p)
        } else {
            hover_fill(p)
        };
        ui.painter().rect_filled(rect, row_radius, fill);
    }
    super::widgets::paint_focus_ring(ui, p, rect, &resp);
    let p = &p.when_selected(selected);
    let indent = if indented { 12.0 } else { 0.0 };
    let cy = rect.center().y;
    paint_mark(ui, state, p, entry, Pos2::new(rect.left() + 15.0 + indent, cy));
    let mut action = None;
    let background = entry.snapshot.background_tasks();
    let pin_at = Pos2::new(rect.right() - 40.0, cy);
    if hot {
        let (icon, label) = pin_action(state, id);
        if IconButton::new(icon, label)
            .tiny()
            .show_at(ui, p, pin_at, pin_id)
            .clicked()
        {
            action = Some(Action::TogglePin(id.to_owned()));
        }
    } else if pinned {
        paint_icon(ui, Icon::Pin, pin_at, 12.0, p.accent_bright);
    } else if background > 0 {
        paint_background_badge(ui.ctx(), ui.painter(), p, pin_at);
    }
    if hot {
        let at = Pos2::new(rect.right() - 14.0, cy);
        let close = IconButton::new(Icon::X, "Close tab").tiny();
        if close.show_at(ui, p, at, close_id).clicked() {
            action = Some(Action::Close(id.to_owned()));
        }
    } else if state.broadcast.is_targeted(id) {
        ui.painter()
            .circle_filled(Pos2::new(rect.right() - 14.0, cy), 3.0, p.accent_bright);
    } else if pinned && background > 0 {
        paint_background_badge(ui.ctx(), ui.painter(), p, Pos2::new(rect.right() - 16.0, cy));
    }
    let width = (rect.width() - 30.0 - 54.0 - indent).max(0.0);
    let font = ui_font(Weight::Regular, 13.0);
    paint_truncated_text(
        ui.painter(),
        rect.left() + 30.0 + indent,
        cy,
        width,
        title,
        font,
        p.foreground,
    );
    let status_label = (background > 0)
        .then(|| format!("{title} · {} running", plural(background, "background task")));
    let accessible_title = status_label.as_deref().unwrap_or(title);
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, accessible_title)
    });
    if resp.middle_clicked() {
        action = Some(Action::Close(id.to_owned()));
    } else if resp.clicked() && action.is_none() && !tab_drag::is_active(ui.ctx()) {
        let ctrl = ui.input(|i| i.modifiers.command);
        if ctrl {
            action = Some(Action::ToggleBroadcast(id.to_owned()));
        } else {
            action = Some(Action::Select(id.to_owned()));
        }
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DensityPreset;
    use crate::protocol::{AgentSnapshot, TimelineItem};
    use crate::state::{ActiveView, AgentTimeline};

    /// Two workspaces of a project with `count` agents each, all with an open tab.
    fn state_with_workspaces(count: usize) -> (egui::Context, AppState) {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        crate::theme::apply_theme(&ctx, crate::theme::ThemeKind::PaseoDark, &fastframe_text::detect());
        state.config.animate_interface = false;
        state.agents.clear();
        state.open_tabs.clear();
        for (id, name) in [("ws-main", "main"), ("ws-fix", "fix-login")] {
            let workspace = WorkspaceDescriptor {
                id: id.into(),
                name: name.into(),
                project_display_name: Some("App".into()),
                ..Default::default()
            };
            state.workspaces.insert(id.into(), workspace);
            for i in 0..count {
                let snapshot = AgentSnapshot {
                    id: format!("{id}-{i}"),
                    provider: "claude".into(),
                    workspace_id: Some(id.into()),
                    title: Some(format!("{name} task {i}")),
                    ..Default::default()
                };
                state.agents.insert(snapshot.id.clone(), AgentEntry::from_snapshot(snapshot, None));
                state.open_tabs.push(format!("{id}-{i}"));
            }
        }
        state.rebuild_sorted_agents();
        state.rebuild_sorted_workspaces();
        state.select_agent("ws-main-0".into());
        (ctx, state)
    }

    #[test]
    fn prefetch_runs_from_both_tab_bars_without_selecting_the_tab() {
        use crate::client::{DaemonClientHandle, DaemonEvent, TimelinePage, UiCommand};
        use crate::state::ConnectionState;

        for vertical in [false, true] {
            let (ctx, mut state) = state_with_workspaces(2);
            state.show_left_sidebar = false;
            state.show_right_explorer = false;
            state.config.tabs_on_left = vertical;
            let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
            let (event_tx, event_rx) = crossbeam_channel::unbounded();
            state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
            state.connection = ConnectionState::Connected(Default::default());
            let mut frame = |time, events| {
                let mut out = ctx.run_ui(egui::RawInput {
                    time: Some(time),
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0))),
                    events,
                    ..Default::default()
                }, |ui| crate::ui::render_app(ui, &mut state));
                out.textures_delta.clear();
                out
            };
            let _ = frame(1.0, vec![]);
            let tabs = frame(1.1, vec![]);
            let target = tabs.shapes.iter().find_map(|clip| match &clip.shape {
                egui::Shape::Text(text) if text.galley.text() == "main task 1" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            }).expect("inactive agent tab title");
            let hover_requests = |sent: &mut tokio::sync::mpsc::UnboundedReceiver<UiCommand>| {
                std::iter::from_fn(|| sent.try_recv().ok()).filter_map(|cmd| match cmd {
                    UiCommand::FetchTimeline { agent_id, hover: true, .. } => Some(agent_id),
                    _ => None,
                }).collect::<Vec<_>>()
            };
            let _ = frame(1.20, vec![egui::Event::PointerMoved(target)]);
            assert!(hover_requests(&mut sent).is_empty());
            let _ = frame(1.24, vec![]);
            assert!(hover_requests(&mut sent).is_empty());
            let _ = frame(1.26, vec![]);
            assert_eq!(hover_requests(&mut sent), ["ws-main-1"], "vertical={vertical}");
            let page = TimelinePage {
                entries: serde_json::from_value(serde_json::json!([{
                    "item": { "type": "assistant_message", "text": "![image](/prefetch/retained.png)" },
                    "seqStart": 1,
                    "seqEnd": 1
                }])).unwrap(),
                ..Default::default()
            };
            let agent_id = "ws-main-1".to_owned();
            let prepared = Some(Box::new(AgentTimeline::build_prepared(&agent_id, page.clone())));
            event_tx.send(DaemonEvent::TimelineLoaded { agent_id, page, prepared }).unwrap();
            let _ = frame(1.27, vec![]);
            crate::media::wait_for_tab_image_worker();
            let _ = frame(1.28, vec![]);
            let images = std::iter::from_fn(|| sent.try_recv().ok()).filter_map(|cmd| match cmd {
                UiCommand::FetchUploadedImage { path } => Some(path),
                _ => None,
            }).collect::<Vec<_>>();
            assert_eq!(images, ["/prefetch/retained.png"], "vertical={vertical}");
            assert_eq!(state.selected_agent_id.as_deref(), Some("ws-main-0"));
        }
    }

    /// The shapes of the tabs on the left once they are at rest, with the pointer at `pointer`.
    fn left_tabs(ctx: &egui::Context, state: &mut AppState, pointer: Pos2) -> Vec<egui::Shape> {
        let mut shapes = left_tabs_after(ctx, state, vec![egui::Event::PointerMoved(pointer)]);
        for _ in 1..60 {
            shapes = left_tabs_after(ctx, state, Vec::new());
        }
        shapes
    }

    /// The shapes of the tabs on the left in the frame that gets `events`.
    fn left_tabs_after(ctx: &egui::Context, state: &mut AppState, events: Vec<egui::Event>) -> Vec<egui::Shape> {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 400.0))),
            time: Some(ctx.input(|i| i.time) + 0.05),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| show_left_tabs(ui, state));
        out.textures_delta.clear();
        out.shapes.into_iter().map(|clipped| clipped.shape).collect()
    }

    fn texts(shapes: &[egui::Shape]) -> Vec<&str> {
        shapes
            .iter()
            .filter_map(|shape| match shape {
                egui::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_tabs_on_the_left_tell_their_workspace() {
        let (ctx, mut state) = state_with_workspaces(1);
        let away = Pos2::new(900.0, 300.0);
        assert_eq!(texts(&left_tabs(&ctx, &mut state, away)), ["A", "App", "Open tabs", "1", "main task 0"]);

        state.select_agent("ws-fix-0".into());
        let shapes = left_tabs(&ctx, &mut state, away);
        assert_eq!(texts(&shapes), ["A", "fix-login · App", "Open tabs", "1", "fix-login task 0"]);

        // Without a workspace the list mixes them, and each tab names its own.
        state.selected_workspace_id = None;
        let shapes = left_tabs(&ctx, &mut state, away);
        assert_eq!(
            texts(&shapes),
            ["Open tabs", "2", "main task 0", "App", "fix-login task 0", "fix-login · App"]
        );
    }

    #[test]
    fn group_color_choices_have_accessible_names_and_selection() {
        let (ctx, mut state) = state_with_workspaces(1);
        ctx.enable_accesskit();
        let id = state.tab_groups.create_group(Some("ws-main-0".into()), Some("Shipping".into()));
        let group = state.tab_groups.get(&id).unwrap();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let trigger = ui.allocate_response(Vec2::splat(20.0), Sense::click());
            show_group_menu(ui, &state.palette, group, 1, &trigger);
        });
        let nodes = out.platform_output.accesskit_update.take().unwrap().nodes;
        out.textures_delta.clear();
        for color in TabGroupColor::ALL {
            let node = &nodes.iter()
                .find(|(_, node)| node.role() == egui::accesskit::Role::RadioButton && node.label() == Some(color.label()))
                .expect(color.label()).1;
            let checked = node.is_selected() == Some(true) || node.toggled() == Some(egui::accesskit::Toggled::True);
            assert_eq!(checked, color == group.color);
        }
    }

    #[test]
    fn group_rename_commits_with_enter_and_discards_with_escape() {
        let (ctx, mut state) = state_with_workspaces(1);
        let group = state.tab_groups.create_group(Some("ws-main-0".into()), Some("Shipping".into()));
        let text_positions = |shapes: &[egui::Shape]| {
            shapes.iter().filter_map(|shape| match shape {
                egui::Shape::Text(text) if text.galley.text() == "Shipping" => Some(text.pos + egui::vec2(4.0, 6.0)),
                _ => None,
            }).collect::<Vec<_>>()
        };
        let away = Pos2::new(800.0, 300.0);
        let chip = text_positions(&left_tabs(&ctx, &mut state, away))[0];
        let click = |state: &mut AppState, pos, button| {
            for pressed in [true, false] {
                left_tabs_after(&ctx, state, vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton { pos, button, pressed, modifiers: egui::Modifiers::NONE },
                ]);
            }
        };
        click(&mut state, chip, egui::PointerButton::Secondary);
        let open = left_tabs(&ctx, &mut state, chip);
        assert!(texts(&open).contains(&"Collapse group"));
        let name = *text_positions(&open).last().unwrap();
        assert_ne!(name, chip);
        click(&mut state, name, egui::PointerButton::Primary);
        let edited = left_tabs_after(&ctx, &mut state, vec![egui::Event::Text(" Review".into())]);
        assert!(texts(&edited).contains(&"Collapse group"));
        assert!(texts(&edited).iter().any(|text| text.contains("Review")));
        assert_eq!(state.tab_groups.get(&group).unwrap().name, "Shipping");

        let cancelled = left_tabs_after(&ctx, &mut state, crate::ui::tests::key_press(egui::Key::Escape));
        assert!(!texts(&cancelled).contains(&"Collapse group"));
        assert!(!egui::Popup::is_any_open(&ctx));
        assert_eq!(state.tab_groups.get(&group).unwrap().name, "Shipping");

        let chip = text_positions(&left_tabs(&ctx, &mut state, away))[0];
        click(&mut state, chip, egui::PointerButton::Secondary);
        let open = left_tabs(&ctx, &mut state, chip);
        assert!(texts(&open).contains(&"Collapse group"), "{:?}", texts(&open));
        assert!(ctx.text_edit_focused(), "reopening the group menu focuses the name");
        let edited = left_tabs_after(&ctx, &mut state, vec![egui::Event::Text("Reviewed".into())]);
        assert!(texts(&edited).contains(&"Reviewed"), "{:?}", texts(&edited));
        left_tabs_after(&ctx, &mut state, crate::ui::tests::key_press(egui::Key::Enter));
        assert_eq!(state.tab_groups.get(&group).unwrap().name, "Reviewed");
        assert!(!texts(&left_tabs(&ctx, &mut state, chip)).contains(&"Collapse group"));
    }

    #[test]
    fn left_tabs_follow_sidebar_density_when_it_changes() {
        let (ctx, mut state) = state_with_workspaces(3);
        state.tab_groups.create_group(Some("ws-main-2".into()), None);
        state.agents.get_mut("ws-main-0").unwrap().snapshot.model = Some("test/Model".into());
        for density in DensityPreset::ALL {
            state.config.density = density;
            let shapes = left_tabs(&ctx, &mut state, Pos2::new(900.0, 300.0));
            let top = |label: &str| {
                shapes.iter().find_map(|shape| match shape {
                    egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos.y),
                    _ => None,
                }).expect(label)
            };
            let height = ui_row(density.sidebar_row_height());
            let step = height + density.sidebar_row_spacing();
            let group = ui_row(density.sidebar_row_height().min(32.0));
            assert_eq!(top("main task 1") - top("main task 0"), step, "{density:?}");
            assert_eq!(
                top("main task 2") - top("main task 1"),
                step + density.sidebar_group_gap() + group + density.sidebar_row_spacing(),
                "{density:?}"
            );
            let selected = shapes.iter().find_map(|shape| match shape {
                egui::Shape::Rect(r) if r.rect.width() > 100.0 && r.rect.height() == height => Some(r.rect),
                _ => None,
            }).expect("selected tab");
            assert_eq!(selected.top(), crate::ui::sidebar::BAR_HEIGHT + density.sidebar_section_gap());
            assert_eq!(
                texts(&shapes).iter().any(|label| label.ends_with(" · Model")),
                density.is_two_line_sidebar()
            );
        }
    }

    #[test]
    fn changing_density_keeps_the_selected_side_tab_in_view() {
        let (ctx, mut state) = state_with_workspaces(30);
        state.set_workspace_tab_order((0..30).map(|i| format!("ws-main-{i}")).collect());
        state.select_agent("ws-main-12".into());
        for density in [DensityPreset::Compact, DensityPreset::Comfortable, DensityPreset::Default] {
            state.config.density = density;
            let shapes = left_tabs(&ctx, &mut state, Pos2::new(900.0, 300.0));
            let visible = shapes.iter().any(|shape| match shape {
                egui::Shape::Text(t) if t.galley.text() == "main task 12" => {
                    let bounds = t.visual_bounding_rect();
                    bounds.top() >= crate::ui::sidebar::BAR_HEIGHT && bounds.bottom() <= 400.0
                }
                _ => false,
            });
            assert!(visible, "{density:?}");
        }
    }

    #[test]
    fn mixed_workspace_labels_share_the_title_line_until_comfortable() {
        let (ctx, mut state) = state_with_workspaces(1);
        state.selected_workspace_id = None;
        for density in DensityPreset::ALL {
            state.config.density = density;
            let shapes = left_tabs(&ctx, &mut state, Pos2::new(900.0, 300.0));
            let [title, place] = ["main task 0", "App"].map(|label| {
                shapes.iter().find_map(|shape| match shape {
                    egui::Shape::Text(t) if t.galley.text() == label => Some(t.visual_bounding_rect()),
                    _ => None,
                }).expect(label)
            });
            if density.is_two_line_sidebar() {
                assert!(title.bottom() < place.top());
            } else {
                assert!(title.right() < place.left() && title.y_range().contains(place.center().y));
            }
        }
    }

    #[test]
    fn left_header_keeps_the_project_icon_and_name_before_the_tab_count() {
        let (ctx, mut state) = state_with_workspaces(1);
        crate::media::install_fast_image_loaders(&ctx);
        let ws = state.workspaces.get_mut("ws-main").unwrap();
        ws.project_id = Some("repo".into());
        ws.project_display_name = Some("hexu".into());
        let logo = include_bytes!("../../assets/icons/hexu.svg");
        state.project_icons.insert("repo".into(), ("bytes://repo.svg".into(), logo.as_slice().into()));
        for width in [240.0, 160.0] {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                ui.set_width(width - LEFT_TABS_MARGIN);
                show_left_header(ui, &state, &state.palette, 38);
            });
            out.textures_delta.clear();
            let logo = out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.brush.is_some() => Some(r.rect),
                _ => None,
            }).expect("project logo");
            let [name, title, count] = ["hexu", "Open tabs", "38"].map(|label| {
                out.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => Some(t.visual_bounding_rect()),
                    _ => None,
                }).expect(label)
            });
            assert!(logo.right() < name.left());
            assert!(title.right() < count.left());
            if width == 240.0 {
                assert!(name.right() < title.left());
            } else {
                assert!(name.bottom() < title.top());
            }
        }
    }

    #[test]
    fn a_tab_with_background_work_asks_before_a_click_closes_it() {
        use egui::PointerButton::{Middle, Primary};
        let (ctx, mut state) = state_with_workspaces(1);
        let id = "ws-main-0";
        let shapes = left_tabs(&ctx, &mut state, Pos2::new(900.0, 300.0));
        let height = ui_row(state.config.density.sidebar_row_height());
        let tab = shapes.iter().find_map(|shape| match shape {
            egui::Shape::Rect(shape) if shape.rect.width() > 100.0 && shape.rect.height() == height => Some(shape.rect),
            _ => None,
        });
        let tab = tab.expect("the selected tab");
        let cross = Pos2::new(tab.right() - 14.0, tab.center().y);
        let click = |state: &mut AppState, pos, button| {
            left_tabs(&ctx, state, pos);
            for pressed in [true, false] {
                let event = egui::Event::PointerButton { pos, button, pressed, modifiers: Default::default() };
                left_tabs_after(&ctx, state, vec![event]);
            }
        };
        let work = crate::protocol::BackgroundWorkSummary { count: 1, running_count: None };
        for (pos, button) in [(tab.center(), Middle), (cross, Primary)] {
            state.agents.get_mut(id).expect("the agent").snapshot.background_work = Some(work);
            click(&mut state, pos, button);
            let asked = state.loss_question.take().map(|question| question.removal);
            assert_eq!(asked, Some(crate::loss::Removal::Tab(id.into())), "{button:?}");
            assert!(!state.closed_tabs.contains(id));

            state.agents.get_mut(id).expect("the agent").snapshot.background_work = None;
            click(&mut state, pos, button);
            assert!(state.loss_question.is_none() && state.closed_tabs.contains(id), "{button:?}");
            state.select_agent(id.into());
        }
    }

    #[test]
    fn the_scroll_bar_on_the_left_stays_clear_of_the_close_buttons() {
        let (ctx, mut state) = state_with_workspaces(20);
        let rects = |shapes: &[egui::Shape], fits: &dyn Fn(Rect) -> bool| {
            let rect = |shape: &egui::Shape| match shape {
                egui::Shape::Rect(rect) if fits(rect.rect) => Some(rect.rect),
                _ => None,
            };
            shapes.iter().filter_map(rect).collect::<Vec<_>>()
        };
        let is_bar = |rect: Rect| (1.5..=10.5).contains(&rect.width()) && rect.height() > 40.0;
        let height = ui_row(state.config.density.sidebar_row_height());
        let is_tab = |rect: Rect| rect.width() > 100.0 && rect.height() == height;

        let shapes = left_tabs(&ctx, &mut state, Pos2::new(100.0, 200.0));
        let bar = *rects(&shapes, &is_bar).first().expect("a list this long scrolls");
        let shapes = left_tabs(&ctx, &mut state, bar.center());
        let bar = *rects(&shapes, &is_bar).first().expect("the bar stays below the pointer");
        assert!(bar.width() > 8.0, "the pointer widens it: {bar:?}");
        let tab = *rects(&shapes, &is_tab).first().expect("the selected tab");
        let cross = tab.right() - 14.0 + 7.0;
        assert!(bar.left() > cross, "{bar:?} covers the cross of {tab:?}");
    }

    #[test]
    fn only_a_piece_of_a_tab_that_tells_what_it_is_stays_visible() {
        assert_eq!(cut_piece(120.0), (0.0, FADE));
        assert_eq!(cut_piece(PIECE), (0.0, FADE));
        assert_eq!(cut_piece(20.0), (20.0, 0.0));
        let mut last = 0.0;
        for tenth in 1..600 {
            let visible = tenth as f32 * 0.1;
            let (covered, faded) = cut_piece(visible);
            assert!(covered + faded <= visible, "the tab beside it stays as it is: {visible}");
            assert!((covered - last).abs() < 0.3, "it does not jump while the strip scrolls: {visible}");
            last = covered;
        }
    }

    #[test]
    fn drag_order_keeps_collapsed_members_and_removes_all_copies_of_the_moved_tab() {
        let entries = [
            StripEntry::Tab(Cow::Owned("a".into())),
            StripEntry::Group { group_id: "g".into(), members: Cow::Owned(vec!["c".into(), "b".into()]) },
            StripEntry::Tab(Cow::Owned("a".into())),
        ];
        assert_eq!(flatten_strip(&entries, 4, None), ["a", "c", "b", "a"]);
        assert_eq!(flatten_strip(&entries, 4, Some((0, 1))), ["c", "b", "a", "a"]);
        assert_eq!(move_in_list(&entries, 4, "a", "b", false), ["c", "a", "b"]);
        assert_eq!(move_in_list(&entries, 4, "a", "missing", true), ["c", "b", "a"]);
    }

    #[test]
    fn settled_tab_strip_skips_far_titles_but_can_reveal_the_last_tab() {
        let (ctx, mut state) = state_with_workspaces(256);
        let draw = |state: &mut AppState| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(920.0, 80.0))),
                time: Some(ctx.input(|i| i.time) + 0.1),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let bar = ui.max_rect();
                let palette = state.palette;
                show_tabs(ui, state, &palette, bar, 0.0..=920.0, 40.0);
            });
            out.textures_delta.clear();
            out.shapes.into_iter().map(|s| s.shape).collect::<Vec<_>>()
        };
        for _ in 0..6 {
            draw(&mut state);
        }
        let start = draw(&mut state);
        let first = texts(&start);
        assert!(first.iter().any(|text| text.starts_with("main task 0")));
        assert!(first.len() < 32, "{} texts for a 920 px strip", first.len());
        let last = state.visual_workspace_tabs().pop().unwrap();
        let title = state.agents[&last].snapshot.display_title().to_owned();
        state.select_agent(last);
        for _ in 0..12 {
            draw(&mut state);
        }
        let end = draw(&mut state);
        let final_titles = texts(&end);
        assert!(final_titles.contains(&title.as_str()), "{final_titles:?}");
        assert!(!final_titles.contains(&"main task 0"));
    }

    #[test]
    fn tabs_shrink_from_the_widest_before_the_strip_scrolls() {
        let mut widths = [120.0, 200.0, 220.0];
        assert!(fit_widths(&mut widths, 600.0, NARROWEST));
        assert_eq!(widths, [120.0, 200.0, 220.0]);

        assert!(fit_widths(&mut widths, 448.0, NARROWEST));
        assert_eq!(widths, [120.0, 160.0, 160.0]);

        assert!(!fit_widths(&mut widths, 300.0, NARROWEST));
        assert_eq!(widths, [120.0, NARROWEST, NARROWEST]);
    }

    #[test]
    fn a_tab_narrower_than_the_minimum_keeps_its_width() {
        let mut widths = [80.0, 220.0, 220.0];
        assert!(!fit_widths(&mut widths, 200.0, NARROWEST));
        assert_eq!(widths, [80.0, NARROWEST, NARROWEST]);
    }

    #[test]
    fn collapsed_group_pips_show_the_four_most_urgent_with_repeats() {
        use AgentStatus::*;
        let all = [Idle, Running, Unread, Failed, RateLimited, Failed, NeedsInput, NeedsInput];
        for n in 0..=all.len() {
            let mut expected = all[..n].to_vec();
            expected.sort();
            assert!(group_pips(all[..n].iter().copied()).eq(expected.into_iter().take(4)));
        }
        let mut visits = 0;
        assert_eq!(group_pips(std::iter::repeat_n(NeedsInput, 10_000).inspect(|_| visits += 1)).count(), 4);
        assert_eq!(visits, 4);
    }

    #[test]
    fn an_arrow_reports_only_tabs_that_want_a_look() {
        use AgentStatus::{Failed, Idle, NeedsInput, Running, Unread};
        assert_eq!(urgent([Idle, Running].into_iter()), None);
        assert_eq!(urgent([Unread, Failed, Running].into_iter()), Some(Failed));
        assert_eq!(urgent([Unread, NeedsInput].into_iter()), Some(NeedsInput));
        let mut visits = 0;
        let statuses = std::iter::repeat_n(NeedsInput, 10_000).inspect(|_| visits += 1);
        assert_eq!(urgent(statuses), Some(NeedsInput));
        assert_eq!(visits, 1);
    }

    #[test]
    fn a_tab_card_shows_the_markdown_of_the_last_reply_as_text() {
        let (_ctx, mut state) = state_with_workspaces(1);
        let mut last_reply = |text: &str| {
            let mut tl = AgentTimeline::new("ws-main-0");
            let item = TimelineItem::AssistantMessage { text: text.into(), message_id: None };
            tl.push_item(item, "2026-12-29T10:00:00Z", Some(1));
            state.timelines.insert("ws-main-0".into(), tl);
            latest_tab_snippet(&state, "ws-main-0").map(|snippet| snippet.body)
        };
        assert_eq!(
            last_reply("**Meet Afterburner.** A new theme"),
            Some(vec![
                InlineSpan::Bold("Meet Afterburner.".into()),
                InlineSpan::Text(" A new theme".into()),
            ])
        );
        assert_eq!(last_reply("```\nls\n```"), Some(vec![InlineSpan::Text("ls".into())]));
    }

    #[test]
    fn clean_snippet_collapses_whitespace_and_strips_markdown_markers() {
        assert_eq!(
            clean_snippet("## Summary\n\nFixed `tab_drag`   handling\tin `tabs.rs`.", 120),
            "Summary Fixed tab_drag handling in tabs.rs."
        );
        assert_eq!(clean_snippet("abcdefghij", 5), "abcde…");
        assert_eq!(clean_snippet("Fix #42\n#43 too", 120), "Fix #42 #43 too");
    }

    #[test]
    fn idle_agent_with_stale_running_tool_does_not_show_running_snippet() {
        let (_ctx, mut state) = state_with_workspaces(1);
        let id = "ws-main-0";
        let mut tl = AgentTimeline::new(id);
        tl.push_item(
            TimelineItem::AssistantMessage { text: "Finished reply".into(), message_id: None },
            "2026-12-29T10:00:00Z",
            Some(1),
        );
        tl.push_item(
            TimelineItem::ToolCall {
                call_id: "stale-call".into(),
                name: "shell".into(),
                mcp: None,
                status: "running".into(),
                error: None,
                detail: None,
                metadata: None,
            },
            "2026-12-29T10:00:01Z",
            Some(2),
        );
        state.timelines.insert(id.into(), tl);

        // Idle agent must NOT render a fake "Running shell" snippet from stale tool rows.
        state.agents.get_mut(id).unwrap().snapshot.status = "idle".into();
        let idle_snippet = latest_tab_snippet(&state, id).expect("assistant fallback");
        assert_eq!(idle_snippet.tone, SnippetTone::Normal);
        assert_eq!(idle_snippet.prefix, None);
        assert_eq!(idle_snippet.body, vec![InlineSpan::Text("Finished reply".into())]);

        // Running agent DOES render the active tool snippet.
        state.agents.get_mut(id).unwrap().snapshot.status = "running".into();
        let running_snippet = latest_tab_snippet(&state, id).expect("running tool snippet");
        assert_eq!(running_snippet.tone, SnippetTone::Running);
        assert_eq!(running_snippet.prefix.as_deref(), Some("Running Shell"));
    }

    #[test]
    fn left_tabs_rail_pins_manager_at_top_outside_scroll_even_with_zero_tabs() {
        let (ctx, mut state) = state_with_workspaces(0);
        state.connection = crate::state::ConnectionState::Connected(Default::default());
        state.plugins.push(crate::plugins::PluginListItem {
            id: crate::manager::PLUGIN.into(),
            name: Some("Hexu Manager".into()),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
        assert!(state.manager_row_visible());

        for view in [ActiveView::Conversation, ActiveView::Settings, ActiveView::Processes] {
            state.active_view = view;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                    ..Default::default()
                },
                |ui| {
                    show_left_tabs(ui, &mut state);
                },
            );
            out.textures_delta.clear();
            let texts: Vec<String> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
            assert!(
                texts.iter().any(|t| t == "Manager"),
                "side-tab view must render pinned Manager row in {view:?}: {texts:?}"
            );
        }
    }

    #[test]
    fn tab_context_menu_only_lists_current_workspace_groups() {
        let (ctx, mut state) = state_with_workspaces(4);
        let group_a = state.tab_groups.create_group(Some("ws-main-1".into()), Some("Alpha".into()));
        let group_a_shared = state.tab_groups.create_group(Some("ws-main-2".into()), Some("Shared".into()));
        let group_b_shared = state.tab_groups.create_group(Some("ws-fix-0".into()), Some("Shared".into()));
        let group_b_beta = state.tab_groups.create_group(Some("ws-fix-1".into()), Some("Beta".into()));
        let _group_empty = state.tab_groups.create_group(None, Some("Empty".into()));
        let _group_stale = state.tab_groups.create_group(Some("deleted-tab".into()), Some("Stale".into()));
        let _group_closed = state.tab_groups.create_group(Some("ws-main-3".into()), Some("Closed".into()));
        state.closed_tabs.insert("ws-main-3".into());

        let text_center = |shapes: &[egui::Shape], label: &str| {
            shapes.iter().find_map(|shape| match shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
        };
        let click = |state: &mut AppState, pos, button| {
            for pressed in [true, false] {
                left_tabs_after(&ctx, state, vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton { pos, button, pressed, modifiers: egui::Modifiers::NONE },
                ]);
            }
        };
        let away = Pos2::new(800.0, 300.0);

        // Open context menu on ungrouped tab in Workspace A (`ws-main`).
        let tab_pos = text_center(&left_tabs(&ctx, &mut state, away), "main task 0").unwrap();
        click(&mut state, tab_pos, egui::PointerButton::Secondary);
        let menu = left_tabs(&ctx, &mut state, tab_pos);
        let labels = texts(&menu);
        assert!(labels.contains(&"Add tab to new group"), "{labels:?}");
        assert_eq!(labels.iter().filter(|&&t| t == "Add to Alpha").count(), 1, "{labels:?}");
        assert_eq!(labels.iter().filter(|&&t| t == "Add to Shared").count(), 1, "{labels:?}");
        for forbidden in ["Add to Beta", "Add to Empty", "Add to Stale", "Add to Closed", "Remove from group"] {
            assert!(!labels.contains(&forbidden), "unexpected {forbidden:?} in {labels:?}");
        }

        // Move tab into current-workspace "Shared" group; Workspace B groups remain intact.
        let shared_pos = text_center(&menu, "Add to Shared").unwrap();
        click(&mut state, shared_pos, egui::PointerButton::Primary);
        assert_eq!(state.tab_groups.group_of("ws-main-0").map(|g| g.id.as_str()), Some(group_a_shared.as_str()));
        assert_eq!(state.tab_groups.get(&group_b_shared).unwrap().members, ["ws-fix-0"]);
        assert_eq!(state.tab_groups.get(&group_b_beta).unwrap().members, ["ws-fix-1"]);

        // Reopen context menu on the now-grouped tab: own group and Workspace B's duplicate are excluded.
        let tab_pos = text_center(&left_tabs(&ctx, &mut state, away), "main task 0").unwrap();
        click(&mut state, tab_pos, egui::PointerButton::Secondary);
        let menu = left_tabs(&ctx, &mut state, tab_pos);
        let labels = texts(&menu);
        assert!(labels.contains(&"Add to Alpha"), "{labels:?}");
        assert!(!labels.contains(&"Add to Shared"), "{labels:?}");
        assert!(!labels.contains(&"Add to Beta"), "{labels:?}");
        assert!(labels.contains(&"Remove from group"), "{labels:?}");

        // Remove tab from group; other members and Workspace B groups stay intact.
        let remove_pos = text_center(&menu, "Remove from group").unwrap();
        click(&mut state, remove_pos, egui::PointerButton::Primary);
        assert!(state.tab_groups.group_of("ws-main-0").is_none());
        assert_eq!(state.tab_groups.get(&group_a).unwrap().members, ["ws-main-1"]);
        assert_eq!(state.tab_groups.get(&group_a_shared).unwrap().members, ["ws-main-2"]);
        assert_eq!(state.tab_groups.get(&group_b_shared).unwrap().members, ["ws-fix-0"]);
        assert_eq!(state.tab_groups.get(&group_b_beta).unwrap().members, ["ws-fix-1"]);

        // Switch to Workspace B (`ws-fix`): only Workspace B's groups are offered.
        state.select_agent("ws-fix-2".into());
        let tab_pos = text_center(&left_tabs(&ctx, &mut state, away), "fix-login task 2").unwrap();
        click(&mut state, tab_pos, egui::PointerButton::Secondary);
        let menu = left_tabs(&ctx, &mut state, tab_pos);
        let labels = texts(&menu);
        assert_eq!(labels.iter().filter(|&&t| t == "Add to Shared").count(), 1, "{labels:?}");
        assert_eq!(labels.iter().filter(|&&t| t == "Add to Beta").count(), 1, "{labels:?}");
        assert!(!labels.contains(&"Add to Alpha"), "{labels:?}");
    }

    #[test]
    fn group_menu_counts_only_current_workspace_members_when_filtered() {
        let (ctx, mut state) = state_with_workspaces(2);
        let group = state.tab_groups.create_group(Some("ws-main-0".into()), Some("Shipping".into()));
        state.tab_groups.add_tab("ws-fix-0", &group);
        state.filter_open_tabs = true;
        state.sidebar_filter = "main task 0".into();

        let text_center = |shapes: &[egui::Shape], label: &str| {
            shapes.iter().find_map(|shape| match shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
        };
        let click = |state: &mut AppState, pos, button| {
            for pressed in [true, false] {
                left_tabs_after(&ctx, state, vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton { pos, button, pressed, modifiers: egui::Modifiers::NONE },
                ]);
            }
        };
        let away = Pos2::new(800.0, 300.0);

        let chip = text_center(&left_tabs(&ctx, &mut state, away), "Shipping").unwrap();
        click(&mut state, chip, egui::PointerButton::Secondary);
        let menu = left_tabs(&ctx, &mut state, chip);
        let labels = texts(&menu);
        assert!(labels.contains(&"Collapse group"), "{labels:?}");
        assert!(!labels.contains(&"Multi-send to group"), "{labels:?}");

        // Close popup, add a second open tab from the current workspace, and verify layout/multi-send appear.
        left_tabs_after(&ctx, &mut state, crate::ui::tests::key_press(egui::Key::Escape));
        state.tab_groups.add_tab("ws-main-1", &group);
        let chip = text_center(&left_tabs(&ctx, &mut state, away), "Shipping").unwrap();
        click(&mut state, chip, egui::PointerButton::Secondary);
        let menu = left_tabs(&ctx, &mut state, chip);
        let labels = texts(&menu);
        assert!(labels.contains(&"Multi-send to group"), "{labels:?}");
    }

    #[test]
    fn left_tabs_virtualize_long_lists_and_reveal_the_last_tab() {
        let (ctx, mut state) = state_with_workspaces(256);
        let away = Pos2::new(900.0, 300.0);
        let start = left_tabs(&ctx, &mut state, away);
        let first = texts(&start);
        assert!(first.contains(&"main task 0"), "{first:?}");
        assert!(first.len() < 32, "{} texts for a 400 px left tab list", first.len());

        let last = state.visual_workspace_tabs().pop().unwrap();
        let title = state.agents[&last].snapshot.display_title().to_owned();
        state.select_agent(last);
        let end = left_tabs(&ctx, &mut state, away);
        let final_titles = texts(&end);
        assert!(final_titles.contains(&title.as_str()), "{final_titles:?}");
        assert!(!final_titles.contains(&"main task 0"), "{final_titles:?}");
    }

    #[test]
    fn all_tabs_overflow_menu_virtualizes_visible_rows() {
        let (ctx, mut state) = state_with_workspaces(256);
        let draw = |state: &mut AppState, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(920.0, 500.0))),
                time: Some(ctx.input(|i| i.time) + 0.05),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let bar = Rect::from_min_size(Pos2::ZERO, Vec2::new(920.0, 40.0));
                let palette = state.palette;
                show_tabs(ui, state, &palette, bar, 0.0..=920.0, 20.0);
            });
            out.textures_delta.clear();
            out.shapes.into_iter().map(|s| s.shape).collect::<Vec<_>>()
        };
        draw(&mut state, Vec::new());
        // Click the overflow menu button at the right end of the strip (`right - CONTROL * 0.5`).
        let btn = Pos2::new(920.0 - CONTROL * 0.5, 20.0);
        draw(&mut state, vec![egui::Event::PointerMoved(btn)]);
        for pressed in [true, false] {
            draw(
                &mut state,
                vec![egui::Event::PointerButton {
                    pos: btn,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        let open_shapes = draw(&mut state, Vec::new());
        assert!(egui::Popup::is_any_open(&ctx), "all-tabs overflow popup should be open");
        let labels = texts(&open_shapes);
        assert!(labels.contains(&"main task 0"), "{labels:?}");
        assert!(
            labels.len() < 48,
            "overflow menu must virtualize rows, got {} texts",
            labels.len()
        );
    }
}
