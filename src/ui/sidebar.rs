mod footer;
mod themes;
pub(super) mod tools;

use crate::config::{SidebarSection, ToolCategory};

use super::command_center::Page;

use crate::ask::{Ask, RenameTarget};
use crate::config::{AlertMode, DensityPreset, SavedHost, SidebarSort, SidebarTrailing};
use crate::diff_cache::format_file_size;
use crate::display::{home_relative, relative_time};
use crate::flow;
use crate::frame_stats::{FrameStats, TRAFFIC_PREVIEW_SECONDS};
use crate::fs_stats::format_compact_count;
use crate::motion::{self, Pill, ZenControl};
use crate::pane::{self, Pane, Part};
use crate::plugin_aot;
use crate::icons::Icon;
use crate::keybindings::ShortcutAction;
use crate::session::{kept_scroll, list_id, recall, remember};
use crate::sidebar_tree::{SidebarRow, SidebarRowKind, SidebarTree, identity_initial};
use crate::protocol::{AgentStatus, HostStatus};
use crate::state::{ActiveView, AppState, CommandScope, ConnectionState, SidebarGrouping, SidebarHoverTarget};
use crate::theme::{Palette, identity_color, ui_font, ui_px, ui_row};
use crate::toast::Toast;
use crate::ui::composer::DraggedSession;
use crate::ui::fit::{self, FitPanel};
use crate::ui::help;
use crate::ui::processes::paint_cpu_use;
use crate::ui::pull_request::{is_web_link, paint_sidebar_mark};
use crate::ui::settings;
use crate::ui::subagents::state_color;
use crate::ui::timeline::paint_diff_stats;
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, FxHasher, IconButton, MenuRow, TextButton, Tone, cached_no_wrap_galley,
    confirm_removal, context_menu, paint_hairline,
    has_open_menu, hover_fill, lines_tooltip, menu_row, menu_separator, muted, paint_cached_text, paint_hover, paint_icon, paint_project_icon,
    paint_status_badge, paint_status_indicator, paint_truncated_text, paint_vertical_rule, paint_waiting_ring, pointer_in, row_galley_top, scroll_into_view, search_field,
    menu_caption,
};
use egui::{Align2, CornerRadius, Pos2, Rangef, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;
use std::hash::{Hash, Hasher};

/// Panel header height including the bottom rule.
pub const BAR_HEIGHT: f32 = 40.0;

/// How much lower a header has its controls in the classic Windows themes, whose tabs stand on a
/// sheet.
const CLASSIC_DROP: f32 = 3.0;

/// The centre line of a header above its hairline. Controls around it start on whole pixels.
pub fn bar_center(ui: &Ui, bar: Rect) -> f32 {
    let scale = ui.pixels_per_point();
    let half = CONTROL_HEIGHT * 0.5;
    let drop = if crate::win2k::is_active() || crate::winxp::is_active() || crate::macos9::is_active() || crate::nextstep::is_active() { CLASSIC_DROP } else { 0.0 };
    ((bar.top() + (BAR_HEIGHT - 1.0) * 0.5 - half + drop) * scale).round() / scale + half
}

/// The bottom of the header that has a control with this centre.
pub fn bar_bottom(ui: &Ui, center: f32) -> f32 {
    center - bar_center(ui, Rect::ZERO) + BAR_HEIGHT
}
const FOOTER_CONTROLS_HEIGHT: f32 = 48.0;
/// The row of the host button, the connection status and the bell, where the footer is too narrow
/// to have them beside the other buttons.
const FOOTER_STATUS_HEIGHT: f32 = 26.0;

fn footer_height(separate_status: bool) -> f32 {
    FOOTER_CONTROLS_HEIGHT + if separate_status { ui_row(FOOTER_STATUS_HEIGHT) } else { 0.0 }
}

/// Rows are inset from the panel edge so their hover fill has a margin.
const ROW_INSET_X: f32 = 8.0;
/// Primary icon column center (nav, projects, top-level workspaces).
pub const ICON_COLUMN_X: f32 = 24.0;
/// Left edge of the text beside that column.
const TEXT_COLUMN_X: f32 = 40.0;
const TRAILING_X: f32 = 16.0;
/// How far the pages below "Tools" stand in.
const TOOL_INDENT: f32 = 10.0;
const INDENT_STEP: f32 = 16.0;

/// What a click in the workspace list asks for, applied after the list is drawn.
#[derive(Default)]
struct ListActions {
    rename: Option<(RenameTarget, String)>,
    open_workspace: Option<String>,
    open_agent: Option<String>,
    open_provider_subagent: Option<(String, String)>,
    archive_provider_subagent: Option<(String, String)>,
    beside: Option<String>,
    close_tab: Option<String>,
    new_agent_in_workspace: Option<String>,
    new_workspace_in_dir: Option<String>,
    archive_workspace: Option<String>,
    /// Project ID and name.
    remove_project: Option<(String, String)>,
    archive_agent: Option<String>,
    toggle_pin_workspace: Option<String>,
    reorder_pin: Option<(String, String, bool)>,
    toggle_pin_agent: Option<String>,
    toggle_group: Option<String>,
    copy_dir: Option<String>,
    copy_id: Option<String>,
    copy_branch: Option<String>,
    open_dir: Option<String>,
    mark_workspace_read: Option<String>,
    mark_workspace_unread: Option<String>,
    /// The name of a focus set, and the project or workspace to add or take out.
    toggle_focus: Option<(String, String)>,
    /// The name of a new focus set and its first member.
    new_focus: Option<(String, String)>,
    hovered: Option<(egui::Id, SidebarHoverTarget)>,
}

/// Renders the left sidebar from the caller's cached `tree`.
pub fn show_left_sidebar(ui: &mut Ui, state: &mut AppState, tree: &mut SidebarTree) {
    show_sidebar(ui, state, tree, false);
}

pub fn show_sidebar(ui: &mut Ui, state: &mut AppState, tree: &mut SidebarTree, full_width: bool) {
    let p = state.palette;
    let width = state.left_sidebar_width;
    let visibility = if full_width { 1.0 } else { state.zen_panels.visibility() };
    // The controls that move to the bar of Zen Mode are painted on their way there.
    let controls = full_width || !state.zen_panels.flying();
    let has_graph = !motion::is_calm() || state.zen_panels.flying();
    let normal_left = ui.available_rect_before_wrap().left();
    let sidebar_key = if full_width {
        0
    } else {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = crate::ui::widgets::FxHasher::default();
        controls.hash(&mut h);
        has_graph.hash(&mut h);
        (state.active_view as u8).hash(&mut h);
        state.selected_workspace_id.hash(&mut h);
        state.selected_agent_id.hash(&mut h);
        state.viewing_provider_subagent.hash(&mut h);
        state.workspaces_version.hash(&mut h);
        state.agents_version.hash(&mut h);
        state.provider_subagents_version.hash(&mut h);
        state.project_icons_version.hash(&mut h);
        state.command_center.open.hash(&mut h);
        state.inbox_open.hash(&mut h);
        state.working_open.hash(&mut h);
        state.tools_open.hash(&mut h);
        state.config.sidebar.hash(&mut h);
        state.config.manager_pinned.hash(&mut h);
        state.config.manager_name.hash(&mut h);
        state.selected_aot_screen.hash(&mut h);
        state.sidebar_navigation_height.map(f32::to_bits).hash(&mut h);
        state.filter_open_tabs.hash(&mut h);
        state.sidebar_filter.hash(&mut h);
        state.focus_set.hash(&mut h);
        state.config.focus_sets.len().hash(&mut h);
        state.active_focus_set().map(|s| (&s.name, s.members.len())).hash(&mut h);
        (state.sidebar_grouping as u8).hash(&mut h);
        (state.config.sidebar_sort as u8).hash(&mut h);
        (state.config.sidebar_trailing as u8).hash(&mut h);
        state.config.sidebar_show_agents.hash(&mut h);
        (state.config.workspace_names as u8).hash(&mut h);
        state.config.bundle_workspaces.hash(&mut h);
        state.config.nested_workspaces.hash(&mut h);
        state.config.list_subagents.hash(&mut h);
        state.config.builtin_plugin_uis.enabled.hash(&mut h);
        state.config.builtin_plugin_uis.yolo.hash(&mut h);
        state.config.experimental_aot_plugins.hash(&mut h);
        state.config.disabled_plugin_uis.len().hash(&mut h);
        state.plugins_listed.hash(&mut h);
        state.plugins.len().hash(&mut h);
        state.config.show_cpu_use.hash(&mut h);
        state.bug_reports.waiting().hash(&mut h);
        state.collapsed_groups.len().hash(&mut h);
        state.pinned_ids.len().hash(&mut h);
        state.config.timeline_tasks.sidebar_tasks_card.hash(&mut h);
        state.config.timeline_tasks.use_sidebar_tasks_card().hash(&mut h);
        (state.config.density as u8).hash(&mut h);
        state.config.ui_font_size.to_bits().hash(&mut h);
        state.open_tabs.len().hash(&mut h);
        state.tab_groups.groups.len().hash(&mut h);
        state.schedules.items.len().hash(&mut h);
        state.update_toast.covers.to_bits().hash(&mut h);
        state.update_ready.hash(&mut h);
        state.yolo_mode.hash(&mut h);
        state.yolo_until.hash(&mut h);
        state.yolo_total_approved.hash(&mut h);
        state.config.zen_mode.hash(&mut h);
        (state.config.alert_mode() as u8).hash(&mut h);
        state.config.clipboard_sync.enabled.hash(&mut h);
        state.features().clipboard_sync.hash(&mut h);
        state.clipboard_sync.paused.hash(&mut h);
        state.reconnecting.hash(&mut h);
        state.daemon_url.hash(&mut h);
        footer::host_name(state).hash(&mut h);
        connection_status(state).hash(&mut h);
        state.vibe.active.hash(&mut h);
        state.vibe.shows_dock_orb().hash(&mut h);
        super::vibe::orb_listening(state).hash(&mut h);
        state.manager.ensuring.hash(&mut h);
        state.manager.error.is_some().hash(&mut h);
        state.manager.agent_id.as_deref().hash(&mut h);
        state.manager.memory_count.hash(&mut h);
        state.manager_agent_status().map(|s| s as u8).hash(&mut h);
        h.finish()
    };
    let mut body = |ui: &mut Ui| {
        let home_dx = normal_left - ui.max_rect().left();
        if !full_width {
            state.left_sidebar_width = ui.max_rect().width() + 1.0;
        }
        let initial_view = state.active_view;
        ui.spacing_mut().item_spacing = Vec2::ZERO;

        let density = state.config.density;
        let section_gap = density.sidebar_section_gap();
        let compact = density == DensityPreset::Compact;
        // One for the pages and the list, so that it can move from one to the other.
        let pill = Pill::new(ui, egui::Id::unique("sidebar_pill"));
        let part = |name: &str| Part::new(Pane::Sidebar, egui::Id::unique(("sidebar_part", name)));
        if !full_width {
            let key = header_part_key(state);
            pane::row(ui, Part { key, ..part("header") }, |ui| {
                show_header(ui, state, &p, home_dx, controls);
                0.0
            });
        }
        ui.add_space(section_gap);
        // Keep leading cards fixed. Cards moved below a fold scroll with that fold.
        let order = state.config.sidebar.order;
        let fixed = order.iter().take_while(|s| matches!(s, SidebarSection::Manager | SidebarSection::Tasks)).count();
        for &section in &order[..fixed] {
            show_card(ui, state, &p, &pill, section);
        }
        let separate_status = ui.max_rect().width() < 320.0 + ui_row(185.0);
        let footer_height = footer_height(separate_status);
        let search_extra = if state.sidebar_filter.trim().is_empty() {
            0.0
        } else {
            4.0 + ui_row(26.0)
        };
        let search_gap = if compact { 2.0 } else { 6.0 };
        let list_gap = if compact { 0.0 } else { 2.0 };
        let nav_row = ui_row(density.sidebar_nav_row_height());
        let list_well = if p.win2k || p.winxp || p.macos9 || p.nextstep { 4.0 } else { 0.0 };
        let search_height = ui_row(CONTROL_HEIGHT) + search_extra + search_gap + 6.0;
        let workspace_min = 2.0 * section_gap + 1.0
            + search_height
            + nav_row + list_gap + list_well + 2.0 * ui_row(density.sidebar_row_height())
            + density.sidebar_row_spacing();
        let available = ui.available_height();
        let scale = ui.pixels_per_point();
        let bounds = navigation_bounds(
            available - footer_height - state.update_toast.covers,
            workspace_min,
            nav_row,
            scale,
        );
        let default_height = if full_width {
            (available * 0.30).min(224.0)
        } else {
            let share = if state.tools_open && compact { 0.49 } else { 0.52 };
            (available * share).min(480.0)
        };
        let nav_height = state.sidebar_navigation_height.unwrap_or(default_height.max(64.0));
        let nav_height = bounds.clamp((nav_height * scale).round() / scale);
        let nav_top = ui.cursor().top();
        let mut actions = ListActions::default();
        let nav = egui::ScrollArea::vertical()
            .id_salt("agent_navigation")
            .min_scrolled_height(0.0)
            .max_height(nav_height)
            .show(ui, |ui| {
                // A click opens a page after its row was drawn, which is then revealed in the next frame.
                let page = open_page(state);
                if !state.config.sidebar.pinned_tools.is_empty() {
                    show_nav(ui, state, &p, &pill, &mut actions, true);
                }
                for &section in &order[fixed..] {
                    match section {
                        SidebarSection::Manager | SidebarSection::Tasks => show_card(ui, state, &p, &pill, section),
                        SidebarSection::Inbox if state.config.sidebar.inbox.visible => {
                            show_attention(ui, state, &p, &pill, &mut actions, true);
                        }
                        SidebarSection::Working if state.config.sidebar.working.visible => {
                            show_attention(ui, state, &p, &pill, &mut actions, false);
                        }
                        SidebarSection::Tools if state.config.sidebar.tools.visible => {
                            show_tools(ui, state, &p, &pill, &mut actions);
                        }
                        _ => {}
                    }
                }
                reveal_page(ui, page, &pill);
            });
        let height = ((ui.cursor().top() - nav_top) * scale).round() / scale;
        let max = bounds.max.min((nav.content_size.y * scale).round() / scale);
        let bounds = Rangef::new(bounds.min.min(max), max);
        ui.add_space(section_gap);
        if show_navigation_splitter(ui, &p, height, bounds, &mut state.sidebar_navigation_height) {
            state.changes.pane(Pane::Sidebar);
            ui.request_repaint();
        }
        ui.add_space(section_gap);
        // Pinned above the footer. Painted before the list so that typing filters in the same frame.
        let bottom = ui.max_rect().bottom() - footer_height;
        let search = Rect::from_min_max(
            Pos2::new(ui.max_rect().left(), (bottom - search_height).max(ui.cursor().top())),
            Pos2::new(ui.max_rect().right(), bottom),
        );
        // A child of its own, which leaves the cursor above the list.
        let mut field_ui = ui.new_child(egui::UiBuilder::new().max_rect(search));
        pane::area(&mut field_ui, Part { place: search, ..part("search") }, |ui| {
            ui.add_space(search_gap);
            inset(ui, |ui| {
                // Above the field, so that the field stays in place while it is typed in.
                if search_extra > 0.0 {
                    show_tab_filter(ui, state, &p);
                    ui.add_space(4.0);
                }
                let width = ui.available_width();
                let hint = "Filter workspaces";
                let filter = &mut state.sidebar_filter;
                let field = search_field(ui, &p, "sidebar_filter", filter, hint, width);
                ui.data_mut(|d| d.insert_temp(filter_field_key(), field.id));
                if field.changed() {
                    tree.mark_dirty();
                }
            });
        });
        // The tab filter gets its room in the next frame.
        if (search_extra > 0.0) == state.sidebar_filter.trim().is_empty() {
            ui.request_repaint();
        }
        // Header displays match count and grouping toggle.
        tree.ensure_fresh(state, state.use_builtin_nested_workspaces());
        let list_header_key = list_header_part_key(state, tree, full_width);
        pane::row(ui, Part { key: list_header_key, ..part("list_header") }, |ui| {
            show_list_header(ui, state, tree, &p, full_width);
            0.0
        });
        ui.add_space(list_gap);

        tree.ensure_fresh(state, state.use_builtin_nested_workspaces());
        let list = Rect::from_min_max(
            ui.cursor().min,
            Pos2::new(
                ui.max_rect().right(),
                search.top().max(ui.cursor().top()),
            ),
        );
        state.update_toast.sidebar = Some(list);
        let list = list.with_max_y((list.bottom() - state.update_toast.covers).max(list.top()));
        let list = if list.height() > 4.0 && list.width() > 8.0 {
            if p.win2k {
                let well = list.shrink2(Vec2::new(4.0, 0.0));
                crate::win2k::paint_bevel(ui.painter(), well, crate::win2k::WINDOW, crate::win2k::Edge::Sunken);
                well.shrink(2.0)
            } else if p.macos9 {
                let well = list.shrink2(Vec2::new(4.0, 0.0));
                crate::macos9::field(ui.painter(), well, false, false);
                well.shrink(2.0)
            } else if p.nextstep {
                let well = list.shrink2(Vec2::new(4.0, 0.0));
                crate::nextstep::frame(ui.painter(), well, p.surface_sidebar, crate::win2k::Edge::Sunken);
                well.shrink(2.0)
            } else if p.winxp {
                let well = list.shrink2(Vec2::new(4.0, 0.0));
                crate::winxp::paint_well(ui.painter(), well);
                well.shrink(2.0)
            } else {
                list
            }
        } else {
            list
        };
        ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
            ui.set_clip_rect(list.intersect(ui.clip_rect()));
            if tree.rows().is_empty() {
                show_empty_list(ui, state, tree, &p);
            } else {
                show_list(ui, state, tree, &p, &pill, &mut actions);
            }
        });
        pill.paint_styled(ui, &p, if compact { 5 } else { 6 }, p.surface_sidebar_selected);
        let hovered = actions.hovered.take().filter(|_| !ui.input(|input| input.pointer.any_down()));
        state.prefetch_hovered_sidebar(ui.ctx(), hovered);
        let open = actions.open_agent.is_some() || actions.open_workspace.is_some() || actions.beside.is_some();
        apply_actions(ui.ctx(), state, tree, actions);

        let footer = Rect::from_min_max(
            Pos2::new(ui.max_rect().left(), ui.max_rect().bottom() - footer_height),
            ui.max_rect().max,
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(footer), |ui| {
            let key = footer_part_key(state, separate_status, controls, has_graph);
            pane::area(ui, Part { place: footer, key, ..part("footer") }, |ui| {
                show_footer(ui, state, &p, separate_status, home_dx, controls);
            });
        });
        if full_width && (open || state.active_view != initial_view) {
            state.show_left_sidebar = false;
            ui.ctx().request_repaint();
        }
    };
    if full_width {
        let visible = ui.available_rect_before_wrap().intersect(ui.clip_rect());
        body(ui);
        if visible.is_positive() && state.show_left_sidebar {
            state.sidebar_drop_rect = Some(visible);
        }
    } else {
        let id = "paseo_left_sidebar";
        let frame = egui::Frame::new()
            .fill(if p.glass.is_some() { egui::Color32::TRANSPARENT } else { p.surface_sidebar })
            .inner_margin(egui::Margin { right: 1, ..egui::Margin::ZERO });
        let panel = egui::Panel::left(id)
            .default_size(width)
            .show_separator_line(false)
            .frame(frame);
        let dock_rect = FitPanel { id, panel, widths: Rangef::new(220.0, 600.0) }
            .show_dock(ui, fit::DockEdge::Left, width, frame, visibility, |ui| {
                pane::show_sliding(ui, Pane::Sidebar, sidebar_key, ui.max_rect(), |ui| {
                    body(ui);
                    0.0
                })
            });
        let visible = dock_rect.intersect(ui.clip_rect());
        if state.show_left_sidebar && visible.width() >= 80.0 && visible.height() >= 80.0 {
            state.sidebar_drop_rect = Some(visible);
        }
    }
}

fn show_card(ui: &mut Ui, state: &mut AppState, p: &Palette, pill: &Pill, section: SidebarSection) {
    let section_gap = state.config.density.sidebar_section_gap();
    let part = |name: &str| Part::new(Pane::Sidebar, egui::Id::unique(("sidebar_part", name)));
    if section == SidebarSection::Manager && state.manager_row_visible() {
        let selected = state.is_manager_chat_selected();
        let status = state.manager_agent_status();
        let live = selected
            || state.manager.ensuring
            || matches!(status, Some(AgentStatus::Running));
        let key = manager_row_key(state);
        let mut mgr_action = None;
        pane::row(ui, Part { key, live, ..part("pinned_manager") }, |ui| {
            mgr_action = show_pinned_manager_row(ui, state, p, Some(pill), ROW_INSET_X);
            0.0
        });
        match mgr_action {
            Some(PinnedManagerAction::Unpin) => state.set_manager_pinned(false),
            Some(PinnedManagerAction::Rename) => state.open_manager_rename(),
            Some(PinnedManagerAction::OpenBeside) => state.open_manager_beside(),
            Some(PinnedManagerAction::Open) => state.open_manager_chat(),
            None => {}
        }
        ui.add_space(section_gap);
    }
    if section == SidebarSection::Tasks && state.config.timeline_tasks.use_sidebar_tasks_card() {
        pane::row(ui, part("tasks_card"), |ui| {
            inset(ui, |ui| {
                super::timeline_tasks::show_sidebar_tasks_card(ui, state, p);
            });
            0.0
        });
        ui.add_space(section_gap);
    }
}

fn navigation_bounds(available: f32, workspace_min: f32, nav_row: f32, scale: f32) -> Rangef {
    let max = ((available - workspace_min) * scale).floor().max(0.0) / scale;
    Rangef::new(((nav_row * scale).ceil() / scale).min(max), max)
}

fn show_navigation_splitter(
    ui: &mut Ui,
    p: &Palette,
    height: f32,
    bounds: Rangef,
    preferred: &mut Option<f32>,
) -> bool {
    let (rule, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    let id = ui.make_persistent_id("navigation_splitter");
    let mut response = ui
        .interact(rule.expand2(Vec2::new(0.0, 4.0)), id, Sense::click_and_drag())
        .on_hover_and_drag_cursor(egui::CursorIcon::ResizeVertical);
    let before = *preferred;
    let grab_id = id.with("grab_offset");
    let dragging = response.dragged_by(egui::PointerButton::Primary);

    if response.drag_started_by(egui::PointerButton::Primary) {
        response.request_focus();
        if let (Some(pos), Some(delta)) = (response.interact_pointer_pos(), response.total_drag_delta()) {
            ui.data_mut(|d| d.insert_temp(grab_id, pos.y - delta.y - rule.center().y));
        }
    }

    let mut delta = 0.0;
    if (dragging || response.drag_stopped_by(egui::PointerButton::Primary))
        && let Some(pos) = response.interact_pointer_pos()
        && let Some(grab) = ui.data(|d| d.get_temp::<f32>(grab_id))
    {
        delta = pos.y - rule.center().y - grab;
    }
    if response.drag_stopped() {
        ui.data_mut(|d| d.remove::<f32>(grab_id));
    }
    if response.has_focus() {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(id, egui::EventFilter { vertical_arrows: true, ..Default::default() });
        });
        delta += 8.0 * ui.input_mut(|input| {
            let up = input.count_and_consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp);
            let down = input.count_and_consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown);
            down as f32 - up as f32
        });
    }

    let scale = ui.pixels_per_point();
    let delta = (delta * scale).round() / scale;
    let target = bounds.clamp(height + delta);
    if response.double_clicked_by(egui::PointerButton::Primary) {
        *preferred = None;
    } else if delta != 0.0 && target != height && bounds.min < bounds.max {
        *preferred = Some(target);
    }
    if *preferred != before {
        response.mark_changed();
    }
    response.widget_info(|| egui::WidgetInfo::slider(true, f64::from(height), "Resize sidebar sections"));

    if response.has_focus() || response.hovered() || dragging {
        let top = (rule.top() * scale).round() / scale;
        let thickness = (2.0 * scale).round().max(1.0) / scale;
        let highlight = Rect::from_x_y_ranges(rule.x_range(), top..=top + thickness);
        let color = if dragging || response.has_focus() { p.accent_bright } else { p.border_accent };
        ui.painter().rect_filled(highlight, CornerRadius::ZERO, color);
    } else {
        paint_hairline(ui, p, rule);
    }
    *preferred != before
}

/// Lays `content` out with the sidebar's side margins.
fn inset(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(ROW_INSET_X as i8, 0))
        .show(ui, content);
}

fn show_tab_filter(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let (matching, total) = state.workspace_tab_match_count();
    let size = Vec2::new(ui.available_width(), ui_row(26.0));
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    crate::render_cache::record_widget(&response);
    if response.clicked() {
        state.filter_open_tabs = !state.filter_open_tabs;
    }
    let active = state.filter_open_tabs;
    let compact = state.config.density == DensityPreset::Compact;
    let label = "Matching tabs only";
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::CheckBox,
            ui.is_enabled(),
            active,
            format!("{label}, {matching} of {total} open tabs match"),
        )
    });

    let radius = row_radius(p, compact);
    let classic_selected = active && (p.classic_controls() || p.high_contrast);
    let row_p = &p.in_row(classic_selected);
    let tint = if classic_selected {
        row_p.foreground
    } else if active {
        let active_bg = p.surface_sidebar.blend(p.accent_bright.gamma_multiply(0.13));
        p.status_text(p.accent_bright, active_bg)
    } else {
        p.foreground_muted
    };
    if classic_selected {
        ui.painter().rect_filled(rect, radius, p.surface_sidebar_selected);
    } else if active {
        ui.painter().rect_filled(rect, radius, p.accent_bright.gamma_multiply(0.13));
    } else {
        paint_hover(ui, p, response.id, rect, radius, response.hovered() || response.has_focus());
    }
    if response.has_focus() {
        if p.win2k {
            crate::win2k::paint_focus(ui.painter(), rect.shrink(2.0), row_p.foreground);
        } else {
            ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, p.border_focus), egui::StrokeKind::Inside);
        }
    }

    let cy = rect.center().y;
    let icon = if active { Icon::Check } else { Icon::ListFilter };
    let icon_x = rect.left() + 13.0;
    paint_icon(ui, icon, Pos2::new(icon_x, cy), 14.0, tint);

    let count = paint_cached_text(
        ui.painter(),
        Pos2::new(rect.right() - 8.0, cy),
        Align2::RIGHT_CENTER,
        format!("{matching} / {total}"),
        ui_font(Weight::Medium, 11.0),
        tint,
    );
    let left = icon_x + crate::theme::icon_px(14.0) * 0.5 + 5.0;
    paint_truncated_text(
        ui.painter(),
        left,
        cy,
        (count.left() - 8.0 - left).max(0.0),
        label,
        ui_font(Weight::Medium, 12.0),
        if active || response.hovered() || response.has_focus() {
            row_p.foreground
        } else {
            p.foreground_muted
        },
    );
    super::widgets::tooltip(
        response,
        p,
        if active { "Show all open tabs" } else { "Hide tabs that don’t match this search" },
        None,
    );
}

fn tasks_card_menu_state(state: &AppState) -> Option<bool> {
    state.config.timeline_tasks.enabled
        .then_some(state.config.timeline_tasks.sidebar_tasks_card)
}

fn toggle_sidebar_tasks_card(ctx: &egui::Context, state: &mut AppState) {
    state.config.timeline_tasks.sidebar_tasks_card ^= true;
    state.config.save();
    state.changes.pane(Pane::Sidebar);
    ctx.request_repaint();
}

fn show_tasks_card_menu(resp: &egui::Response, p: &Palette, shown: bool) -> bool {
    let mut toggle = false;
    context_menu(resp, |ui| {
        let row = MenuRow {
            icon: Some(if shown { Icon::X } else { Icon::SquareKanban }),
            label: if shown { "Hide Tasks card" } else { "Show Tasks card" },
            ..Default::default()
        };
        if menu_row(ui, p, row).clicked() {
            toggle = true;
        }
    });
    toggle
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HeaderIdentity<'a> {
    pub title: String,
    pub subtitle: Option<String>,
    pub project_name: Option<String>,
    pub icon: Option<&'a (String, std::sync::Arc<[u8]>)>,
    pub tooltip_lines: Vec<(String, bool)>,
    pub accessible_name: String,
    pub is_worktree: bool,
    pub has_workspace: bool,
}

pub(super) fn resolve_header_identity(state: &AppState) -> HeaderIdentity<'_> {
    if let Some(ws) = super::active_workspace(state) {
        let project = super::workspace_project_name(state, ws).trim();
        let ws_name = ws.sidebar_name(state.config.workspace_names).trim();
        let branch = ws.branch.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let slug = ws.worktree_slug.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let is_worktree = ws.is_worktree();
        let icon = super::workspace_project_icon(state, ws);

        let (title, subtitle) = if is_worktree {
            let primary = if !ws_name.is_empty() && !ws_name.eq_ignore_ascii_case(project) {
                ws_name
            } else {
                branch.or(slug).unwrap_or(ws_name)
            };
            let title = if primary.is_empty() {
                project.to_owned()
            } else {
                primary.to_owned()
            };
            let mut parts: Vec<&str> = Vec::new();
            if !project.is_empty() && !project.eq_ignore_ascii_case(&title) {
                parts.push(project);
            }
            if let Some(b) = branch
                && !b.eq_ignore_ascii_case(&title)
                && !b.eq_ignore_ascii_case(project)
                && !crate::protocol::is_main_name(b)
            {
                parts.push(b);
            }
            (title, (!parts.is_empty()).then(|| parts.join(" · ")))
        } else if crate::protocol::is_main_name(ws_name) {
            let title = if project.is_empty() {
                ws_name.to_owned()
            } else {
                project.to_owned()
            };
            let subtitle = ws
                .telling_branch()
                .map(ToOwned::to_owned)
                .or_else(|| {
                    (!ws_name.is_empty() && !ws_name.eq_ignore_ascii_case(&title))
                        .then(|| ws_name.to_owned())
                });
            (title, subtitle)
        } else {
            let title = if ws_name.is_empty() {
                project.to_owned()
            } else {
                ws_name.to_owned()
            };
            let mut parts: Vec<&str> = Vec::new();
            if !project.is_empty() && !project.eq_ignore_ascii_case(&title) {
                parts.push(project);
            }
            if let Some(b) = ws.telling_branch()
                && !b.eq_ignore_ascii_case(&title)
                && !b.eq_ignore_ascii_case(project)
            {
                parts.push(b);
            }
            (title, (!parts.is_empty()).then(|| parts.join(" · ")))
        };

        let display = ws.display_name().trim();
        let heading = if display.is_empty() { title.as_str() } else { display };
        let mut tooltip_lines = vec![(heading.to_owned(), false)];
        let kind = if is_worktree { "Worktree" } else { "Workspace" };
        if !project.is_empty() && !project.eq_ignore_ascii_case(heading) {
            tooltip_lines.push((format!("{kind} · {project}"), false));
        } else {
            tooltip_lines.push((kind.to_owned(), false));
        }
        if let Some(b) = branch {
            tooltip_lines.push((format!("Branch: {b}"), false));
        }
        let dir = ws.directory().trim();
        if !dir.is_empty() {
            tooltip_lines.push((home_relative(std::path::Path::new(dir)), true));
        }

        let accessible_name = if is_worktree {
            if !project.is_empty() && !project.eq_ignore_ascii_case(&title) {
                format!("{title}, worktree in {project}, switch workspace")
            } else {
                format!("{title}, worktree, switch workspace")
            }
        } else if let Some(sub) = &subtitle {
            format!("{title}, {sub}, switch workspace")
        } else {
            format!("{title}, switch workspace")
        };

        return HeaderIdentity {
            title,
            subtitle,
            project_name: (!project.is_empty()).then(|| project.to_owned()),
            icon,
            tooltip_lines,
            accessible_name,
            is_worktree,
            has_workspace: true,
        };
    }

    if let Some(agent) = state
        .selected_agent_id
        .as_deref()
        .and_then(|id| state.agents.get(id))
        .filter(|agent| agent.project.is_some() || !agent.snapshot.cwd.trim().is_empty())
    {
        let label = agent.project_label.trim();
        let project = if !label.is_empty() {
            label
        } else {
            agent
                .snapshot
                .cwd
                .trim_end_matches(['/', '\\'])
                .rsplit(['/', '\\'])
                .find(|s| !s.is_empty())
                .unwrap_or("")
        };
        if !project.is_empty() {
            let icon = state.project_icon_for_cwd(&agent.snapshot.cwd);
            let mut tooltip_lines = vec![(project.to_owned(), false)];
            let cwd = agent.snapshot.cwd.trim();
            if !cwd.is_empty() {
                tooltip_lines.push((home_relative(std::path::Path::new(cwd)), true));
            }
            return HeaderIdentity {
                title: project.to_owned(),
                subtitle: None,
                project_name: Some(project.to_owned()),
                icon,
                tooltip_lines,
                accessible_name: format!("{project}, switch workspace"),
                is_worktree: false,
                has_workspace: true,
            };
        }
    }

    let label = super::view_label(state).unwrap_or(super::APP_TITLE);
    HeaderIdentity {
        title: label.to_owned(),
        subtitle: None,
        project_name: None,
        icon: None,
        tooltip_lines: vec![("Switch workspace".to_owned(), false)],
        accessible_name: format!("{label}, switch workspace"),
        is_worktree: false,
        has_workspace: false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PinnedManagerAction {
    Open,
    OpenBeside,
    Rename,
    Unpin,
}

fn manager_row_key(state: &AppState) -> u64 {
    let mut hasher = FxHasher::default();
    state.is_manager_chat_selected().hash(&mut hasher);
    state.manager_display_name().hash(&mut hasher);
    state.manager.ensuring.hash(&mut hasher);
    state.manager.error.is_some().hash(&mut hasher);
    state.manager.memory_count.hash(&mut hasher);
    state.manager.agent_id.as_deref().hash(&mut hasher);
    (state.manager_agent_status().map(|s| s as u8)).hash(&mut hasher);
    (state.config.density as u8).hash(&mut hasher);
    state.config.ui_font_size.to_bits().hash(&mut hasher);
    hasher.finish()
}

/// Renders the sticky pinned Manager assistant chat row at the very top of the left sidebar or
/// side-tab rail (outside any scroll area so it stays visible in all views unless disabled/unpinned).
pub(super) fn show_pinned_manager_row(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    pill: Option<&Pill>,
    inset_x: f32,
) -> Option<PinnedManagerAction> {
    let density = state.config.density;
    let compact = density == DensityPreset::Compact;
    let height = ui_row(if compact { 26.0 } else { 32.0 }).round();
    let (slot, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());
    crate::render_cache::record_widget(&resp);

    let selected = state.is_manager_chat_selected();
    let menu_open = has_open_menu(ui, &resp);
    let hot = resp.hovered() || resp.has_focus() || menu_open;
    let row_palette = &p.in_row(selected);
    let rect = slot.shrink2(Vec2::new(inset_x, 0.0));
    let radius = row_radius(p, compact);
    if let Some(pill) = pill {
        paint_row_fill(ui, row_palette, pill, resp.id, slot, selected, hot, compact);
    } else if selected {
        super::widgets::paint_selection(ui.painter(), p, rect, radius.nw, p.surface_sidebar_selected);
    } else {
        paint_hover(ui, row_palette, resp.id, rect, radius, hot);
    }
    if !selected && !hot && !p.classic_controls() && !p.high_contrast {
        ui.painter()
            .rect_filled(rect, radius, p.accent_bright.gamma_multiply(0.08));
    }
    if resp.has_focus() {
        if p.win2k {
            crate::win2k::paint_focus(ui.painter(), rect.shrink(2.0), row_palette.foreground);
        } else {
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, p.border_focus),
                StrokeKind::Inside,
            );
        }
    }
    super::ping::mark(ui, "sidebar.manager", rect);

    let status = state.manager_agent_status();
    let cy = slot.center().y.round();
    let icon_offset = if inset_x > 0.0 { ICON_COLUMN_X } else { 16.0 };
    let text_offset = if inset_x > 0.0 { TEXT_COLUMN_X } else { 30.0 };
    let trailing_pad = if inset_x > 0.0 { TRAILING_X } else { 10.0 };
    let icon_pos = Pos2::new((slot.left() + icon_offset).round(), cy);
    let icon_size = if compact { 14.0 } else { 15.0 };
    if let Some(
        st @ (AgentStatus::Running
        | AgentStatus::NeedsInput
        | AgentStatus::Failed
        | AgentStatus::RateLimited),
    ) = status
    {
        paint_status_indicator(ui.painter(), icon_pos, st, row_palette, state.anim_time());
    } else {
        paint_icon(
            ui,
            Icon::Sparkles,
            icon_pos,
            icon_size,
            if selected || hot { row_palette.accent_bright } else { p.accent_bright },
        );
    }

    let pin_x = (slot.right() - trailing_pad - 5.0).round();
    paint_icon(
        ui,
        Icon::Pin,
        Pos2::new(pin_x, cy),
        11.0,
        if selected || hot { row_palette.foreground_muted } else { p.foreground_extra_muted },
    );

    let mut right = pin_x - 12.0;
    let status_meta: Option<(&str, egui::Color32)> = if state.manager.ensuring {
        Some(("Opening", row_palette.foreground_muted))
    } else if state.manager.error.is_some() {
        Some(("Error", row_palette.dot_danger))
    } else {
        match status {
            Some(AgentStatus::Running) => Some(("Working", row_palette.dot_running)),
            Some(AgentStatus::NeedsInput) => Some(("Reply", row_palette.dot_warning)),
            Some(AgentStatus::Failed) => Some(("Failed", row_palette.dot_danger)),
            Some(AgentStatus::RateLimited) => Some(("Limited", row_palette.dot_rate_limit)),
            Some(AgentStatus::Unread) => Some(("Done", row_palette.dot_success)),
            _ => None,
        }
    };
    if let Some((badge_text, badge_color)) = status_meta {
        let under = if selected {
            p.surface_sidebar.blend(super::widgets::selected_fill(row_palette))
        } else if hot {
            p.surface_sidebar.blend(hover_fill(p))
        } else if !p.classic_controls() && !p.high_contrast {
            p.surface_sidebar.blend(p.accent_bright.gamma_multiply(0.08))
        } else {
            p.surface_sidebar
        };
        let text_color = row_palette.status_text(badge_color, under);
        let painted = paint_cached_text(
            ui.painter(),
            Pos2::new(right, cy),
            Align2::RIGHT_CENTER,
            badge_text,
            ui_font(Weight::Medium, 11.0),
            text_color,
        );
        right = painted.left() - 8.0;
    }

    let display_name = state.manager_display_name();
    let text_left = (slot.left() + text_offset).round();
    let label_color = if selected || hot { row_palette.foreground } else { p.foreground };
    fit::paint_text(
        ui.painter(),
        text_left,
        cy,
        (right - text_left).max(0.0),
        display_name,
        ui_font(Weight::SemiBold, 13.0),
        label_color,
    );

    let accessible = match status_meta {
        Some((status_text, _)) => format!("{display_name}, pinned assistant, {status_text}"),
        None => format!("{display_name}, pinned assistant"),
    };
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, accessible.as_str())
    });

    let mut action = None;
    let open_label = format!("Open {display_name} chat");
    context_menu(&resp, |ui| {
        let open_row = MenuRow {
            icon: Some(Icon::MessageSquare),
            label: open_label.as_str(),
            ..Default::default()
        };
        if menu_row(ui, p, open_row).clicked() {
            action = Some(PinnedManagerAction::Open);
        }
        let split_row = MenuRow {
            icon: Some(Icon::Columns2),
            label: "Open beside in split pane",
            ..Default::default()
        };
        if menu_row(ui, p, split_row).clicked() {
            action = Some(PinnedManagerAction::OpenBeside);
        }
        let rename_row = MenuRow {
            icon: Some(Icon::Pencil),
            label: "Rename",
            ..Default::default()
        };
        if menu_row(ui, p, rename_row).clicked() {
            action = Some(PinnedManagerAction::Rename);
        }
        menu_separator(ui, p);
        let unpin_row = MenuRow {
            icon: Some(Icon::PinOff),
            label: "Unpin from top",
            ..Default::default()
        };
        if menu_row(ui, p, unpin_row).clicked() {
            action = Some(PinnedManagerAction::Unpin);
        }
    });

    let shortcut = super::manager_dictation::shortcut_label();
    let about = match (state.manager.error.as_deref(), state.manager.memory_count) {
        (Some(error), _) => format!("{error}\n"),
        (None, 0) => String::new(),
        (None, 1) => "1 saved memory\n".to_owned(),
        (None, count) => format!("{count} saved memories\n"),
    };
    let tooltip_text = format!("{about}{shortcut} asks it from anywhere\nShift+click opens it beside this chat");
    let shift = ui.input(|i| i.modifiers.shift);
    let clicked = if menu_open {
        resp.clicked()
    } else {
        super::widgets::side_tooltip(resp, p, &tooltip_text).clicked()
    };
    if clicked && action.is_none() {
        action = Some(if shift {
            PinnedManagerAction::OpenBeside
        } else {
            PinnedManagerAction::Open
        });
    }

    action
}

fn header_part_key(state: &AppState) -> u64 {
    let header = resolve_header_identity(state);
    let mut hasher = FxHasher::default();
    header.title.hash(&mut hasher);
    header.subtitle.hash(&mut hasher);
    header.project_name.hash(&mut hasher);
    header.icon.map(|(uri, _)| uri.as_str()).hash(&mut hasher);
    header.is_worktree.hash(&mut hasher);
    header.has_workspace.hash(&mut hasher);
    (state.active_view == ActiveView::NewWorkspace && state.starts_agent_in().is_none()).hash(&mut hasher);
    state.command_center.open.hash(&mut hasher);
    tasks_card_menu_state(state).hash(&mut hasher);
    state.config.ui_font_size.to_bits().hash(&mut hasher);
    (state.config.workspace_names as u8).hash(&mut hasher);
    state.workspaces_version.hash(&mut hasher);
    state.zen_panels.flying().hash(&mut hasher);
    hasher.finish()
}

fn show_header(ui: &mut Ui, state: &mut AppState, p: &Palette, home_dx: f32, controls: bool) {
    let tasks_card = tasks_card_menu_state(state);
    let sense = if tasks_card.is_some() { Sense::CLICK } else { Sense::hover() };
    let (bar, bar_resp) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), BAR_HEIGHT),
        sense,
    );
    if let Some(shown) = tasks_card {
        crate::render_cache::record_widget(&bar_resp);
        if show_tasks_card_menu(&bar_resp, p, shown) {
            toggle_sidebar_tasks_card(ui.ctx(), state);
        }
    }
    let cy = bar_center(ui, bar);
    let id = ui.scope_id();
    let toggle_key = state.config.keybindings.display_for(ShortcutAction::ToggleSidebar);
    let toggle = IconButton::new(Icon::PanelLeft, "Hide sidebar").shortcut(&toggle_key);
    let toggle_x = bar.left() + ICON_COLUMN_X;
    if toggle
        .show_at(ui, p, Pos2::new(toggle_x, cy), id.with("hide"))
        .clicked()
    {
        state.show_left_sidebar = false;
    }

    let right = bar.right() - ROW_INSET_X - 14.0;
    let search_center_x = right - 30.0;
    let slot_left = (bar.left() + TEXT_COLUMN_X + 4.0).round();
    let slot_right = (search_center_x - CONTROL_HEIGHT * 0.5 - 6.0).floor();
    let (header_clicked, header_has_workspace, toggle_card_from_header) = if slot_right > slot_left + 12.0 {
        let header = resolve_header_identity(state);
        let half_h = ((BAR_HEIGHT - 9.0) * 0.5).floor();
        let badge_top = (cy - half_h).max(bar.top() + 2.0).round();
        let badge_bottom = (cy + half_h).min(bar.bottom() - 2.0).round();
        let badge_rect = Rect::from_min_max(
            Pos2::new((slot_left - 4.0).round(), badge_top),
            Pos2::new(slot_right, badge_bottom),
        );
        let resp = ui
            .interact(badge_rect, id.with("active_workspace"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        crate::render_cache::record_widget(&resp);
        let menu_open = has_open_menu(ui, &resp);
        if !header.tooltip_lines.is_empty() && !menu_open {
            crate::render_cache::record_tooltip_rect(badge_rect);
        }
        let radius = row_radius(p, false);
        paint_hover(ui, p, resp.id, badge_rect, radius, resp.hovered() || resp.has_focus() || menu_open);
        if resp.has_focus() {
            if p.win2k {
                crate::win2k::paint_focus(ui.painter(), badge_rect.shrink(2.0), p.foreground);
            } else {
                ui.painter().rect_stroke(
                    badge_rect,
                    radius,
                    Stroke::new(1.0, p.border_focus),
                    StrokeKind::Inside,
                );
            }
        }

        let text_left = if let Some(project) = header.project_name.as_deref() {
            let icon_center = Pos2::new((slot_left + 8.0).round(), cy);
            let fallback = (identity_color(project), identity_initial(project));
            paint_project_icon(ui, icon_center, 16.0, header.icon, fallback);
            (slot_left + 22.0).round()
        } else {
            slot_left
        };
        let text_room = (slot_right - 4.0 - text_left).max(0.0);
        if text_room > 0.0 {
            let can_two_line = ui_row(30.0) <= BAR_HEIGHT - 4.0;
            if let Some(sub) = header.subtitle.as_deref() {
                if can_two_line {
                    let title_y = (cy - ui_px(6.0)).round();
                    let sub_y = (cy + ui_px(7.0)).round();
                    fit::paint_text(
                        ui.painter(),
                        text_left,
                        title_y,
                        text_room,
                        &header.title,
                        ui_font(Weight::SemiBold, 12.5),
                        p.foreground,
                    );
                    // The icons of Windows 2000 are taller than this line and would touch the title.
                    let has_icon = header.is_worktree && text_room > 44.0 && !p.win2k;
                    let (sub_left, sub_room) = if has_icon {
                        paint_icon(
                            ui,
                            Icon::GitBranch,
                            Pos2::new((text_left + 5.0).round(), sub_y),
                            10.0,
                            p.foreground_muted,
                        );
                        ((text_left + 13.0).round(), (text_room - 13.0).max(0.0))
                    } else {
                        (text_left, text_room)
                    };
                    if sub_room > 0.0 {
                        fit::paint_text(
                            ui.painter(),
                            sub_left,
                            sub_y,
                            sub_room,
                            sub,
                            ui_font(Weight::Regular, 10.5),
                            p.foreground_muted,
                        );
                    }
                } else {
                    let combined = format!("{} · {sub}", header.title);
                    fit::paint_text(
                        ui.painter(),
                        text_left,
                        cy,
                        text_room,
                        &combined,
                        ui_font(Weight::SemiBold, 13.5),
                        p.foreground,
                    );
                }
            } else {
                let size = if header.has_workspace { 13.5 } else { 14.0 };
                fit::paint_text(
                    ui.painter(),
                    text_left,
                    cy,
                    text_room,
                    &header.title,
                    ui_font(Weight::SemiBold, size),
                    p.foreground,
                );
            }
        }

        let accessible = header.accessible_name.clone();
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), accessible.as_str())
        });
        let toggle_card = tasks_card.is_some_and(|shown| show_tasks_card_menu(&resp, p, shown));
        let clicked = if menu_open {
            resp.clicked()
        } else {
            lines_tooltip(resp, p, &header.tooltip_lines).clicked()
        };
        (clicked, header.has_workspace, toggle_card)
    } else {
        (false, false, false)
    };

    if toggle_card_from_header {
        toggle_sidebar_tasks_card(ui.ctx(), state);
    }
    if header_clicked {
        if header_has_workspace && state.active_view != ActiveView::Conversation {
            state.open_view(ActiveView::Conversation);
        } else {
            let scope = if state.workspaces.is_empty() {
                CommandScope::All
            } else {
                CommandScope::Workspaces
            };
            state.command_center.open_with_scope(scope);
        }
    }

    let new_ws_key = state
        .config
        .keybindings
        .display_for(crate::keybindings::ShortcutAction::NewWorkspace);
    let new = IconButton::new(Icon::SquarePen, "New workspace")
        .shortcut(&new_ws_key)
        .active(state.active_view == ActiveView::NewWorkspace && state.starts_agent_in().is_none());
    if new
        .show_at(ui, p, Pos2::new(right, cy), id.with("new"))
        .clicked()
    {
        state.open_new_agent_in_workspace(None);
    }
    let palette_key = super::palette_keys(state);
    let search = IconButton::new(Icon::Search, "Command palette")
        .shortcut(&palette_key)
        .active(state.command_center.open);
    state.zen_panels.record_home(ZenControl::Search, Pos2::new(search_center_x + home_dx, cy));
    if controls
        && search
        .show_at(ui, p, Pos2::new(search_center_x, cy), id.with("search"))
        .clicked()
    {
        state.command_center.open_with_scope(CommandScope::All);
    }
}

fn priority(status: AgentStatus) -> u8 {
    AppState::attention_priority(status)
}

pub(crate) fn next_attention(state: &mut AppState) {
    let fallback;
    let rows: &[(String, AgentStatus)] = if state.attention_rows_fresh() {
        &state.attention_rows
    } else {
        fallback = attention_fallback(state);
        &fallback
    };
    let split = rows.partition_point(|(_, status)| priority(*status) < 4);
    let queue = &rows[..split];
    let index = queue
        .iter()
        .position(|(id, _)| Some(id.as_str()) == state.selected_agent_id.as_deref());
    if queue.is_empty() || (index.is_some() && queue.len() == 1) {
        state.show_toast(Toast::note("No other agents need attention"));
        return;
    }
    let next = index.map_or(0, |i| (i + 1) % queue.len());
    state.select_agent(queue[next].0.clone());
}

fn attention_fallback(state: &AppState) -> Vec<(String, AgentStatus)> {
    let mut rows: Vec<_> = state
        .listed_agent_ids
        .iter()
        .filter_map(|id| {
            let status = state.agent_status(id);
            (status != AgentStatus::Idle).then(|| (id.clone(), status))
        })
        .collect();
    rows.sort_by_key(|(_, status)| priority(*status));
    rows
}

fn attention_row_height(density: DensityPreset) -> f32 {
    ui_row(if density == DensityPreset::Compact { 40.0 } else { 48.0 })
}

fn attention_row(
    ui: &mut Ui,
    state: &AppState,
    pill: &Pill,
    actions: &mut ListActions,
    id: &str,
    status: AgentStatus,
) {
    let Some(entry) = state.agents.get(id) else { return };
    let agent = &entry.snapshot;
    let p = &state.palette;
    let compact = state.config.density == DensityPreset::Compact;
    let height = attention_row_height(state.config.density);
    let (slot, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());
    crate::render_cache::record_widget(&resp);
    if !ui.is_rect_visible(slot) {
        return;
    }
    let shows_manager = state.manager_row_visible() && state.is_manager_chat_selected();
    let selected = state.active_view == ActiveView::Conversation
        && !shows_manager
        && state.viewing_provider_subagent.is_none()
        && state.selected_agent_id.as_deref() == Some(id);
    let p = &p.in_row(selected);
    let hot = resp.hovered() || resp.has_focus();
    paint_row_fill(ui, p, pill, resp.id, slot, selected, hot, compact);
    paint_row_focus(ui, p, slot, resp.has_focus(), compact);
    super::ping::mark_viewport(
        ui,
        &format!("agent.{id}"),
        slot.shrink2(Vec2::new(ROW_INSET_X, 0.0)),
    );
    let tasks = super::composer::latest_todos(state, id).unwrap_or_default();
    let agent_progress = agent.progress();
    let running = status == AgentStatus::Running;
    let quiet_secs = running
        .then(|| state.agent_quiet_secs(id, state.frame_now_secs))
        .flatten();
    if let Some(secs) = quiet_secs {
        let next_tick = if secs >= crate::state::QUIET_WORKING_THRESHOLD_SECS {
            60 - secs.rem_euclid(60)
        } else {
            crate::state::QUIET_WORKING_THRESHOLD_SECS - secs
        };
        crate::pane::changes_in(next_tick.max(1));
    }
    let quiet_label = quiet_secs
        .filter(|&secs| secs >= crate::state::QUIET_WORKING_THRESHOLD_SECS)
        .map(|secs| {
            format!(
                "Quiet {}",
                crate::display::format_duration_secs((secs / 60) * 60)
            )
        });
    let (label, color, detail) = match status {
        AgentStatus::NeedsInput => (
            "Reply", p.dot_warning,
            agent.pending_permissions.as_ref().and_then(|requests| requests.first())
                .and_then(|request| request.title.as_deref().or(request.description.as_deref())),
        ),
        AgentStatus::Failed => ("Failed", p.dot_danger, agent.last_error.as_deref()),
        AgentStatus::RateLimited => ("Limited", p.dot_rate_limit, agent.last_error.as_deref()),
        AgentStatus::Unread => ("Done", p.dot_success, None),
        AgentStatus::Running => (
            quiet_label.as_deref().unwrap_or("Working"),
            if quiet_label.is_some() { p.dot_warning } else { p.dot_running },
            agent_progress
                .as_ref()
                .and_then(|progress| progress.status.as_deref())
                .or_else(|| tasks.iter().find(|task| task.is_active()).map(|task| task.text.as_str())),
        ),
        AgentStatus::Idle => return,
    };
    let project = agent.cwd.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or("");
    let subtitle = detail.and_then(|s| s.lines().map(str::trim).find(|s| !s.is_empty()))
        .unwrap_or(project);
    let painter = ui.painter();
    let x = slot.left() + TEXT_COLUMN_X;
    let right = slot.right() - TRAILING_X;
    let top = slot.center().y - height * 0.19;
    let bottom = slot.center().y + height * 0.19;
    paint_status_indicator(painter, Pos2::new(slot.left() + ICON_COLUMN_X, top), status, p, state.anim_time());
    let title = agent.display_title();
    fit::paint_text(painter, x, top, (right - x).max(0.0), title, ui_font(Weight::Medium, 13.0), p.foreground);
    let has_percent = running && agent_progress.is_some();
    let progress = running && !has_percent && !tasks.is_empty();
    let count = if let Some(prog) = agent_progress.as_ref().filter(|_| running) {
        Some(format!("{}%", prog.percent))
    } else if progress {
        Some(format!("{}/{}", tasks.iter().filter(|t| t.is_done()).count(), tasks.len()))
    } else {
        None
    };
    // One colour is readable on both kinds of row, except where the selection is dark.
    let on_selection = selected || !p.classic_controls();
    let fill = if on_selection { super::widgets::selected_fill(p) } else { egui::Color32::TRANSPARENT };
    let text_color = p.status_text(color, p.surface_sidebar.blend(fill));
    let tag_text = quiet_label
        .as_deref()
        .or(count.as_deref())
        .unwrap_or(label);
    let tag = paint_cached_text(painter, Pos2::new(right, bottom), Align2::RIGHT_CENTER,
        tag_text, ui_font(Weight::Medium, 11.0), text_color);
    let mut end = tag.left() - 8.0;
    if let Some(prog) = agent_progress.as_ref().filter(|_| running && end - x > 115.0) {
        let bar = Rect::from_center_size(Pos2::new(end - 18.0, bottom), Vec2::new(36.0, 4.0));
        let fill = if prog.percent >= 100 { p.dot_success } else { color };
        super::widgets::paint_meter(ui, p, bar, f32::from(prog.percent) / 100.0, fill);
        end = bar.left() - 8.0;
    } else if progress && tasks.len() <= 8 && end - x > 115.0 {
        for task in tasks.iter().rev() {
            let tint = if task.is_done() { p.dot_success } else if task.is_active() { color } else { p.surface4 };
            let tick = Rect::from_center_size(Pos2::new(end - 2.0, bottom), Vec2::new(4.0, 8.0));
            painter.rect_filled(tick, 1.0, tint);
            end -= 6.0;
        }
        end -= 6.0;
    }
    paint_truncated_text(painter, x, bottom, (end - x).max(0.0), subtitle,
        ui_font(Weight::Regular, 12.0), p.foreground_muted);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected,
        format!("{title}, {label}, {subtitle}")));
    let beside = hot && !selected && state.selected_agent_id.is_some()
        && !state.split_visible_agents().iter().any(|other| other == id);
    if resp.clicked() {
        if beside && ui.input(|i| i.modifiers.shift) {
            actions.beside = Some(id.to_owned());
        } else {
            actions.open_agent = Some(id.to_owned());
        }
    }
    if resp.hovered() {
        if state.active_view != ActiveView::Conversation || !state.shows_conversation(id) {
            actions.hovered = Some((resp.id, SidebarHoverTarget::Agent(id.to_owned())));
        }
        let quiet_hint = quiet_secs
            .filter(|&secs| secs >= crate::state::QUIET_WORKING_THRESHOLD_SECS)
            .map(|secs| {
                format!(
                    "\nNo activity for {}. Click to inspect or stop.",
                    crate::display::format_duration_secs((secs / 60) * 60)
                )
            })
            .unwrap_or_default();
        let tip = if beside {
            format!("{title}\n{subtitle}{quiet_hint}\nShift+click to open beside conversation")
        } else {
            format!("{title}\n{subtitle}{quiet_hint}")
        };
        super::widgets::side_tooltip(resp, p, &tip);
    }
}

/// Tells the open page from others. `None` while a conversation is open.
fn open_page(state: &AppState) -> Option<egui::Id> {
    let screen = state.selected_aot_screen.as_ref().filter(|_| state.active_view == ActiveView::AotPlugin);
    (state.active_view != ActiveView::Conversation)
        .then(|| egui::Id::unique((state.active_view as u8, screen)))
}

/// Scrolls the row of `page` into view when that page has just opened.
fn reveal_page(ui: &Ui, page: Option<egui::Id>, pill: &Pill) {
    let before = ui.data_mut(|data| {
        let slot = data.get_temp_mut_or(egui::Id::unique("sidebar_revealed_page"), None);
        std::mem::replace(slot, page)
    });
    if page.is_some()
        && before != page
        && let Some(row) = pill.place()
    {
        scroll_into_view(ui, row);
    }
}

fn show_attention(ui: &mut Ui, state: &mut AppState, p: &Palette, pill: &Pill, actions: &mut ListActions, inbox: bool) {
    let density = state.config.density;
    let menu_state = tool_menu_state(state);
    let fallback;
    let rows: &[(String, AgentStatus)] = if state.attention_rows_fresh() {
        &state.attention_rows
    } else {
        fallback = attention_fallback(state);
        &fallback
    };
    let split = rows.partition_point(|(_, status)| priority(*status) < 4);
    let (label, items, mut expanded) = if inbox {
        ("Inbox", &rows[..split], state.inbox_open)
    } else {
        ("Working", &rows[split..], state.working_open)
    };
    if items.is_empty() {
        return;
    }
    let item_step = attention_row_height(density) + ui.spacing().item_spacing.y;
    let finished = items.iter().all(|(_, status)| *status == AgentStatus::Unread);
    let title = if finished { "Finished" } else { label };
    let mut header = NavRow::fold(title, expanded, items.len());
    if inbox {
        let mut start = 0;
        let counts = std::array::from_fn(|index| {
            let end = items.partition_point(|(_, status)| priority(*status) <= index as u8);
            let count = end - start;
            start = end;
            count
        });
        header.figure = NavFigure::Inbox(counts);
    }
    let interaction = header.show(
        ui,
        p,
        pill,
        density,
        NavMenu::Attention { inbox },
        menu_state,
    );
    if interaction.clicked {
        expanded = !expanded;
    }
    if expanded {
        ui.push_id(label, |ui| {
            let origin_y = ui.cursor().top();
            let clip = ui.clip_rect();
            let total = items.len();
            let (first, last) = if total > 24 && item_step > 0.0 {
                let f = (((clip.top() - origin_y) / item_step).floor().max(0.0) as usize).min(total);
                let l = (((clip.bottom() - origin_y) / item_step).ceil().max(0.0) as usize + 1).min(total);
                (f, l)
            } else {
                (0, total)
            };
            if first > 0 {
                ui.add_space(first as f32 * item_step);
            }
            for (id, status) in &items[first..last] {
                // The selected row carries the pill.
                let slot = Rect::from_min_size(ui.cursor().min, Vec2::new(ui.available_width(), attention_row_height(density)));
                let live = (state.active_view == ActiveView::Conversation
                    && state.selected_agent_id.as_deref() == Some(id))
                    || ui.rect_contains_pointer(slot);
                let part = Part { live, ..Part::new(Pane::Sidebar, ui.scope_id().with(id)) };
                pane::row(ui, part, |ui| {
                    attention_row(ui, state, pill, actions, id, *status);
                    0.0
                });
            }
            if last < total {
                ui.add_space((total - last) as f32 * item_step);
            }
        });
    }
    if inbox {
        state.inbox_open = expanded;
    } else {
        state.working_open = expanded;
    }
    if let Some(action) = interaction.action {
        apply_tool_menu_action(ui.ctx(), state, action);
    }
}

fn show_tools(ui: &mut Ui, state: &mut AppState, p: &Palette, pill: &Pill, actions: &mut ListActions) {
    let density = state.config.density;
    let menu_state = tool_menu_state(state);
    let tools_interaction = NavRow::fold("Tools", state.tools_open, 0).show(
        ui,
        p,
        pill,
        density,
        NavMenu::ToolsFold,
        menu_state,
    );
    if tools_interaction.clicked {
        state.tools_open = !state.tools_open;
    }
    if state.tools_open || (state.config.sidebar.show_badges && state.bug_reports.waiting() > 0) {
        show_nav(ui, state, p, pill, actions, false);
    }
    if let Some(action) = tools_interaction.action {
        apply_tool_menu_action(ui.ctx(), state, action);
    }
}

#[derive(Default)]
struct ToolGroups {
    last: Option<ToolCategory>,
    open: bool,
}

impl ToolGroups {
    fn show(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        group: ToolCategory,
        menu_action: &mut Option<ToolMenuAction>,
    ) -> bool {
        if self.last == Some(group) {
            return self.open;
        }
        self.last = Some(group);
        let key = group.fold_key();
        let (mut open, resp) = super::widgets::nav_category_with_response(
            ui,
            p,
            key,
            group.title(),
            (ROW_INSET_X, TEXT_COLUMN_X, TRAILING_X),
        );
        let hot = resp.hovered() || resp.has_focus() || has_open_menu(ui, &resp);
        let center = Pos2::new(resp.rect.left() + ICON_COLUMN_X, resp.rect.center().y);
        paint_icon(ui, group.icon(), center, 14.0, if hot { p.foreground } else { p.foreground_muted });
        if resp.has_focus() {
            let arrow_toggle = ui.input_mut(|input| {
                if open {
                    input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)
                } else {
                    input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)
                }
            });
            if arrow_toggle {
                open = !open;
                *menu_action = Some(ToolMenuAction::ToggleToolGroup { key, open });
            }
        }
        self.open = open;
        context_menu(&resp, |ui| {
            let toggle = MenuRow {
                icon: Some(if open { Icon::ChevronUp } else { Icon::ChevronDown }),
                label: if open { "Collapse group" } else { "Expand group" },
                ..Default::default()
            };
            if menu_row(ui, p, toggle).clicked() {
                *menu_action = Some(ToolMenuAction::ToggleToolGroup { key, open: !open });
            }
            menu_separator(ui, p);
            let expand_all = MenuRow {
                icon: Some(Icon::ListChevronsUpDown),
                label: "Expand all groups",
                ..Default::default()
            };
            if menu_row(ui, p, expand_all).clicked() {
                *menu_action = Some(ToolMenuAction::SetAllToolGroups { open: true });
            }
            let collapse_all = MenuRow {
                icon: Some(Icon::ListChevronsDownUp),
                label: "Collapse all groups",
                ..Default::default()
            };
            if menu_row(ui, p, collapse_all).clicked() {
                *menu_action = Some(ToolMenuAction::SetAllToolGroups { open: false });
            }
            menu_separator(ui, p);
            if menu_row(ui, p, MenuRow { icon: Some(Icon::X), label: "Hide category", ..Default::default() }).clicked() {
                *menu_action = Some(ToolMenuAction::HideCategory(group));
            }
            if configure_sidebar_row(ui, p) {
                *menu_action = Some(ToolMenuAction::ConfigureSidebar);
            }
        });
        self.open
    }
}

#[derive(Clone, Copy)]
struct ToolMenuState {
    connected: bool,
    tasks_card: Option<bool>,
    skills_busy: bool,
    graph_flat: bool,
    show_cpu_use: bool,
    subscriptions_refreshing: bool,
    import_loading: bool,
    cleanup_scanning: bool,
    yolo_armed: bool,
    bug_reports_elsewhere: bool,
}

fn tool_menu_state(state: &AppState) -> ToolMenuState {
    let cleanup = &state.cleanup;
    ToolMenuState {
        connected: matches!(state.connection, ConnectionState::Connected(_)),
        tasks_card: tasks_card_menu_state(state),
        skills_busy: state.skills.busy(),
        graph_flat: state.graph.view.is_flat(),
        show_cpu_use: state.config.show_cpu_use,
        subscriptions_refreshing: state.subscriptions_refreshing,
        import_loading: state.session_import.is_loading(),
        cleanup_scanning: cleanup.scanning || !cleanup.provider_pending.is_empty(),
        yolo_armed: state.yolo_mode,
        bug_reports_elsewhere: state.bug_reports.is_elsewhere(),
    }
}

#[derive(Clone, Copy)]
enum NavMenu<'a> {
    Attention { inbox: bool },
    ToolsFold,
    Page {
        page: Page,
        active: bool,
        pinned: bool,
    },
    Plugin {
        key: &'a str,
        pinned: bool,
        plugin_id: &'a str,
        screen_id: &'a str,
        label: &'a str,
        active: bool,
        recompile: Option<bool>,
    },
}

enum ToolMenuAction {
    ToggleTasksCard,
    HideAttention { inbox: bool },
    ToggleToolGroup { key: &'static str, open: bool },
    SetAllToolGroups { open: bool },
    OpenPluginsSettings,
    OpenBugReportsSettings,
    OpenPage(ActiveView),
    OpenAot { plugin_id: String, screen_id: String },
    NewSchedule,
    RefreshSchedules,
    HiveNewRun,
    HiveSettings,
    ArenaNewRound,
    SkillsRefresh { check_updates: bool },
    RefreshAliases,
    GraphResetView,
    GraphSetFlat(bool),
    RefreshResources,
    ToggleCpuUse,
    RefreshStatistics,
    RefreshSubscriptions,
    AddSubscriptionAccount(&'static str),
    RefreshImportSessions,
    RefreshSweep,
    RescanCleanup,
    DisableYolo,
    NewBugReport,
    RecompilePlugin(String),
    ConfigureSidebar,
    TogglePin(String),
    HideCategory(ToolCategory),
    HideTool { key: String, label: String },
}

const fn page_plugin_id(page: Page) -> &'static str {
    match page {
        Page::Tasks => "tasks",
        Page::Schedules => "hexu-ui-schedules",
        Page::AgentGraph => "hexu-ui-agent-graph",
        Page::Arena => "hexu-ui-agent-arena",
        Page::Spydr => "hive",
        Page::Processes => "hexu-ui-resources",
        Page::Skills => "hexu-ui-skills",
        Page::Subscriptions => "subscriptions",
        Page::Aliases => "alias",
        Page::Cleanup => "cleanup",
        Page::Yolo => "yolo",
        Page::Statistics => "paseo-statistics",
        Page::Map => "hexu-ui-map",
        Page::Sweep => "hexu-ui-sweep",
        Page::ImportSessions => "hexu-ui-import-sessions",
        Page::BugReports => "hexu-ui-bug-reports",
        Page::VisualAsk => "visual-ask",
    }
}

fn plugin_recompile_state(state: &AppState, plugin_id: &str) -> Option<bool> {
    if plugin_id == crate::cua::PLUGIN || !state.aot_plugins.can_compile() {
        return None;
    }
    let installed = state
        .plugins
        .iter()
        .any(|p| p.id == plugin_id && !p.path.is_empty());
    installed.then(|| *state.aot_plugins.status(plugin_id) != plugin_aot::AotLoadStatus::Compiling)
}

fn configure_sidebar_row(ui: &mut Ui, p: &Palette) -> bool {
    menu_row(ui, p, MenuRow {
        icon: Some(Icon::PanelLeft),
        label: "Configure sidebar…",
        ..Default::default()
    }).clicked()
}

fn sidebar_tool_menu(ui: &mut Ui, p: &Palette, key: &str, label: &str, pinned: bool) -> Option<ToolMenuAction> {
    menu_separator(ui, p);
    let pin = MenuRow {
        icon: Some(if pinned { Icon::PinOff } else { Icon::Pin }),
        label: if pinned { "Unpin from sidebar" } else { "Pin to sidebar" },
        ..Default::default()
    };
    if menu_row(ui, p, pin).clicked() {
        return Some(ToolMenuAction::TogglePin(key.to_owned()));
    }
    if menu_row(ui, p, MenuRow { icon: Some(Icon::X), label: "Hide from sidebar", ..Default::default() }).clicked() {
        return Some(ToolMenuAction::HideTool { key: key.to_owned(), label: label.to_owned() });
    }
    configure_sidebar_row(ui, p).then_some(ToolMenuAction::ConfigureSidebar)
}

fn show_nav_menu(
    resp: &egui::Response,
    p: &Palette,
    menu: NavMenu<'_>,
    ms: ToolMenuState,
) -> Option<ToolMenuAction> {
    let mut action = None;
    match menu {
        NavMenu::Attention { inbox } => {
            context_menu(resp, |ui| {
                if let Some(shown) = ms.tasks_card {
                    let row = MenuRow {
                        icon: Some(if shown { Icon::X } else { Icon::SquareKanban }),
                        label: if shown { "Hide Tasks card" } else { "Show Tasks card" },
                        ..Default::default()
                    };
                    if menu_row(ui, p, row).clicked() {
                        action = Some(ToolMenuAction::ToggleTasksCard);
                    }
                    menu_separator(ui, p);
                }
                let row = MenuRow {
                    icon: Some(Icon::X),
                    label: if inbox { "Hide Inbox" } else { "Hide Working" },
                    ..Default::default()
                };
                if menu_row(ui, p, row).clicked() {
                    action = Some(ToolMenuAction::HideAttention { inbox });
                }
                menu_separator(ui, p);
                if configure_sidebar_row(ui, p) {
                    action = Some(ToolMenuAction::ConfigureSidebar);
                }
            });
        }
        NavMenu::ToolsFold => {
            context_menu(resp, |ui| {
                if let Some(shown) = ms.tasks_card {
                    let row = MenuRow {
                        icon: Some(if shown { Icon::X } else { Icon::SquareKanban }),
                        label: if shown { "Hide Tasks card" } else { "Show Tasks card" },
                        ..Default::default()
                    };
                    if menu_row(ui, p, row).clicked() {
                        action = Some(ToolMenuAction::ToggleTasksCard);
                    }
                    menu_separator(ui, p);
                }
                let expand_all = MenuRow {
                    icon: Some(Icon::ListChevronsUpDown),
                    label: "Expand all groups",
                    ..Default::default()
                };
                if menu_row(ui, p, expand_all).clicked() {
                    action = Some(ToolMenuAction::SetAllToolGroups { open: true });
                }
                let collapse_all = MenuRow {
                    icon: Some(Icon::ListChevronsDownUp),
                    label: "Collapse all groups",
                    ..Default::default()
                };
                if menu_row(ui, p, collapse_all).clicked() {
                    action = Some(ToolMenuAction::SetAllToolGroups { open: false });
                }
                menu_separator(ui, p);
                if configure_sidebar_row(ui, p) {
                    action = Some(ToolMenuAction::ConfigureSidebar);
                }
            });
        }
        NavMenu::Page { page, active, pinned } => {
            let label = page.label();
            let open_label = if active {
                format!("Focus {label}")
            } else {
                format!("Open {label}")
            };
            context_menu(resp, |ui| {
                let open_row = MenuRow {
                    icon: Some(page.icon()),
                    label: &open_label,
                    ..Default::default()
                };
                if menu_row(ui, p, open_row).clicked() {
                    action = Some(ToolMenuAction::OpenPage(page.view()));
                }
                match page {
                    Page::Tasks => {
                        if let Some(shown) = ms.tasks_card {
                            let row = MenuRow {
                                icon: Some(if shown { Icon::X } else { Icon::SquareKanban }),
                                label: if shown { "Hide Tasks card" } else { "Show Tasks card" },
                                ..Default::default()
                            };
                            if menu_row(ui, p, row).clicked() {
                                action = Some(ToolMenuAction::ToggleTasksCard);
                            }
                        }
                    }
                    Page::Schedules => {
                        let new_row = MenuRow {
                            icon: Some(Icon::Plus),
                            label: "New schedule",
                            ..Default::default()
                        };
                        if ui
                            .add_enabled_ui(ms.connected, |ui| menu_row(ui, p, new_row))
                            .inner
                            .clicked()
                        {
                            action = Some(ToolMenuAction::NewSchedule);
                        }
                        let refresh_row = MenuRow {
                            icon: Some(Icon::RefreshCw),
                            label: "Refresh",
                            ..Default::default()
                        };
                        if ui
                            .add_enabled_ui(ms.connected, |ui| menu_row(ui, p, refresh_row))
                            .inner
                            .clicked()
                        {
                            action = Some(ToolMenuAction::RefreshSchedules);
                        }
                    }
                    Page::Spydr => {
                        let new_row = MenuRow {
                            icon: Some(Icon::Plus),
                            label: "New run",
                            ..Default::default()
                        };
                        if menu_row(ui, p, new_row).clicked() {
                            action = Some(ToolMenuAction::HiveNewRun);
                        }
                        let settings_row = MenuRow {
                            icon: Some(Icon::Settings),
                            label: "Hive settings",
                            ..Default::default()
                        };
                        if menu_row(ui, p, settings_row).clicked() {
                            action = Some(ToolMenuAction::HiveSettings);
                        }
                    }
                    Page::Arena => {
                        let new_round = MenuRow {
                            icon: Some(Icon::RotateCcw),
                            label: "New round",
                            ..Default::default()
                        };
                        if menu_row(ui, p, new_round).clicked() {
                            action = Some(ToolMenuAction::ArenaNewRound);
                        }
                    }
                    Page::Skills => {
                        let check_row = MenuRow {
                            icon: Some(Icon::RefreshCw),
                            label: "Check for updates",
                            ..Default::default()
                        };
                        if ui
                            .add_enabled_ui(!ms.skills_busy, |ui| menu_row(ui, p, check_row))
                            .inner
                            .clicked()
                        {
                            action = Some(ToolMenuAction::SkillsRefresh { check_updates: true });
                        }
                        let rescan_row = MenuRow {
                            icon: Some(Icon::FolderOpen),
                            label: "Rescan skill folders",
                            ..Default::default()
                        };
                        if ui
                            .add_enabled_ui(!ms.skills_busy, |ui| menu_row(ui, p, rescan_row))
                            .inner
                            .clicked()
                        {
                            action = Some(ToolMenuAction::SkillsRefresh { check_updates: false });
                        }
                    }
                    Page::Aliases => {
                        let refresh_row = MenuRow {
                            icon: Some(Icon::RefreshCw),
                            label: "Refresh",
                            ..Default::default()
                        };
                        if ui
                            .add_enabled_ui(ms.connected, |ui| menu_row(ui, p, refresh_row))
                            .inner
                            .clicked()
                        {
                            action = Some(ToolMenuAction::RefreshAliases);
                        }
                    }
                    Page::AgentGraph => {
                        let reset_row = MenuRow {
                            icon: Some(Icon::RotateCcw),
                            label: "Reset view",
                            ..Default::default()
                        };
                        if menu_row(ui, p, reset_row).clicked() {
                            action = Some(ToolMenuAction::GraphResetView);
                        }
                        let dim_row = MenuRow {
                            icon: Some(if ms.graph_flat { Icon::Globe } else { Icon::LayoutGrid }),
                            label: if ms.graph_flat { "Switch to 3D" } else { "Switch to 2D" },
                            ..Default::default()
                        };
                        if menu_row(ui, p, dim_row).clicked() {
                            action = Some(ToolMenuAction::GraphSetFlat(!ms.graph_flat));
                        }
                    }
                    Page::Map | Page::VisualAsk => {}
                    Page::Processes => {
                        let refresh_row = MenuRow {
                            icon: Some(Icon::RefreshCw),
                            label: "Refresh",
                            ..Default::default()
                        };
                        if menu_row(ui, p, refresh_row).clicked() {
                            action = Some(ToolMenuAction::RefreshResources);
                        }
                        let cpu_row = MenuRow {
                            label: "Show CPU use",
                            selected: ms.show_cpu_use,
                            ..Default::default()
                        };
                        if menu_row(ui, p, cpu_row).clicked() {
                            action = Some(ToolMenuAction::ToggleCpuUse);
                        }
                    }
                    Page::Statistics => {
                        let refresh_row = MenuRow {
                            icon: Some(Icon::RefreshCw),
                            label: "Refresh",
                            ..Default::default()
                        };
                        if menu_row(ui, p, refresh_row).clicked() {
                            action = Some(ToolMenuAction::RefreshStatistics);
                        }
                    }
                    Page::Subscriptions => {
                        let refresh_row = MenuRow {
                            icon: Some(Icon::RefreshCw),
                            label: "Refresh usage",
                            ..Default::default()
                        };
                        let can_refresh = ms.connected && !ms.subscriptions_refreshing;
                        if ui
                            .add_enabled_ui(can_refresh, |ui| menu_row(ui, p, refresh_row))
                            .inner
                            .clicked()
                        {
                            action = Some(ToolMenuAction::RefreshSubscriptions);
                        }
                        super::widgets::submenu_row(ui, p, Icon::Plus, "Add account", |ui| {
                            if let Some(family) = super::accounts::add_menu_rows(ui, p) {
                                action = Some(ToolMenuAction::AddSubscriptionAccount(family));
                            }
                        });
                    }
                    Page::ImportSessions => {
                        let refresh_row = MenuRow {
                            icon: Some(Icon::RefreshCw),
                            label: "Refresh",
                            ..Default::default()
                        };
                        let can_refresh = ms.connected && !ms.import_loading;
                        if ui
                            .add_enabled_ui(can_refresh, |ui| menu_row(ui, p, refresh_row))
                            .inner
                            .clicked()
                        {
                            action = Some(ToolMenuAction::RefreshImportSessions);
                        }
                    }
                    Page::Sweep => {
                        let refresh_row = MenuRow {
                            icon: Some(Icon::RefreshCw),
                            label: "Refresh queue",
                            ..Default::default()
                        };
                        if menu_row(ui, p, refresh_row).clicked() {
                            action = Some(ToolMenuAction::RefreshSweep);
                        }
                    }
                    Page::Cleanup => {
                        let rescan_row = MenuRow {
                            icon: Some(Icon::RefreshCw),
                            label: "Rescan",
                            ..Default::default()
                        };
                        if ui
                            .add_enabled_ui(!ms.cleanup_scanning, |ui| menu_row(ui, p, rescan_row))
                            .inner
                            .clicked()
                        {
                            action = Some(ToolMenuAction::RescanCleanup);
                        }
                    }
                    Page::Yolo => {
                        // Never arm YOLO mode from a context menu without explicit confirmation.
                        if ms.yolo_armed {
                            let off_row = MenuRow {
                                icon: Some(Icon::ShieldCheck),
                                label: "Turn off YOLO mode",
                                ..Default::default()
                            };
                            if menu_row(ui, p, off_row).clicked() {
                                action = Some(ToolMenuAction::DisableYolo);
                            }
                        }
                    }
                    Page::BugReports => {
                        let report_row = MenuRow {
                            icon: Some(Icon::Bug),
                            label: "Report a bug",
                            ..Default::default()
                        };
                        if ui
                            .add_enabled_ui(!ms.bug_reports_elsewhere, |ui| menu_row(ui, p, report_row))
                            .inner
                            .clicked()
                        {
                            action = Some(ToolMenuAction::NewBugReport);
                        }
                        let settings_row = MenuRow {
                            icon: Some(Icon::Settings),
                            label: "Bug report settings",
                            ..Default::default()
                        };
                        if menu_row(ui, p, settings_row).clicked() {
                            action = Some(ToolMenuAction::OpenBugReportsSettings);
                        }
                    }
                }
                if let Some(picked) = sidebar_tool_menu(ui, p, page_plugin_id(page), label, pinned) {
                    action = Some(picked);
                }
            });
        }
        NavMenu::Plugin {
            key,
            pinned,
            plugin_id,
            screen_id,
            label,
            active,
            recompile,
        } => {
            let open_label = if active {
                format!("Focus {label}")
            } else {
                format!("Open {label}")
            };
            context_menu(resp, |ui| {
                let open_row = MenuRow {
                    icon: Some(Icon::Puzzle),
                    label: &open_label,
                    ..Default::default()
                };
                if menu_row(ui, p, open_row).clicked() {
                    action = Some(ToolMenuAction::OpenAot {
                        plugin_id: plugin_id.to_owned(),
                        screen_id: screen_id.to_owned(),
                    });
                }
                if let Some(enabled) = recompile {
                    let recompile_row = MenuRow {
                        icon: Some(Icon::RefreshCw),
                        label: "Recompile plugin UI",
                        ..Default::default()
                    };
                    if ui
                        .add_enabled_ui(enabled, |ui| menu_row(ui, p, recompile_row))
                        .inner
                        .clicked()
                    {
                        action = Some(ToolMenuAction::RecompilePlugin(plugin_id.to_owned()));
                    }
                }
                menu_separator(ui, p);
                let settings_row = MenuRow {
                    icon: Some(Icon::Settings),
                    label: "Plugin settings…",
                    ..Default::default()
                };
                if menu_row(ui, p, settings_row).clicked() {
                    action = Some(ToolMenuAction::OpenPluginsSettings);
                }
                if let Some(picked) = sidebar_tool_menu(ui, p, key, label, pinned) {
                    action = Some(picked);
                }
            });
        }
    }
    action
}

fn apply_tool_menu_action(ctx: &egui::Context, state: &mut AppState, action: ToolMenuAction) {
    match action {
        ToolMenuAction::ToggleTasksCard => toggle_sidebar_tasks_card(ctx, state),
        ToolMenuAction::ToggleToolGroup { key, open } => {
            crate::session::remember_flag(key, !open);
            state.changes.pane(Pane::Sidebar);
            ctx.request_repaint();
        }
        ToolMenuAction::SetAllToolGroups { open } => {
            for group in ToolCategory::ALL {
                crate::session::remember_flag(group.fold_key(), !open);
            }
            state.changes.pane(Pane::Sidebar);
            ctx.request_repaint();
        }
        ToolMenuAction::OpenPluginsSettings => {
            settings::open_plugins_section();
            state.open_view(ActiveView::Settings);
        }
        ToolMenuAction::OpenBugReportsSettings => {
            settings::open_bug_reports();
            state.open_view(ActiveView::Settings);
        }
        ToolMenuAction::OpenPage(view) => state.open_view(view),
        ToolMenuAction::OpenAot { plugin_id, screen_id } => {
            state.open_aot_screen(plugin_id, screen_id);
        }
        ToolMenuAction::NewSchedule => {
            state.open_view(ActiveView::Schedules);
            super::schedules::open_new_editor(state);
            ctx.request_repaint();
        }
        ToolMenuAction::RefreshSchedules => {
            state.refresh_schedules();
            ctx.request_repaint();
        }
        ToolMenuAction::HiveNewRun => {
            state.open_view(ActiveView::Spydr);
            state.spydr.view.open_new_screen();
            state.changes.everything();
            ctx.request_repaint();
        }
        ToolMenuAction::HiveSettings => {
            state.open_view(ActiveView::Spydr);
            state.spydr.view.open_settings_screen();
            state.changes.everything();
            ctx.request_repaint();
        }
        ToolMenuAction::ArenaNewRound => {
            state.open_view(ActiveView::Arena);
            super::arena::reset_round(ctx, state);
            state.changes.everything();
            ctx.request_repaint();
        }
        ToolMenuAction::SkillsRefresh { check_updates } => {
            state.skills.refresh(ctx, check_updates);
            ctx.request_repaint();
        }
        ToolMenuAction::RefreshAliases => {
            state.read_aliases();
            ctx.request_repaint();
        }
        ToolMenuAction::GraphResetView => {
            state.open_view(ActiveView::AgentGraph);
            state.graph.view.reset_view();
            state.changes.everything();
            ctx.request_repaint();
        }
        ToolMenuAction::GraphSetFlat(flat) => {
            state.open_view(ActiveView::AgentGraph);
            state.graph.view.set_flat(flat);
            state.changes.everything();
            ctx.request_repaint();
        }
        ToolMenuAction::RefreshResources => {
            state.refresh_resources(ctx);
            ctx.request_repaint();
        }
        ToolMenuAction::ToggleCpuUse => {
            state.config.show_cpu_use = !state.config.show_cpu_use;
            state.config.save();
            state.changes.everything();
            ctx.request_repaint();
        }
        ToolMenuAction::RefreshStatistics => {
            state.open_view(ActiveView::Statistics);
            state.statistics.refresh();
            state.changes.everything();
            ctx.request_repaint();
        }
        ToolMenuAction::RefreshSubscriptions => {
            state.refresh_subscriptions_usage();
            ctx.request_repaint();
        }
        ToolMenuAction::AddSubscriptionAccount(family) => {
            super::accounts::open_adding(state, family.to_owned());
            state.changes.everything();
            ctx.request_repaint();
        }
        ToolMenuAction::RefreshImportSessions => {
            state.session_import.refresh();
            ctx.request_repaint();
        }
        ToolMenuAction::RefreshSweep => {
            state.open_view(ActiveView::Sweep);
            state.sweep.refresh();
            state.changes.everything();
            ctx.request_repaint();
        }
        ToolMenuAction::RescanCleanup => {
            state.trigger_cleanup_scan();
            ctx.request_repaint();
        }
        ToolMenuAction::DisableYolo => {
            state.disable_yolo_mode();
            state.changes.everything();
            ctx.request_repaint();
        }
        ToolMenuAction::NewBugReport => {
            state.open_view(ActiveView::BugReports);
            state.bug_reports.open_case = None;
            state.bug_reports.form.open = true;
            ctx.memory_mut(|memory| memory.request_focus(super::bug_reports::report_field()));
            state.changes.everything();
            ctx.request_repaint();
        }
        ToolMenuAction::RecompilePlugin(plugin_id) => {
            state.compile_aot_plugin(&plugin_id, ctx);
            ctx.request_repaint();
        }
        ToolMenuAction::ConfigureSidebar => {
            let level = &mut state.config.settings_level;
            let old = *level;
            settings::open_section_for_target("settings.sidebar", level);
            if *level != old {
                state.config.save();
            }
            state.open_view(ActiveView::Settings);
            state.changes.everything();
            ctx.request_repaint();
        }
        ToolMenuAction::HideAttention { inbox } => {
            let (section, label) = if inbox {
                (&mut state.config.sidebar.inbox, "Inbox")
            } else {
                (&mut state.config.sidebar.working, "Working")
            };
            section.visible = false;
            sidebar_changed(ctx, state);
            state.show_toast(Toast::note(format!("Hid {label} from sidebar")).detail("Restore in Settings → Sidebar"));
        }
        ToolMenuAction::HideTool { key, label } => {
            state.config.sidebar.set_tool_visible(&key, false);
            sidebar_changed(ctx, state);
            state.show_toast(Toast::note(format!("Hid {label} from sidebar")).detail("Restore in Settings → Sidebar"));
        }
        ToolMenuAction::TogglePin(key) => {
            state.config.sidebar.toggle_pin(&key);
            sidebar_changed(ctx, state);
        }
        ToolMenuAction::HideCategory(group) => {
            state.config.sidebar.hidden_categories.insert(group);
            sidebar_changed(ctx, state);
            state.show_toast(Toast::note(format!("Hid {}", group.title())).detail("Restore in Settings → Sidebar"));
        }
    }
}

fn sidebar_changed(ctx: &egui::Context, state: &mut AppState) {
    state.config.save();
    state.changes.everything();
    ctx.request_repaint();
}

fn page_detail(state: &AppState, page: Page, trailing: usize) -> (NavFigure, &'static str) {
    let count = NavFigure::Count;
    match page {
        Page::Tasks => (count(state.non_idle_count()), "View the task board · Non-idle agents"),
        Page::Schedules => (count(state.active_schedule_count()), "Schedule agent runs · Active schedules"),
        Page::Spydr => {
            let badge = state.spydr.badge();
            let hint = match (badge.active, badge.awaiting) {
                (_, 0) => "Split work across agents · Active runs",
                (0, _) => "Split work across agents · Awaiting approval",
                _ => "Split work across agents · Active runs and runs awaiting approval",
            };
            (count(badge.active + badge.awaiting), hint)
        }
        Page::Arena => (count(0), "Compare two agents’ answers with a third as judge"),
        Page::Skills => (count(state.skills.inventory.update_count()), "Manage installed skills · Updates available"),
        Page::Aliases => (count(state.aliases.aliases.len()), "Manage slash commands · Saved aliases"),
        Page::Map => (count(0), "Browse all workspaces by project"),
        Page::Sweep => (count(0), "Review quiet workspaces for archiving"),
        Page::ImportSessions => (count(0), "Resume sessions from the command line"),
        Page::BugReports => (count(state.bug_reports.waiting()), "Review bug reports · Pending reports"),
        Page::VisualAsk => (count(state.visual_ask.pending_queue.len()), "Interactive visual prompts · Pending visual asks"),
        Page::AgentGraph => (count(0), "Explore agents, projects and messages in 2D or 3D"),
        Page::Processes => {
            let usage = if state.sees_processes() {
                NavFigure::Cpu { cpu: state.busy_total, cores: state.processes.snapshot.cores }
            } else {
                count(0)
            };
            (usage, "Inspect CPU, memory and disk use")
        }
        Page::Statistics => (count(0), "Review usage and activity over time"),
        Page::Subscriptions => (count(state.subscriptions.accounts.len()), "Check usage limits · Accounts"),
        Page::Cleanup => {
            let stuck = state.cleanup.total_stuck_count();
            let total = stuck.max(trailing);
            (count(total), "Review stalled work · Stuck agents")
        }
        Page::Yolo if state.yolo_mode => (
            count(state.yolo_total_approved), "Auto-approval is on · Requests approved",
        ),
        Page::Yolo => (
            count(state.pending_approvable_permission_count()), "Auto-approval is off · Pending requests",
        ),
    }
}

fn show_nav(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    pill: &Pill,
    actions: &mut ListActions,
    pinned: bool,
) {
    let density = state.config.density;
    let menu_state = tool_menu_state(state);
    let mut menu_action = None;
    let mut groups = ToolGroups::default();
    let loading = !state.plugins_listed && state.plugins.is_empty();
    let sidebar = &state.config.sidebar;
    let grouped = !pinned && state.tools_open;
    let mut has_pinned = false;
    for tool in tools::catalog(&state.config, &state.plugins, &state.aot_plugins) {
        let key = tool.key.as_ref();
        if !tool.enabled || !sidebar.tool_visible(tool.category, key) {
            continue;
        }
        if sidebar.pinned_tools.contains(key) != pinned {
            if !pinned {
                has_pinned = true;
            }
            continue;
        }
        // Keep daemon-backed rows visible until the inventory arrives.
        if tool.screen.is_none() && !loading
            && matches!(tool.page, Some(Page::Subscriptions | Page::Aliases | Page::Cleanup))
            && !state.has_plugin(key)
        {
            continue;
        }
        if grouped {
            if !groups.show(ui, p, tool.category, &mut menu_action) {
                continue;
            }
        } else if !pinned && tool.page != Some(Page::BugReports) {
            continue;
        }
        let trailing = tool.screen.filter(|s| s.primary).map_or(0, |s| s.output.nav_trailing_count());
        let (mut figure, hint) = match tool.page {
            Some(page) => page_detail(state, page, trailing),
            None => (NavFigure::Count(trailing), ""),
        };
        if !sidebar.show_badges && matches!(figure, NavFigure::Count(_)) {
            figure = NavFigure::Count(0);
        }
        let (active, menu) = if let Some(screen) = tool.screen {
            let active = state.active_view == ActiveView::AotPlugin
                && state.selected_aot_screen.as_ref().is_some_and(|(id, sid)| id == screen.plugin_id && sid == screen.screen_id);
            (active, NavMenu::Plugin {
                key, pinned, active, label: tool.label,
                plugin_id: screen.plugin_id,
                screen_id: screen.screen_id,
                recompile: plugin_recompile_state(state, screen.plugin_id),
            })
        } else if let Some(page) = tool.page {
            let active = state.active_view == page.view();
            (active, NavMenu::Page { page, active, pinned })
        } else {
            continue;
        };
        let row = NavRow {
            icon: tool.icon, label: tool.label, figure, active, hint,
            indent: if grouped { TOOL_INDENT } else { 0.0 },
        };
        let interaction = row.show(ui, p, pill, density, menu, menu_state);
        if let Some(id) = interaction.hovered {
            if let Some(page @ (Page::Tasks | Page::Schedules | Page::Spydr | Page::Skills | Page::BugReports | Page::Processes | Page::AgentGraph)) = tool.page {
                actions.hovered = Some((id, SidebarHoverTarget::Tool(page.view())));
            } else if tool.screen.is_some_and(|s| s.plugin_id == "sortie") {
                actions.hovered = Some((id, SidebarHoverTarget::Sortie));
            }
        }
        if interaction.clicked {
            menu_action = match menu {
                NavMenu::Plugin { plugin_id, screen_id, .. } => Some(ToolMenuAction::OpenAot {
                    plugin_id: plugin_id.to_owned(),
                    screen_id: screen_id.to_owned(),
                }),
                NavMenu::Page { page, .. } => Some(ToolMenuAction::OpenPage(page.view())),
                _ => None,
            };
        }
        menu_action = interaction.action.or(menu_action);
    }
    if grouped && groups.last.is_none() {
        inset(ui, |ui| {
            ui.add_space(4.0);
            let empty_msg = if has_pinned {
                "All tools are pinned above"
            } else {
                "All tools are hidden"
            };
            ui.label(muted(p, empty_msg));
            ui.add_space(4.0);
            if TextButton::new(ButtonKind::Ghost, "Configure sidebar…").show(ui, p).clicked() {
                menu_action = Some(ToolMenuAction::ConfigureSidebar);
            }
        });
    }
    if let Some(action) = menu_action {
        apply_tool_menu_action(ui.ctx(), state, action);
    }
}

/// Right-edge nav badge (0 = hidden).
#[derive(Clone, Copy)]
enum NavFigure {
    Count(usize),
    Inbox([usize; 4]),
    Cpu { cpu: f32, cores: usize },
}

/// A row above the list of workspaces.
#[derive(Clone, Copy)]
struct NavRow<'a> {
    icon: Icon,
    label: &'a str,
    figure: NavFigure,
    active: bool,
    /// Says what the page is for and, after a " · ", what the figure counts.
    hint: &'a str,
    indent: f32,
}

struct NavInteraction {
    clicked: bool,
    hovered: Option<egui::Id>,
    action: Option<ToolMenuAction>,
}

impl<'a> NavRow<'a> {
    /// The title of the rows below it.
    fn fold(label: &'a str, open: bool, count: usize) -> Self {
        let icon = if open { Icon::ChevronDown } else { Icon::ChevronRight };
        Self { icon, label, figure: NavFigure::Count(count), active: false, hint: "", indent: 0.0 }
    }

    fn show(
        self,
        ui: &mut Ui,
        p: &Palette,
        pill: &Pill,
        density: DensityPreset,
        menu: NavMenu<'_>,
        menu_state: ToolMenuState,
    ) -> NavInteraction {
        // The active row carries the pill.
        let id = match menu {
            NavMenu::Plugin { key, .. } => ui.scope_id().with(("nav_screen", key)),
            _ => ui.scope_id().with(("nav", self.label)),
        };
        let slot = Rect::from_min_size(ui.cursor().min, Vec2::new(ui.available_width(), ui_row(density.sidebar_nav_row_height())));
        let part = Part { live: self.active || ui.rect_contains_pointer(slot), ..Part::new(Pane::Sidebar, id) };
        let mut hovered = false;
        let mut action = None;
        let clicked = pane::row(ui, part, |ui| {
            let (response, row_action) = self.paint(ui, p, pill, density, menu, menu_state);
            hovered = response.hovered() && !self.active;
            action = row_action;
            let arrow_toggle = response.has_focus()
                && matches!(menu, NavMenu::ToolsFold | NavMenu::Attention { .. })
                && ui.input_mut(|input| {
                    if self.icon == Icon::ChevronRight {
                        input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)
                    } else {
                        input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)
                    }
                });
            f32::from(response.clicked() || arrow_toggle)
        }) != 0.0;
        NavInteraction { clicked, hovered: hovered.then_some(id), action }
    }

    fn paint(
        self,
        ui: &mut Ui,
        p: &Palette,
        pill: &Pill,
        density: DensityPreset,
        menu: NavMenu<'_>,
        menu_state: ToolMenuState,
    ) -> (egui::Response, Option<ToolMenuAction>) {
        let Self { icon, label, figure, active, hint, indent } = self;
        let compact = density == DensityPreset::Compact;
        let size = Vec2::new(ui.available_width(), ui_row(density.sidebar_nav_row_height()));
        let (slot, resp) = ui.allocate_exact_size(size, Sense::click());
        crate::render_cache::record_widget(&resp);
        let spacing = density.sidebar_row_spacing();
        if spacing > 0.0 {
            ui.add_space(spacing);
        }
        let menu_open = has_open_menu(ui, &resp);
        let hot = resp.hovered() || resp.has_focus() || menu_open;
        let p = &p.in_row(active);
        paint_row_fill(ui, p, pill, resp.id, slot, active, hot, compact);
        paint_row_focus(ui, p, slot, resp.has_focus(), compact);
        if matches!(menu, NavMenu::ToolsFold | NavMenu::Attention { .. }) {
            let fold_rect = slot.shrink2(Vec2::new(ROW_INSET_X, 0.0));
            let lower = label.to_ascii_lowercase();
            super::ping::mark(ui, &format!("sidebar.fold.{lower}"), fold_rect);
            if lower == "finished" {
                super::ping::mark(ui, "sidebar.fold.inbox", fold_rect);
            }
        } else if label == "Hive" {
            let row_rect = slot.shrink2(Vec2::new(ROW_INSET_X, 0.0));
            super::ping::mark_viewport(ui, "sidebar.tool.hive", row_rect);
        }
        let tint = if active || hot { p.foreground } else { p.foreground_muted };
        let cy = slot.center().y;
        let icon_size = if compact { 14.0 } else { 16.0 };
        paint_icon(ui, icon, Pos2::new(slot.left() + indent + ICON_COLUMN_X, cy), icon_size, tint);
        let left = slot.left() + indent + TEXT_COLUMN_X;
        let mut right = slot.right() - TRAILING_X;
        if matches!(menu, NavMenu::Page { pinned: true, .. } | NavMenu::Plugin { pinned: true, .. }) {
            let pin_tint = if active || hot {
                p.foreground_muted
            } else {
                p.foreground_extra_muted
            };
            paint_icon(ui, Icon::Pin, Pos2::new(right - 6.0, cy), 12.0, pin_tint);
            right -= 18.0;
        }
        let inbox_summary = if let NavFigure::Inbox(counts) = figure {
            let statuses = [
                ("Reply", p.dot_warning),
                ("Failed", p.dot_danger),
                ("Limited", p.dot_rate_limit),
                ("Done", p.dot_success),
            ];
            for (&count, &(_, color)) in counts.iter().zip(&statuses).rev() {
                if count == 0 || right < left + 36.0 {
                    continue;
                }
                let badge_slot = slot.with_max_x(right + TRAILING_X);
                let width = paint_trailing_text(ui, p, badge_slot, cy, &count.to_string());
                let dot_x = right - width - 6.0;
                ui.painter().circle_filled(Pos2::new(dot_x, cy), 3.0, color);
                right = dot_x - 9.0;
            }
            Some(counts.iter().zip(statuses)
                .filter(|(count, _)| **count > 0)
                .map(|(count, (name, _))| format!("{name}: {count}"))
                .collect::<Vec<_>>()
                .join(", "))
        } else {
            None
        };
        match figure {
            NavFigure::Count(count) if count > 0 => {
                let badge_slot = slot.with_max_x(right + TRAILING_X);
                right -= paint_trailing_text(ui, p, badge_slot, cy, &count.to_string()) + 8.0;
            }
            NavFigure::Cpu { cpu, cores } if cpu > 0.0 => {
                right -= paint_cpu_use(ui, p, right, cy, cpu, cores) + 8.0;
            }
            _ => {}
        }
        fit::paint_text(ui.painter(), left, cy, (right - left).max(0.0), label, ui_font(Weight::Regular, 13.0), tint);
        resp.widget_info(|| {
            if let Some(summary) = &inbox_summary {
                return egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), active, format!("{label}, {summary}"));
            }
            if let NavFigure::Count(count) = figure
                && count > 0
                && let Some((_, meaning)) = hint.split_once(" · ")
            {
                return egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), active, format!("{label}, {meaning}: {count}"));
            }
            egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), active, label)
        });
        let action = show_nav_menu(&resp, p, menu, menu_state);
        if !menu_open {
            let hint = if matches!(figure, NavFigure::Count(0)) {
                hint.split_once(" · ").map_or(hint, |(description, _)| description)
            } else {
                hint
            };
            super::widgets::side_tooltip(resp.clone(), p, inbox_summary.as_deref().unwrap_or(hint));
        }
        (resp, action)
    }
}

fn row_radius(p: &Palette, compact: bool) -> CornerRadius {
    if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(2)
    } else {
        CornerRadius::same(if compact { 5 } else { 6 })
    }
}

fn paint_row_focus(ui: &Ui, p: &Palette, slot: Rect, focused: bool, compact: bool) {
    if !focused {
        return;
    }
    let rect = slot.shrink2(Vec2::new(ROW_INSET_X, 0.0));
    if p.win2k {
        crate::win2k::paint_focus(ui.painter(), rect.shrink(2.0), p.foreground);
    } else {
        ui.painter().rect_stroke(
            rect,
            row_radius(p, compact),
            Stroke::new(1.0, p.border_focus),
            StrokeKind::Inside,
        );
    }
}

/// Paints row `id` hover fill (selected fill uses `pill`).
#[allow(clippy::too_many_arguments)]
fn paint_row_fill(
    ui: &Ui,
    p: &Palette,
    pill: &Pill,
    id: egui::Id,
    slot: Rect,
    selected: bool,
    hovered: bool,
    compact: bool,
) {
    let rect = slot.shrink2(Vec2::new(ROW_INSET_X, 0.0));
    let radius = row_radius(p, compact);
    if p.classic_controls() && selected {
        // The list well covers the pill drawn beneath the rows.
        pill.select_unpainted(rect);
        ui.painter().rect_filled(rect, radius, p.surface_sidebar_selected);
        if p.win2k && hovered {
            crate::win2k::paint_focus(ui.painter(), rect.shrink(2.0), p.foreground);
        }
        return;
    }
    // Keep hovered row lit until selection pill arrives.
    let bare = !selected || pill.select(ui, id, rect);
    paint_hover(ui, p, id, rect, radius, hovered && bare);
}

fn row_action_button<'a>(icon: Icon, tooltip: &'a str, compact: bool) -> IconButton<'a> {
    let button = IconButton::new(icon, tooltip).strong();
    if compact { button.tiny() } else { button.small() }
}

/// Paints a small figure at the right edge of a row. Returns its width.
fn paint_trailing_text(ui: &Ui, p: &Palette, slot: Rect, cy: f32, text: &str) -> f32 {
    paint_cached_text(
        ui.painter(),
        Pos2::new(slot.right() - TRAILING_X, cy),
        Align2::RIGHT_CENTER,
        text,
        ui_font(Weight::Regular, 11.0),
        p.foreground_extra_muted,
    )
    .width()
}

fn list_header_part_key(state: &AppState, tree: &SidebarTree, full_width: bool) -> u64 {
    let mut h = FxHasher::default();
    full_width.hash(&mut h);
    state.workspaces_version.hash(&mut h);
    state.agents_version.hash(&mut h);
    tree.workspace_count().hash(&mut h);
    state.sidebar_filter.hash(&mut h);
    state.focus_set.hash(&mut h);
    state.config.focus_sets.len().hash(&mut h);
    state.active_focus_set().map(|s| (&s.name, s.members.len())).hash(&mut h);
    (state.sidebar_grouping as u8).hash(&mut h);
    (state.config.sidebar_sort as u8).hash(&mut h);
    state.config.nested_workspaces.hash(&mut h);
    state.config.bundle_workspaces.hash(&mut h);
    state.config.sidebar_show_agents.hash(&mut h);
    state.config.list_subagents.hash(&mut h);
    state.config.manager_pinned.hash(&mut h);
    tasks_card_menu_state(state).hash(&mut h);
    (state.config.density as u8).hash(&mut h);
    state.config.ui_font_size.to_bits().hash(&mut h);
    h.finish()
}

fn show_list_header(ui: &mut Ui, state: &mut AppState, tree: &mut SidebarTree, p: &Palette, full_width: bool) {
    let density = state.config.density;
    let compact = density == DensityPreset::Compact;
    let size = Vec2::new(ui.available_width(), ui_row(density.sidebar_nav_row_height()));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    super::ping::mark(ui, "sidebar.workspaces", rect.shrink2(Vec2::new(ROW_INSET_X, 0.0)));
    let cy = rect.center().y;
    let left = rect.left() + 16.0;
    let btn_half = if compact { 10.0 } else { 12.0 };
    let filter_x = rect.right() - ROW_INSET_X - btn_half;
    let add_proj_center = Pos2::new(filter_x - if compact { 20.0 } else { 24.0 }, cy);
    let buttons_left = add_proj_center.x - btn_half;
    let total = if !state.workspaces.is_empty() {
        state.sorted_workspace_ids.len()
    } else {
        state.listed_agent_ids.len()
    };
    let count = if state.sidebar_filter.trim().is_empty() {
        total.to_string()
    } else {
        // Filtering opens every group, so the rows hold all matches.
        format!("{} of {total}", tree.workspace_count())
    };
    let focus = state.active_focus_set();
    let count = match focus.filter(|_| state.sidebar_filter.trim().is_empty()) {
        Some(set) => {
            let matching = state
                .sorted_workspace_ids
                .iter()
                .filter(|id| state.workspaces.get(*id).is_some_and(|ws| set.holds(ws)))
                .count();
            format!("{matching} of {total}")
        }
        None => count,
    };
    let list_name = focus.map_or("Workspaces", |set| set.name.as_str()).to_owned();
    let (count, count_left) = if full_width {
        let noun = if total == 1 { "workspace" } else { "workspaces" };
        (format!("{count} {noun}"), left)
    } else {
        let focus_id = ui.scope_id().with("focus_sets");
        let focus_popup = focus_id.with("popup");
        let focus_open = egui::Popup::is_id_open(ui.ctx(), focus_popup);
        let label_p = &p.in_row(focus_open);
        let label_font = ui_font(Weight::Medium, 12.0);
        let label_color = if focus_open {
            label_p.foreground
        } else if focus.is_some() {
            p.status_text(p.accent_bright, p.surface_sidebar)
        } else {
            p.foreground_muted
        };
        let max_label_w = (buttons_left - left - 20.0).max(0.0).min(rect.width() * 0.5);
        let label_galley = super::widgets::truncated_galley(
            ui.painter(),
            &list_name,
            label_font,
            label_color,
            max_label_w,
        );
        let label_width = label_galley.size().x;
        let label = Rect::from_min_max(
            Pos2::new(rect.left() + ROW_INSET_X, rect.top() + 2.0),
            Pos2::new((left + label_width + 18.0).min(buttons_left - 2.0), rect.bottom() - 2.0),
        );
        let button = ui
            .interact(label, focus_id, Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        crate::render_cache::record_widget(&button);
        let radius = row_radius(p, compact);
        if focus_open {
            ui.painter().rect_filled(label, radius, super::widgets::selected_fill(p));
        } else {
            paint_hover(ui, p, focus_id, label, radius, button.hovered() || button.has_focus());
        }
        super::widgets::paint_focus_ring(ui, p, label, &button);
        let top = row_galley_top(ui.painter(), cy, &label_galley);
        ui.painter().galley(Pos2::new(left, top), label_galley, label_color);
        show_focus_menu(ui, state, tree, p, button, focus_popup, label, cy, focus_open);
        (count, label.right() + 4.0)
    };
    let count_room = (buttons_left - 6.0 - count_left).max(0.0);
    if count_room > 4.0 {
        paint_truncated_text(
            ui.painter(),
            count_left,
            cy,
            count_room,
            &count,
            ui_font(Weight::Regular, 12.0),
            p.foreground_extra_muted,
        );
    }

    if row_action_button(Icon::Plus, "Add project", compact)
        .show_at(ui, p, add_proj_center, ui.scope_id().with("add_project"))
        .clicked()
    {
        state.open_add_project();
    }

    let center = Pos2::new(filter_x, cy);
    let options_id = ui.scope_id().with("list_options");
    let options_popup = options_id.with("popup");
    let button = row_action_button(Icon::ListFilter, "Group and sort", compact)
        .active(egui::Popup::is_id_open(ui.ctx(), options_popup))
        .show_at(ui, p, center, options_id);
    egui::Popup::menu(&button)
        .id(options_popup)
        .align(egui::RectAlign::BOTTOM_END)
        .gap(if p.win2k { 0.0 } else { 4.0 })
        .show(|ui| {
            let max_w = (ui.ctx().viewport_rect().width() - 28.0).max(0.0);
            ui.set_width(ui_row(196.0).min(max_w));
            ui.spacing_mut().item_spacing.y = 0.0;
            menu_caption(ui, p, "Group by");
            for grouping in [
                SidebarGrouping::ByProject,
                SidebarGrouping::ByStatus,
                SidebarGrouping::ByActivity,
                SidebarGrouping::Flat,
            ] {
                let row = MenuRow {
                    label: grouping.label(),
                    selected: state.sidebar_grouping == grouping,
                    ..Default::default()
                };
                if menu_row(ui, p, row).clicked() {
                    state.sidebar_grouping = grouping;
                    tree.mark_dirty();
                }
            }
            menu_separator(ui, p);
            menu_caption(ui, p, "Sort by");
            for sort in SidebarSort::ALL {
                let row = MenuRow {
                    label: sort.label(),
                    selected: state.config.sidebar_sort == sort,
                    ..Default::default()
                };
                if menu_row(ui, p, row).clicked() {
                    state.config.sidebar_sort = sort;
                    state.config.save();
                    state.rebuild_sorted_agents();
                    state.rebuild_sorted_workspaces();
                    tree.mark_dirty();
                }
            }
            menu_separator(ui, p);
            let nested_row = MenuRow {
                label: "Nest projects",
                selected: state.use_builtin_nested_workspaces(),
                ..Default::default()
            };
            let nested_usable = state.config.builtin_plugin_uis.use_nested_workspaces()
                && state.sidebar_grouping == SidebarGrouping::ByProject;
            if ui
                .add_enabled_ui(nested_usable, |ui| menu_row(ui, p, nested_row))
                .inner
                .clicked()
            {
                state.config.nested_workspaces ^= true;
                state.config.save();
                tree.mark_dirty();
            }
            let bundle_row = MenuRow {
                label: "Bundle related",
                selected: state.config.bundle_workspaces,
                ..Default::default()
            };
            if menu_row(ui, p, bundle_row).clicked() {
                state.config.bundle_workspaces ^= true;
                state.config.save();
                tree.mark_dirty();
            }
            let show_agents_row = MenuRow {
                label: "Show agents",
                selected: state.config.sidebar_show_agents,
                ..Default::default()
            };
            if menu_row(ui, p, show_agents_row).clicked() {
                state.config.sidebar_show_agents ^= true;
                state.config.save();
                tree.mark_dirty();
            }
            let row = MenuRow {
                label: "Show subagents",
                selected: state.lists_subagents(),
                ..Default::default()
            };
            let usable = state.config.sidebar_show_agents || state.workspaces.is_empty();
            let shown = ui.add_enabled_ui(usable, |ui| menu_row(ui, p, row));
            if shown.inner.clicked() {
                state.config.list_subagents ^= true;
                state.config.save();
                state.rebuild_sorted_agents();
                tree.mark_dirty();
            }
            if let Some(shown) = tasks_card_menu_state(state) {
                let tasks_card_row = MenuRow {
                    label: "Show Tasks card",
                    selected: shown,
                    ..Default::default()
                };
                if menu_row(ui, p, tasks_card_row).clicked() {
                    toggle_sidebar_tasks_card(ui.ctx(), state);
                }
            }
            if state.manager_available() {
                let pin_label = format!("Pin {} chat", state.manager_display_name());
                let pin_manager_row = MenuRow {
                    icon: Some(Icon::Sparkles),
                    label: pin_label.as_str(),
                    selected: state.config.manager_pinned,
                    ..Default::default()
                };
                if menu_row(ui, p, pin_manager_row).clicked() {
                    state.set_manager_pinned(!state.config.manager_pinned);
                }
            }
            menu_separator(ui, p);
            if configure_sidebar_row(ui, p) {
                apply_tool_menu_action(ui.ctx(), state, ToolMenuAction::ConfigureSidebar);
            }
        });
}

/// The name of the list, which opens the choice of a focus set.
#[allow(clippy::too_many_arguments)]
fn show_focus_menu(
    ui: &mut Ui,
    state: &mut AppState,
    tree: &mut SidebarTree,
    p: &Palette,
    button: egui::Response,
    popup_id: egui::Id,
    label: Rect,
    cy: f32,
    open: bool,
) {
    let id = button.id;
    button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Focus sets"));
    let tint = if open {
        p.in_row(true).foreground
    } else if button.hovered() || button.has_focus() {
        p.foreground
    } else {
        p.foreground_extra_muted
    };
    paint_icon(ui, Icon::ChevronDown, Pos2::new(label.right() - 8.0, cy), 12.0, tint);
    let rename_id = id.with("rename");
    let confirm_delete_id = id.with("confirm_delete");
    if !open {
        ui.data_mut(|d| {
            d.remove::<String>(rename_id);
            d.remove::<String>(confirm_delete_id);
        });
    }
    egui::Popup::menu(&button)
        .id(popup_id)
        .align(egui::RectAlign::BOTTOM_START)
        .gap(if p.win2k { 0.0 } else { 4.0 })
        // The name of a set is edited in the menu.
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let screen = ui.ctx().viewport_rect();
            let max_w = (screen.width() - 28.0).max(0.0);
            ui.set_width(ui_row(228.0).min(max_w));
            ui.spacing_mut().item_spacing.y = 0.0;
            let open = state.active_focus_set().map(|set| set.name.clone());
            let all = MenuRow { label: "All workspaces", selected: open.is_none(), ..Default::default() };
            if menu_row(ui, p, all).clicked() {
                state.choose_focus_set(None);
                tree.mark_dirty();
                ui.close();
            }
            let names: Vec<String> = state.config.focus_sets.iter().map(|set| set.name.clone()).collect();
            if !names.is_empty() {
                menu_caption(ui, p, "Focus sets");
                let room = (screen.bottom() - label.bottom() - ui_row(180.0))
                    .max((label.top() - screen.top() - ui_row(180.0)).max(ui_row(84.0)));
                super::widgets::menu_scroll(ui, p, room, |ui| {
                    for name in &names {
                        let row = MenuRow { label: name, selected: open.as_ref() == Some(name), ..Default::default() };
                        if menu_row(ui, p, row).clicked() {
                            state.choose_focus_set(Some(name.clone()));
                            tree.mark_dirty();
                            ui.close();
                        }
                    }
                });
            }
            menu_separator(ui, p);
            let filter = state.sidebar_filter.trim();
            if filter.is_empty() {
                super::widgets::menu_note(
                    ui, p, "Filter the list to make a set of what it finds, or right-click a row.",
                );
            } else {
                let label = format!("New set from “{filter}”");
                let row = MenuRow { icon: Some(Icon::Plus), label: &label, ..Default::default() };
                if menu_row(ui, p, row).clicked() {
                    state.focus_on_filter();
                    tree.mark_dirty();
                    ui.close();
                }
            }
            if let Some(open) = open {
                ui.add_space(4.0);
                let mut name = ui.data(|d| d.get_temp::<String>(rename_id)).unwrap_or_else(|| open.clone());
                let field = egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(8, 0))
                    .show(ui, |ui| {
                        let width = ui.available_width();
                        super::widgets::text_field(
                            ui, p, "focus_set_name", &mut name, "Name of the set", width, super::widgets::FieldStyle::default(),
                        )
                    })
                    .inner;
                if field.lost_focus() {
                    if !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        state.rename_focus_set(&open, &name);
                        tree.mark_dirty();
                    }
                    ui.data_mut(|d| d.remove::<String>(rename_id));
                } else if field.has_focus() {
                    ui.data_mut(|d| d.insert_temp(rename_id, name));
                }
                ui.add_space(4.0);
                let confirming = ui
                    .data(|d| d.get_temp::<String>(confirm_delete_id))
                    .is_some_and(|pending| pending == open);
                if confirming {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(8, 4))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if let Some(confirmed) = confirm_removal(ui, p, "Delete") {
                                    ui.data_mut(|d| d.remove::<String>(confirm_delete_id));
                                    if confirmed {
                                        state.delete_focus_set(&open);
                                        tree.mark_dirty();
                                        ui.close();
                                    }
                                }
                            });
                        });
                } else {
                    let row = MenuRow {
                        icon: Some(Icon::Trash),
                        label: "Delete this set",
                        danger: true,
                        ..Default::default()
                    };
                    if menu_row(ui, p, row).clicked() {
                        ui.data_mut(|d| d.insert_temp(confirm_delete_id, open.clone()));
                    }
                }
            }
        });
}

/// The rows of a context menu that put `member`, a project or a workspace, into focus sets.
fn focus_set_rows(ui: &mut Ui, state: &AppState, p: &Palette, name: &str, member: &str, actions: &mut ListActions) {
    super::widgets::submenu_row(ui, p, Icon::Group, "Focus sets", |ui| {
        for set in &state.config.focus_sets {
            let row = MenuRow { label: &set.name, selected: set.members.contains(member), ..Default::default() };
            if menu_row(ui, p, row).clicked() {
                actions.toggle_focus = Some((set.name.clone(), member.to_owned()));
            }
        }
        if !state.config.focus_sets.is_empty() {
            menu_separator(ui, p);
        }
        let label = format!("New set with {name}");
        let row = MenuRow { icon: Some(Icon::Plus), label: &label, ..Default::default() };
        if menu_row(ui, p, row).clicked() {
            actions.new_focus = Some((name.to_owned(), member.to_owned()));
        }
    });
}

fn show_empty_list(ui: &mut Ui, state: &mut AppState, tree: &mut SidebarTree, p: &Palette) {
    ui.add_space(28.0);
    let has_rows = !state.workspaces.is_empty() || !state.listed_agent_ids.is_empty();
    let filtered = has_rows && !state.sidebar_filter.trim().is_empty();
    let focus_empty = has_rows && !filtered && state.active_focus_set().is_some();
    inset(ui, |ui| {
        ui.vertical_centered(|ui| {
            if filtered {
                ui.label(muted(p, "No matching workspaces"));
                ui.add_space(12.0);
                let clear = TextButton::new(ButtonKind::Secondary, "Clear filter").icon(Icon::X);
                if clear.show(ui, p).clicked() {
                    state.sidebar_filter.clear();
                    tree.mark_dirty();
                }
                if state.features().search.transcripts || !state.timelines.is_empty() {
                    ui.add_space(6.0);
                    let search = TextButton::new(ButtonKind::Secondary, "Search conversations").icon(Icon::Search);
                    if search.show(ui, p).clicked() {
                        state.command_center.open_with_scope(CommandScope::Conversations);
                        state.command_center.query = state.sidebar_filter.trim().to_owned();
                    }
                }
                return;
            }
            if focus_empty {
                ui.label(muted(p, "No workspaces in this focus set"));
                ui.add_space(12.0);
                let show_all = TextButton::new(ButtonKind::Secondary, "Show all workspaces").icon(Icon::Group);
                if show_all.show(ui, p).clicked() {
                    state.choose_focus_set(None);
                    tree.mark_dirty();
                }
                return;
            }
            let status_with_spinner = |ui: &mut Ui, text: &str| {
                let galley = cached_no_wrap_galley(ui.painter(), text, ui_font(Weight::Regular, 13.0), p.foreground_muted);
                let total_w = 18.0 + galley.size().x;
                let (rect, _) = ui.allocate_exact_size(Vec2::new(total_w, galley.size().y.max(16.0)), Sense::hover());
                let center = Pos2::new(rect.left() + 6.0, rect.center().y);
                if motion::is_on() {
                    super::widgets::paint_spinner(ui.painter(), center, 5.5, p.accent_bright, state.anim_time());
                } else {
                    paint_waiting_ring(ui.painter(), center, 5.5, p.foreground_muted);
                }
                let top = row_galley_top(ui.painter(), rect.center().y, &galley);
                ui.painter().galley(Pos2::new(rect.left() + 18.0, top), galley, p.foreground_muted);
            };
            match &state.connection {
                ConnectionState::Connecting(_) => {
                    status_with_spinner(ui, "Connecting…");
                }
                ConnectionState::Disconnected(_) if state.reconnecting => {
                    status_with_spinner(ui, "Reconnecting…");
                }
                ConnectionState::Disconnected(reason) => {
                    ui.label(muted(p, "Not connected"));
                    let reason = reason.trim();
                    if !reason.is_empty() {
                        ui.add_space(4.0);
                        let color = p.status_text(p.status_danger, p.surface_sidebar);
                        ui.add(
                            egui::Label::new(
                                RichText::new(reason).font(ui_font(Weight::Regular, 12.0)).color(color),
                            )
                            .wrap(),
                        );
                    }
                    ui.add_space(12.0);
                    let reconnect = TextButton::new(ButtonKind::Secondary, "Reconnect").icon(Icon::RefreshCw);
                    if reconnect.show(ui, p).clicked() {
                        state.refresh();
                    }
                }
                ConnectionState::Connected(_) => {
                    ui.label(muted(p, "No workspaces yet"));
                    ui.add_space(12.0);
                    let new = TextButton::new(ButtonKind::Secondary, "New workspace").icon(Icon::Plus);
                    if new.show(ui, p).clicked() {
                        state.open_new_agent_in_workspace(None);
                    }
                    ui.add_space(6.0);
                    let add_p = TextButton::new(ButtonKind::Secondary, "Add project").icon(Icon::FolderPlus);
                    if add_p.show(ui, p).clicked() {
                        state.open_add_project();
                    }
                }
            }
        });
    });
}

fn filter_field_key() -> egui::Id {
    egui::Id::unique("sidebar_filter_field")
}

/// The field that filters the list, once it was drawn.
pub(super) fn filter_field(ctx: &egui::Context) -> Option<egui::Id> {
    ctx.data(|d| d.get_temp(filter_field_key()))
}

/// Whether a row stands for the open conversation or its workspace.
fn is_shown(state: &AppState, row: &SidebarRow) -> bool {
    match &row.kind {
        SidebarRowKind::GroupHeader { .. } => false,
        SidebarRowKind::Workspace { workspace_id, .. } => {
            state.selected_workspace_id.as_deref() == Some(workspace_id)
        }
        SidebarRowKind::Agent { agent_id, .. } => {
            state.selected_agent_id.as_deref() == Some(agent_id)
                && state.viewing_provider_subagent.is_none()
        }
        SidebarRowKind::ProviderSubagent { parent_agent_id, subagent_id, .. } => {
            state.viewing_provider_subagent.as_ref().is_some_and(|(parent, sub)| {
                parent == parent_agent_id && sub == subagent_id
            })
        }
        SidebarRowKind::Bundle { members, collapsed, .. } => {
            *collapsed && state.selected_workspace_id.as_ref().is_some_and(|id| members.contains(id))
        }
    }
}

#[derive(Clone, Copy)]
struct PinnedPress {
    id: egui::Id,
    row: usize,
    start_y: f32,
    dragging: bool,
}

struct PinnedRow<'a> {
    press_id: egui::Id,
    row: usize,
    dragging: bool,
    suppress_click: bool,
    previous: Option<&'a str>,
    next: Option<&'a str>,
}

fn workspace_row_id(row: &SidebarRow) -> Option<&str> {
    match &row.kind {
        SidebarRowKind::Workspace { workspace_id, .. } => Some(workspace_id),
        _ => None,
    }
}

fn pinned_drop_gap(layout: &crate::sidebar_tree::SidebarLayout, y: f32) -> usize {
    layout.pinned_workspace_rows.partition_point(|&row| {
        y >= (layout.row_tops[row] + layout.row_bottoms[row]) * 0.5
    })
}

/// Renders visible rows (variable heights due to group gaps).
fn show_list(
    ui: &mut Ui,
    state: &AppState,
    tree: &mut SidebarTree,
    p: &Palette,
    pill: &Pill,
    actions: &mut ListActions,
) {
    let density = state.config.density;
    let row_h = ui_row(density.sidebar_row_height());
    let header_h = ui_row(density.sidebar_row_height().min(32.0));
    let row_spacing = density.sidebar_row_spacing();
    let group_gap = density.sidebar_group_gap();
    let tail_pad = if density == DensityPreset::Compact { 4.0 } else { 8.0 };
    // A conversation opened elsewhere brings its row into view. Check if selection changed
    // in O(1) before scanning `rows` with `rposition`.
    let reveal = if state.active_view == ActiveView::Conversation
        && (state.selected_workspace_id.is_some()
            || state.selected_agent_id.is_some()
            || state.viewing_provider_subagent.is_some())
    {
        let current = (
            &state.selected_workspace_id,
            &state.selected_agent_id,
            &state.viewing_provider_subagent,
        );
        let reveal_id = egui::Id::unique("sidebar_revealed_mem");
        let versions = (
            state.agents_version,
            state.workspaces_version,
            state.provider_subagents_version,
            tree.rows().len(),
        );
        type RevealEntry = (
            Option<String>,
            Option<String>,
            Option<(String, String)>,
            (u64, u64, u64, usize),
            bool,
        );
        let cached = ui.data(|d| d.get_temp::<RevealEntry>(reveal_id));
        let skip = match &cached {
            Some((w, a, s, v, found)) if (w, a, s) == current => *found || *v == versions,
            _ => state.viewing_provider_subagent.is_none()
                && recall::<(Option<String>, Option<String>)>("sidebar/revealed")
                    .is_some_and(|(w, a)| (&w, &a) == (&state.selected_workspace_id, &state.selected_agent_id)),
        };
        if skip {
            if cached.as_ref().is_none_or(|(w, a, s, _, _)| (w, a, s) != current) {
                ui.data_mut(|d| {
                    d.insert_temp(
                        reveal_id,
                        (
                            state.selected_workspace_id.clone(),
                            state.selected_agent_id.clone(),
                            state.viewing_provider_subagent.clone(),
                            versions,
                            true,
                        ),
                    );
                });
            }
            None
        } else {
            let shown = tree.rows().iter().rposition(|row| is_shown(state, row));
            let found = shown.is_some();
            ui.data_mut(|d| {
                d.insert_temp(
                    reveal_id,
                    (
                        state.selected_workspace_id.clone(),
                        state.selected_agent_id.clone(),
                        state.viewing_provider_subagent.clone(),
                        versions,
                        found,
                    ),
                );
            });
            if found && state.viewing_provider_subagent.is_none() {
                remember("sidebar/revealed", (&state.selected_workspace_id, &state.selected_agent_id));
            }
            shown
        }
    } else {
        None
    };

    let group_busy = (!state.busy_workspaces.is_empty() || !state.busy_agents.is_empty())
        .then(|| tree.compute_group_busy(state));
    if let Some(wait) = state.jump_hints.remaining(ui.input(|i| i.time)) {
        crate::pane::changes_in_duration(std::time::Duration::from_secs_f64(wait));
    }
    let jumps: Vec<String> = if state.jump_hints.shown {
        tree.jump_targets().map(ToOwned::to_owned).collect()
    } else {
        Vec::new()
    };
    let (rows, layout) = tree.rows_and_layout(row_h, header_h, row_spacing, group_gap, tail_pad);
    let total = layout.total;

    let area = egui::ScrollArea::vertical().auto_shrink([false, false]);
    let mut lit = None;
    kept_scroll(ui, "sidebar", area, |ui, area| {
        area.show_viewport(ui, |ui, viewport| {
            let width = ui.available_width();
            let origin = ui.max_rect().min;
            ui.set_height(total);
            if let Some(i) = reveal
                && i < rows.len()
            {
                let y = layout.row_tops[i];
                let h = layout.row_bottoms[i] - y;
                let top = Pos2::new(origin.x, origin.y + y);
                scroll_into_view(ui, Rect::from_min_size(top, Vec2::new(1.0, h)));
            }
            let first = layout.row_bottoms.partition_point(|&b| b < viewport.top());
            let mut glides = flow::Rows::default();
            let pins = &layout.pinned_workspace_rows;
            let press_id = ui.scope_id().with(("pinned_workspace_press", &state.daemon_url));
            let mut dragged_row = None;
            let mut drop_line = None;
            // Pointer input already wakes the retained pane while a button is down.
            if pins.len() > 1
                && let Some(press) = ui.data(|d| d.get_temp::<PinnedPress>(press_id))
            {
                let (position, down, released, cancel) = ui.input(|input| (
                    input.pointer.interact_pos(),
                    input.pointer.primary_down(),
                    input.pointer.primary_released(),
                    !input.focused || input.key_pressed(egui::Key::Escape),
                ));
                if !cancel
                    && let Some(position) = position
                    && let Ok(source) = pins.binary_search(&press.row)
                    && let Some(id) = workspace_row_id(&rows[press.row])
                    && press.id == ui.scope_id().with(("ws", id))
                {
                    let dragging = press.dragging || (position.y - press.start_y).abs() >= 5.0;
                    if dragging {
                        let gap = pinned_drop_gap(layout, position.y - origin.y);
                        let after = gap == pins.len();
                        let anchor = pins[gap.min(pins.len() - 1)];
                        if released && gap != source && gap != source + 1
                            && let Some(anchor) = workspace_row_id(&rows[anchor])
                        {
                            actions.reorder_pin = Some((id.to_owned(), anchor.to_owned(), after));
                        } else if down {
                            let y = if after {
                                layout.pinned_section_bottom
                            } else {
                                layout.row_tops[anchor]
                            };
                            drop_line = Some(origin.y + y);
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                        }
                        dragged_row = Some((press.row, down));
                    }
                    if down && dragging && !press.dragging {
                        ui.data_mut(|d| d.insert_temp(press_id, PinnedPress { dragging, ..press }));
                    }
                }
                if !down || cancel {
                    ui.data_mut(|d| d.remove::<PinnedPress>(press_id));
                }
            }
            let mut pin = pins.partition_point(|&row| row < first);
            for i in first..rows.len() {
                let y = layout.row_tops[i];
                if y > viewport.bottom() {
                    break;
                }
                let h = layout.row_bottoms[i] - y;
                let row = &rows[i];
                let slot = Rect::from_min_size(
                    Pos2::new(origin.x, origin.y + y),
                    Vec2::new(width, h),
                );
                let pinned = if pins.get(pin) == Some(&i) && pins.len() > 1 {
                    let pinned = PinnedRow {
                        press_id,
                        row: i,
                        dragging: dragged_row == Some((i, true)),
                        suppress_click: dragged_row == Some((i, false)),
                        previous: pin.checked_sub(1).and_then(|j| workspace_row_id(&rows[pins[j]])),
                        next: pins.get(pin + 1).and_then(|&j| workspace_row_id(&rows[j])),
                    };
                    pin += 1;
                    Some(pinned)
                } else {
                    None
                };
                let before = pill.place();
                let key = row_key(row);
                // The selected row carries the pill, and what is under the pointer is loaded.
                let live = is_shown(state, row) || ui.rect_contains_pointer(slot);
                let jump = match &row.kind {
                    SidebarRowKind::Workspace { workspace_id: id, .. } | SidebarRowKind::Agent { agent_id: id, .. } => {
                        jumps.iter().position(|target| target == id).map(|at| at + 1)
                    }
                    _ => None,
                };
                let lines = if p.win2k {
                    crate::win2k::lines_below(row_depth(row), rows[i + 1..].iter().map(row_depth))
                } else {
                    0
                };
                let slip = glides.row(ui, key, y, slot.top(), || {
                    let mut look = FxHasher::default();
                    row.kind.hash(&mut look);
                    jump.hash(&mut look);
                    lines.hash(&mut look);
                    if let Some(pinned) = &pinned {
                        true.hash(&mut look);
                        pinned.dragging.hash(&mut look);
                    }
                    let is_changed = match &row.kind {
                        SidebarRowKind::GroupHeader { collapse_key, .. } => {
                            let busy = group_busy.as_ref().and_then(|busy| busy.get(collapse_key));
                            busy.map(|cpu| cpu.to_bits()).hash(&mut look);
                            false
                        }
                        SidebarRowKind::Workspace { workspace_id: id, .. }
                        | SidebarRowKind::Agent { agent_id: id, .. }
                        | SidebarRowKind::ProviderSubagent { parent_agent_id: id, .. } => {
                            pane::is_listed_changed(id)
                        }
                        SidebarRowKind::Bundle { members, .. } => {
                            for id in members {
                                (state.workspace_status(id) as u8).hash(&mut look);
                            }
                            members.iter().any(|id| pane::is_listed_changed(id))
                        }
                    };
                    let part = Part {
                        place: slot,
                        live,
                        key: look.finish(),
                        fresh_below: if is_changed { f32::NEG_INFINITY } else { f32::INFINITY },
                        ..Part::new(Pane::Sidebar, key)
                    };
                    pane::slot(ui, part, || {
                        draw_row(ui, state, row, jump, group_busy.as_ref(), slot, p, pill, lines, pinned, actions);
                    });
                });
                if pill.place() != before {
                    pill.carry(Vec2::new(0.0, slip), Rect::EVERYTHING);
                    lit = pill.place();
                }
            }
            if let Some(y) = drop_line {
                let scale = ui.pixels_per_point();
                let thickness = (2.0 * scale).round().max(1.0) / scale;
                let y = ((y - thickness * 0.5) * scale).round() / scale;
                let left = origin.x + ROW_INSET_X;
                let right = origin.x + width - ROW_INSET_X;
                ui.painter().rect_filled(
                    Rect::from_min_max(Pos2::new(left + 3.0, y), Pos2::new(right, y + thickness)),
                    CornerRadius::same(1),
                    p.accent_bright,
                );
                ui.painter().circle_filled(
                    Pos2::new(left + 3.0, y + thickness * 0.5),
                    3.0,
                    p.accent_bright,
                );
            }
        })
    });
    if let Some(place) = lit {
        let (by, clip) = flow::carried(list_id("sidebar"), place);
        pill.carry(by, clip);
    }
}

/// The 1-9 workspace jump badge shown while Cmd/Ctrl is held. Returns its width.
fn paint_jump_number(ui: &Ui, p: &Palette, slot: Rect, cy: f32, number: usize) -> f32 {
    let size = ui_row(18.0);
    let center = Pos2::new(slot.right() - TRAILING_X - size * 0.5, cy);
    let cap = Rect::from_center_size(center, Vec2::splat(size));
    let fill = p.surface_sidebar.blend(Tone::Accent.badge_fill(p));
    let stroke = p.accent.gamma_multiply(0.55);
    let text_color = p.status_text(p.accent_bright, fill);
    ui.painter().rect(cap, CornerRadius::same(5), fill, Stroke::new(1.0, stroke), egui::StrokeKind::Inside);
    let font = ui_font(Weight::SemiBold, 11.0);
    paint_cached_text(ui.painter(), center, Align2::CENTER_CENTER, number.to_string(), font, text_color);
    size
}

fn row_key(row: &SidebarRow) -> egui::Id {
    match &row.kind {
        SidebarRowKind::GroupHeader { collapse_key, .. } => {
            egui::Id::unique(("sidebar_row", 0u8, collapse_key))
        }
        SidebarRowKind::Workspace { workspace_id, .. } => {
            egui::Id::unique(("sidebar_row", 1u8, workspace_id))
        }
        SidebarRowKind::Agent { agent_id, .. } => {
            egui::Id::unique(("sidebar_row", 2u8, agent_id))
        }
        SidebarRowKind::Bundle { collapse_key, .. } => {
            egui::Id::unique(("sidebar_row", 3u8, collapse_key))
        }
        SidebarRowKind::ProviderSubagent { parent_agent_id, subagent_id, .. } => {
            egui::Id::unique(("sidebar_row", 4u8, parent_agent_id, subagent_id))
        }
    }
}

fn apply_actions(
    ctx: &egui::Context,
    state: &mut AppState,
    tree: &mut SidebarTree,
    actions: ListActions,
) {
    if let Some((target, name)) = actions.rename {
        state.rename(target, name);
    }
    if let Some(id) = actions.open_workspace {
        state.select_workspace(id);
    }
    if let Some((parent_id, sub_id)) = actions.open_provider_subagent {
        state.open_provider_subagent(parent_id, sub_id);
    } else if let Some(id) = actions.beside {
        state.split_active(crate::tabs_layout::SplitAxis::Horizontal, Some(id));
    } else if let Some(id) = actions.open_agent {
        state.select_agent(id);
    }
    if let Some((parent_id, sub_id)) = actions.archive_provider_subagent {
        state.archive_provider_subagent(parent_id, sub_id);
        tree.mark_dirty();
    }
    if let Some(id) = actions.close_tab {
        state.ask_to_close_tab(&id);
    }
    if let Some(ws_id) = actions.new_agent_in_workspace {
        state.open_new_agent_in_workspace(Some(ws_id));
    }
    if let Some((id, name)) = actions.remove_project {
        state.ask_to_remove_project(id, name);
    }
    if let Some(dir) = actions.new_workspace_in_dir {
        state.open_new_workspace_in_dir(dir);
    }
    if let Some(id) = actions.archive_workspace {
        state.ask_to_archive_workspace(id);
        tree.mark_dirty();
    }
    if let Some(id) = actions.archive_agent {
        state.ask_to_archive_agent(id);
        tree.mark_dirty();
    }
    if let Some((id, anchor, after)) = actions.reorder_pin
        && state.reorder_pinned_workspace(&id, &anchor, after)
    {
        tree.mark_dirty();
        ctx.request_repaint();
    }
    if let Some(id) = actions.toggle_pin_workspace {
        state.toggle_workspace_pin(id);
        tree.mark_dirty();
    }
    if let Some(id) = actions.toggle_pin_agent {
        if !state.pinned_ids.remove(&id) {
            state.pinned_ids.insert(id);
        }
        state.rebuild_sorted_agents();
        tree.mark_dirty();
    }
    if let Some(group) = actions.toggle_group {
        if !state.collapsed_groups.remove(&group) {
            state.collapsed_groups.insert(group);
        }
        tree.mark_dirty();
    }
    if let Some((set, member)) = actions.toggle_focus {
        state.toggle_focus_member(&set, member);
        tree.mark_dirty();
    }
    if let Some((name, member)) = actions.new_focus {
        let name = state.add_focus_set(&name, [member].into());
        state.show_toast(Toast::done(format!("Made the focus set {name}")).detail("Choose it above the list"));
    }
    if let Some(dir) = actions.copy_dir {
        crate::clipboard::write_clipboard_text(ctx, &dir);
        state.show_toast(Toast::done("Copied path"));
    }
    if let Some(id) = actions.copy_id {
        crate::clipboard::write_clipboard_text(ctx, &id);
        state.show_toast(Toast::done("Copied ID"));
    }
    if let Some(branch) = actions.copy_branch {
        crate::clipboard::write_clipboard_text(ctx, &branch);
        state.show_toast(Toast::done("Copied branch name"));
    }
    if let Some(dir) = actions.open_dir {
        super::file_menu::open_folder(state, std::path::Path::new(&dir));
    }
    if let Some(workspace_id) = actions.mark_workspace_read {
        state.ask_or_warn(Ask::MarkWorkspaceRead { workspace_id }, "Not marked as read");
    }
    if let Some(workspace_id) = actions.mark_workspace_unread {
        state.ask_or_warn(Ask::MarkWorkspaceUnread { workspace_id }, "Not marked as unread");
    }
}

/// How many rows of the tree a row is in.
fn row_depth(row: &SidebarRow) -> u16 {
    match &row.kind {
        SidebarRowKind::GroupHeader { depth, .. } => *depth,
        SidebarRowKind::Workspace { guide_depth, .. }
        | SidebarRowKind::Bundle { guide_depth, .. }
        | SidebarRowKind::Agent { guide_depth, .. }
        | SidebarRowKind::ProviderSubagent { guide_depth, .. } => *guide_depth,
    }
    .into()
}

#[allow(clippy::too_many_arguments)]
fn draw_row(
    ui: &Ui,
    state: &AppState,
    row: &SidebarRow,
    jump: Option<usize>,
    group_busy: Option<&std::collections::HashMap<String, f32>>,
    slot: Rect,
    p: &Palette,
    pill: &Pill,
    lines: u32,
    reorder: Option<PinnedRow<'_>>,
    actions: &mut ListActions,
) {
    match &row.kind {
        SidebarRowKind::GroupHeader {
            collapse_key,
            label,
            count_label,
            collapsed,
            identity,
            project_root,
            depth,
            ..
        } => {
            let density = state.config.density;
            let compact = density == DensityPreset::Compact;
            let row_spacing = density.sidebar_row_spacing();
            let id = ui.scope_id().with(("group", collapse_key));
            let resp = ui.interact(slot, id, Sense::click());
            crate::render_cache::record_widget(&resp);
            let hot = resp.hovered() || resp.has_focus() || pointer_in(ui, slot) || has_open_menu(ui, &resp);
            paint_row_fill(ui, p, pill, id, slot, false, hot, compact);
            paint_row_focus(ui, p, slot, resp.has_focus(), compact);
            let cy = slot.center().y;
            paint_tree_guides(ui, slot, cy, *depth, row_spacing, lines, p);

            let indent = f32::from(*depth) * INDENT_STEP;
            let mut left = slot.left() + if p.win2k { 18.0 } else { 16.0 };
            let is_pinned_section = collapse_key == "Pinned" && identity.is_none();
            if is_pinned_section {
                let center = Pos2::new(slot.left() + ICON_COLUMN_X + indent, cy);
                paint_icon(ui, Icon::Pin, center, 14.0, p.accent_bright);
                left = slot.left() + TEXT_COLUMN_X + indent;
            } else if let Some(identity) = identity {
                let center = Pos2::new(slot.left() + ICON_COLUMN_X + indent, cy);
                let image = state.project_icon_for_collapse_key(collapse_key);
                let icon_size = if compact { 14.0 } else { 16.0 };
                paint_project_icon(ui, center, icon_size, image, *identity);
                left = slot.left() + TEXT_COLUMN_X + indent;
            }
            let mut right = slot.right() - TRAILING_X - 8.0;
            if hot && let Some(dir) = project_root {
                let plus_at = Pos2::new(
                    slot.right() - ROW_INSET_X - if compact { 11.0 } else { 14.0 },
                    cy,
                );
                let plus = row_action_button(Icon::Plus, "New workspace", compact);
                if plus.show_at(ui, p, plus_at, id.with("new_ws")).clicked() {
                    actions.new_workspace_in_dir = Some(dir.clone());
                }
                right = slot.right() - ROW_INSET_X - if compact { 25.0 } else { 30.0 };
            } else {
                right -= paint_trailing_text(ui, p, slot, cy, count_label);
                let busy_sum: f32 = group_busy
                    .and_then(|m| m.get(collapse_key))
                    .copied()
                    .unwrap_or(0.0);
                if busy_sum > 0.0 {
                    let cores = state.processes.snapshot.cores;
                    right -= paint_cpu_use(ui, p, right, cy, busy_sum, cores) + 6.0;
                }
            }
            let tint = if hot { p.foreground } else { p.foreground_muted };
            let label_w = fit::paint_text(
                ui.painter(),
                left,
                cy,
                (right - if p.win2k { 4.0 } else { 20.0 } - left).max(0.0),
                label,
                ui_font(Weight::Medium, 13.0),
                tint,
            );
            if p.win2k {
                paint_tree_box(ui, slot, cy, *depth, *collapsed);
            } else if (*collapsed || hot || is_pinned_section) && left + label_w + 16.0 <= right {
                let chevron = if *collapsed {
                    Icon::ChevronRight
                } else {
                    Icon::ChevronDown
                };
                let center = Pos2::new(left + label_w + 10.0, cy);
                paint_icon(ui, chevron, center, 12.0, p.foreground_muted);
            }
            resp.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::DisclosureTriangle,
                    ui.is_enabled(),
                    !*collapsed,
                    label,
                )
            });
            if let Some(dir) = project_root {
                context_menu(&resp, |ui| {
                    let new_row = MenuRow { icon: Some(Icon::Plus), label: "New workspace", ..Default::default() };
                    if menu_row(ui, p, new_row).clicked() {
                        actions.new_workspace_in_dir = Some(dir.clone());
                    }
                    let copy_row = MenuRow { icon: Some(Icon::Copy), label: "Copy path", ..Default::default() };
                    if menu_row(ui, p, copy_row).clicked() {
                        actions.copy_dir = Some(dir.clone());
                    }
                    open_folder_row(ui, state, p, dir, actions);
                    if let Some(id) = state.project_by_root.get(dir.trim_end_matches('/')) {
                        focus_set_rows(ui, state, p, label, id, actions);
                        menu_separator(ui, p);
                        let remove_row = MenuRow {
                            icon: Some(Icon::Trash),
                            label: "Remove project",
                            danger: true,
                            ..Default::default()
                        };
                        if menu_row(ui, p, remove_row).clicked() {
                            actions.remove_project = Some((id.clone(), label.clone()));
                        }
                    }
                });
            }
            if actions.new_workspace_in_dir.is_none() {
                flow::opens(&resp);
            }
            let arrow_toggle = resp.has_focus()
                && ui.input_mut(|input| {
                    if *collapsed {
                        input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)
                    } else {
                        input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)
                    }
                });
            if (resp.clicked() || arrow_toggle) && actions.new_workspace_in_dir.is_none() {
                actions.toggle_group = Some(collapse_key.clone());
            }
        }
        SidebarRowKind::Workspace { .. } => {
            draw_workspace_row(ui, state, row, jump, slot, p, pill, lines, reorder, actions);
        }
        SidebarRowKind::Agent { .. } => draw_agent_row(ui, state, row, jump, slot, p, pill, lines, actions),
        SidebarRowKind::ProviderSubagent { .. } => {
            draw_provider_subagent_row(ui, state, row, slot, p, pill, lines, actions);
        }
        SidebarRowKind::Bundle { .. } => draw_bundle_row(ui, state, row, slot, p, pill, lines, actions),
    }
}

/// One row for related workspaces, with a dot for the status of each.
#[allow(clippy::too_many_arguments)]
fn draw_bundle_row(
    ui: &Ui,
    state: &AppState,
    row: &SidebarRow,
    slot: Rect,
    p: &Palette,
    pill: &Pill,
    lines: u32,
    actions: &mut ListActions,
) {
    const DOT_STEP: f32 = 7.0;
    const MOST_DOTS: usize = 12;
    let SidebarRowKind::Bundle { collapse_key, label, members, collapsed, guide_depth } = &row.kind else {
        return;
    };
    let density = state.config.density;
    let compact = density == DensityPreset::Compact;
    let id = ui.scope_id().with(("bundle", collapse_key));
    let resp = ui.interact(slot, id, Sense::click());
    crate::render_cache::record_widget(&resp);
    let hot = resp.hovered() || resp.has_focus() || has_open_menu(ui, &resp);
    let selected = is_shown(state, row) && state.active_view == ActiveView::Conversation;
    let p = &p.in_row(selected);
    let fill_slot = beside_tree(slot, *guide_depth, p);
    paint_row_fill(ui, p, pill, id, fill_slot, selected, hot, compact);
    paint_row_focus(ui, p, fill_slot, resp.has_focus(), compact);
    let cy = slot.center().y;
    paint_tree_guides(ui, slot, cy, *guide_depth, density.sidebar_row_spacing(), lines, p);

    let indent = f32::from(*guide_depth) * INDENT_STEP;
    let chevron = if *collapsed { Icon::ChevronRight } else { Icon::ChevronDown };
    let center = Pos2::new(slot.left() + ICON_COLUMN_X + indent, cy);
    if p.win2k {
        paint_tree_box(ui, slot, cy, *guide_depth, *collapsed);
        paint_icon(ui, Icon::Group, center, 16.0, p.foreground_muted);
    } else {
        paint_icon(ui, chevron, center, 12.0, p.foreground_muted);
    }
    let left = slot.left() + TEXT_COLUMN_X + indent;
    let mut right = slot.right() - TRAILING_X;
    right -= paint_trailing_text(ui, p, slot, cy, &members.len().to_string()) + 8.0;
    // The ones that want something come first, so that they are never among those left out.
    let mut statuses: Vec<AgentStatus> = members.iter().map(|id| state.workspace_status(id)).collect();
    statuses.sort_unstable();
    let max_dots = (((right - (left + 36.0)).max(0.0) / DOT_STEP).floor() as usize).min(MOST_DOTS);
    statuses.truncate(max_dots);
    for status in statuses.into_iter().rev() {
        ui.painter().circle_filled(Pos2::new(right - 2.5, cy), 2.5, super::tabs::dot_color(p, status));
        right -= DOT_STEP;
    }
    let tint = if hot || selected { p.foreground } else { p.foreground.lerp_to_gamma(p.foreground_muted, 0.4) };
    paint_truncated_text(
        ui.painter(),
        left,
        cy,
        (right - 6.0 - left).max(0.0),
        label,
        ui_font(Weight::Regular, 13.0),
        tint,
    );
    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::DisclosureTriangle,
            ui.is_enabled(),
            !*collapsed,
            format!("{label}, {} workspaces", members.len()),
        )
    });
    flow::opens(&resp);
    let arrow_toggle = resp.has_focus()
        && ui.input_mut(|input| {
            if *collapsed {
                input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)
            } else {
                input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)
            }
        });
    if resp.clicked() || arrow_toggle {
        actions.toggle_group = Some(collapse_key.clone());
    }
}

/// A dashed ring and how much a workspace waits for, nothing for 0. Returns the room it took.
fn paint_waiting_count(ui: &Ui, p: &Palette, right: f32, cy: f32, count: usize) -> f32 {
    if count == 0 {
        return 0.0;
    }
    let font = ui_font(Weight::Medium, 11.0);
    let at = Pos2::new(right, cy);
    let width = paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, &count.to_string(), font, p.dot_running).width();
    paint_waiting_ring(ui.painter(), Pos2::new(right - width - 9.0, cy), 5.0, p.dot_running);
    width + 23.0
}

/// Paints one vertical guide per ancestor, under the centre of that ancestor's icon. The Windows
/// 2000 theme joins them to the icon at the height `icon_y`; `lines` are those that go on below.
fn paint_tree_guides(ui: &Ui, slot: Rect, icon_y: f32, levels: u8, row_spacing: f32, lines: u32, p: &Palette) {
    if p.win2k {
        let center = Pos2::new(slot.left() + ICON_COLUMN_X + f32::from(levels) * INDENT_STEP, icon_y);
        let icon = Rect::from_center_size(center, Vec2::splat(16.0));
        let y = Rangef::new(slot.top(), slot.bottom() + row_spacing);
        let to = Some(icon.left());
        return crate::win2k::paint_tree_lines(ui.painter(), icon, to, y, INDENT_STEP, levels.into(), lines);
    }
    for level in 0..levels {
        let x = slot.left() + ICON_COLUMN_X + f32::from(level) * INDENT_STEP;
        let y = Rangef::new(slot.top(), slot.bottom() + row_spacing);
        paint_vertical_rule(ui, x.floor(), y, p.tree_guide);
    }
}

/// The box of the Windows 2000 theme that opens a row `levels` deep, in front of its icon.
fn paint_tree_box(ui: &Ui, slot: Rect, icon_y: f32, levels: u8, closed: bool) -> Rect {
    let x = slot.left() + ICON_COLUMN_X - INDENT_STEP + f32::from(levels) * INDENT_STEP;
    let center = Pos2::new(x.floor() + 0.5, icon_y);
    crate::win2k::paint_tree_box(ui.painter(), center, closed);
    Rect::from_center_size(center, Vec2::splat(16.0))
}

/// The part of a row that is filled while it is selected. A tree of the Windows 2000 theme leaves
/// its lines out.
fn beside_tree(slot: Rect, levels: u8, p: &Palette) -> Rect {
    let lines = if p.win2k { ICON_COLUMN_X - 11.0 - ROW_INSET_X + f32::from(levels) * INDENT_STEP } else { 0.0 };
    slot.with_min_x(slot.left() + lines)
}

#[allow(clippy::too_many_arguments)]
fn draw_workspace_row(
    ui: &Ui,
    state: &AppState,
    row: &SidebarRow,
    jump: Option<usize>,
    slot: Rect,
    p: &Palette,
    pill: &Pill,
    lines: u32,
    reorder: Option<PinnedRow<'_>>,
    actions: &mut ListActions,
) {
    let SidebarRowKind::Workspace {
        workspace_id,
        title,
        meta,
        identity_color,
        identity_initial,
        pinned,
        inside_project_group,
        guide_depth,
        expandable,
        collapse_key,
        collapsed,
        agent_count,
        project_root,
        ..
    } = &row.kind
    else {
        return;
    };
    let Some(ws) = state.workspaces.get(workspace_id) else {
        return;
    };
    let id = ui.scope_id().with(("ws", workspace_id));
    let sense = if reorder.is_some() { Sense::click_and_drag() } else { Sense::click() };
    let resp = ui.interact(slot, id, sense);
    if let Some(reorder) = &reorder {
        if resp.is_pointer_button_down_on()
            && let Some(start) = ui.input(|input| {
                if input.pointer.button_pressed(egui::PointerButton::Primary) {
                    input.pointer.press_origin()
                } else {
                    None
                }
            })
        {
            resp.request_focus();
            ui.data_mut(|d| d.insert_temp(reorder.press_id, PinnedPress {
                id, row: reorder.row, start_y: start.y, dragging: false,
            }));
        }
        if resp.has_focus() {
            let alt = egui::Modifiers::ALT;
            let target = ui.input_mut(|input| {
                if input.consume_key(alt, egui::Key::ArrowUp) {
                    reorder.previous.map(|id| (id, false))
                } else if input.consume_key(alt, egui::Key::ArrowDown) {
                    reorder.next.map(|id| (id, true))
                } else {
                    None
                }
            });
            if let Some((target, after)) = target {
                actions.reorder_pin = Some((workspace_id.clone(), target.to_owned(), after));
            }
        }
    }
    crate::render_cache::record_widget(&resp);
    let hovered = resp.hovered() || resp.has_focus() || pointer_in(ui, slot);
    let starts_agent = state.starts_agent_in() == Some(workspace_id.as_str());
    let is_open = state.selected_workspace_id.as_deref() == Some(workspace_id.as_str());
    // The chat of the pinned Manager has a row of its own above the list.
    let shows_manager = state.manager_row_visible() && state.is_manager_chat_selected();
    let shows_agent = is_open && state.active_view == ActiveView::Conversation && !shows_manager;
    // Terminals, browser tabs, and the desktop tab belong to the workspace/host, not to one agent.
    let shows_tab = is_open
        && matches!(
            state.active_view,
            ActiveView::Terminal | ActiveView::Browser | ActiveView::Cua
        );
    let is_active_ws = starts_agent || shows_agent || shows_tab;
    if !is_active_ws && ui.rect_contains_pointer(slot) {
        actions.hovered = Some((id, SidebarHoverTarget::Workspace(workspace_id.clone())));
    }
    // With agents below, highlight the workspace only if no agent row is visible.
    let agents_listed = *expandable && !*collapsed;
    let agent_selected = agents_listed
        && state.selected_agent_id.as_deref().is_some_and(|id| {
            state.agent_in_row(ws, state.agents_in(workspace_id)) != Some(id)
        });
    let density = state.config.density;
    let compact = density == DensityPreset::Compact;
    let selected = starts_agent || shows_tab || (shows_agent && !agent_selected);
    let p = &p.in_row(selected);
    let lit = hovered || has_open_menu(ui, &resp);
    let fill_slot = beside_tree(slot, *guide_depth, p);
    paint_row_fill(ui, p, pill, id, fill_slot, selected, lit, compact);

    if reorder.as_ref().is_some_and(|row| row.dragging) {
        ui.painter().rect_filled(
            fill_slot.shrink2(Vec2::new(ROW_INSET_X, 0.0)),
            row_radius(p, compact),
            p.accent_bright.gamma_multiply(0.16),
        );
    }
    paint_row_focus(ui, p, fill_slot, resp.has_focus(), compact);

    let two_line = density.is_two_line_sidebar() && !meta.is_empty();
    let title_y = if two_line {
        slot.center().y - ui_row(8.0)
    } else {
        slot.center().y
    };
    paint_tree_guides(ui, slot, title_y, *guide_depth, density.sidebar_row_spacing(), lines, p);
    let indent = f32::from(*guide_depth) * INDENT_STEP;
    let icon_center = Pos2::new(slot.left() + ICON_COLUMN_X + indent, title_y);
    let anim_time = state.anim_time();
    let status = state.workspace_status(workspace_id);
    let waiting_on = state.workspace_waiting_on(workspace_id);

    let mut toggled_expand = false;
    if *expandable && resp.has_focus() {
        let arrow_toggle = ui.input_mut(|input| {
            if *collapsed {
                input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)
            } else {
                input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)
            }
        });
        if arrow_toggle {
            actions.toggle_group = Some(collapse_key.clone());
            toggled_expand = true;
        }
    }
    if *expandable && p.win2k {
        let place = paint_tree_box(ui, slot, title_y, *guide_depth, *collapsed);
        let box_resp = ui.interact(place, id.with("expand"), Sense::click());
        crate::render_cache::record_widget(&box_resp);
        box_resp.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::DisclosureTriangle,
                ui.is_enabled(),
                !*collapsed,
                format!("{title} agents"),
            )
        });
        flow::opens_below(slot, &box_resp);
        if box_resp.clicked() {
            actions.toggle_group = Some(collapse_key.clone());
            toggled_expand = true;
        }
    }
    if *expandable && !p.win2k && (*collapsed || hovered) {
        let chevron = if *collapsed {
            Icon::ChevronRight
        } else {
            Icon::ChevronDown
        };
        let chev_rect = Rect::from_center_size(icon_center, Vec2::splat(18.0));
        let chev_resp = ui.interact(chev_rect, id.with("expand"), Sense::click());
        crate::render_cache::record_widget(&chev_resp);
        chev_resp.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::DisclosureTriangle,
                ui.is_enabled(),
                !*collapsed,
                format!("{title} agents"),
            )
        });
        let tint = if chev_resp.hovered() { p.foreground } else { p.foreground_muted };
        paint_icon(ui, chevron, icon_center, 12.0, tint);
        flow::opens_below(slot, &chev_resp);
        if chev_resp.clicked() {
            actions.toggle_group = Some(collapse_key.clone());
            toggled_expand = true;
        }
    } else if *inside_project_group {
        let shake = motion::paint_moment(ui.painter(), p, icon_center, workspace_id);
        paint_status_indicator(ui.painter(), icon_center + shake, status, p, anim_time);
    } else {
        let image = ws
            .project_id
            .as_deref()
            .and_then(|pid| state.project_icon_for_project_id(pid))
            .or_else(|| state.project_icon_for_cwd(ws.directory()));
        let fallback = (*identity_color, *identity_initial);
        let icon_size = if compact { 14.0 } else { 16.0 };
        paint_project_icon(ui, icon_center, icon_size, image, fallback);
        let dot = icon_center + Vec2::splat(if compact { 5.0 } else { 7.0 });
        let behind = if selected {
            p.surface_sidebar_selected
        } else if lit {
            p.surface_sidebar.blend(hover_fill(p))
        } else {
            p.surface_sidebar
        };
        let shake = motion::paint_moment(ui.painter(), p, dot, workspace_id);
        paint_status_badge(ui.painter(), dot + shake, status, p, behind, anim_time);
    }

    super::ping::mark_viewport(
        ui,
        &format!("workspace.{workspace_id}"),
        slot.shrink2(Vec2::new(ROW_INSET_X, 0.0)),
    );

    let left = slot.left() + TEXT_COLUMN_X + indent;
    let action_y = if two_line { slot.center().y } else { title_y };
    let mut right = slot.right() - TRAILING_X;
    if let Some(number) = jump {
        right -= paint_jump_number(ui, p, slot, title_y, number) + 8.0;
    } else if hovered {
        let step = if compact { 20.0 } else { 24.0 };
        let edge = if compact { 11.0 } else { 14.0 };
        right = slot.right() - ROW_INSET_X - if compact { 4.0 } else { 6.0 } - 3.0 * step;
        let archive = row_action_button(Icon::Archive, "Archive workspace", compact).danger();
        let archive_at = Pos2::new(slot.right() - ROW_INSET_X - edge, action_y);
        let pin = if *pinned {
            row_action_button(Icon::PinOff, "Unpin workspace", compact)
        } else {
            row_action_button(Icon::Pin, "Pin workspace", compact)
        };
        let pin_at = archive_at - Vec2::new(step, 0.0);
        let new_agent = row_action_button(Icon::Plus, "New agent in workspace", compact);
        let new_at = pin_at - Vec2::new(step, 0.0);
        if new_agent.show_at(ui, p, new_at, id.with("new_agent")).clicked() {
            actions.new_agent_in_workspace = Some(workspace_id.clone());
        } else if pin.show_at(ui, p, pin_at, id.with("pin")).clicked() {
            actions.toggle_pin_workspace = Some(workspace_id.clone());
        } else if archive
            .show_at(ui, p, archive_at, id.with("archive"))
            .clicked()
        {
            actions.archive_workspace = Some(workspace_id.clone());
        }
    } else if let Some(cpu) = state.busy_workspaces.get(workspace_id) {
        let cores = state.processes.snapshot.cores;
        right -= paint_cpu_use(ui, p, right, title_y, *cpu, cores) + 8.0;
        if right - left >= 56.0 {
            right -= paint_waiting_count(ui, p, right, title_y, waiting_on);
        }
    } else {
        let trailing_w = match state.config.sidebar_trailing {
            SidebarTrailing::Timestamp => {
                if let Some(secs) = state.workspace_updated_secs(workspace_id) {
                    let text = relative_time(secs, state.frame_now_secs);
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_secs(30));
                    paint_trailing_text(ui, p, slot, title_y, &text)
                } else {
                    0.0
                }
            }
            SidebarTrailing::Changes => {
                let stat = state.workspaces.get(workspace_id).and_then(|ws| ws.diff_stat.as_ref());
                let stats = stat.map_or((0, 0), |stat| (stat.additions, stat.deletions));
                paint_diff_stats(ui, p, right, title_y, stats)
            }
            SidebarTrailing::Provider => {
                if let Some(first_agent) = state.agents_in(workspace_id).first()
                    && let Some(entry) = state.agents.get(first_agent)
                {
                    let icon = Icon::for_provider(&entry.snapshot.provider);
                    let center = Pos2::new(right - 7.0, title_y);
                    paint_icon(ui, icon, center, 14.0, p.foreground_extra_muted);
                    14.0
                } else {
                    0.0
                }
            }
            _ => 0.0,
        };
        if trailing_w > 0.0 {
            right -= trailing_w + 8.0;
        }
        if right - left >= 56.0 {
            right -= paint_waiting_count(ui, p, right, title_y, waiting_on);
        }
        if *agent_count > 1 && !agents_listed && !two_line && right - left >= 56.0 {
            let count = paint_cached_text(
                ui.painter(),
                Pos2::new(right, title_y),
                Align2::RIGHT_CENTER,
                &agent_count.to_string(),
                ui_font(Weight::Regular, 11.0),
                p.foreground_extra_muted,
            );
            // The classic drawing is 16 px wide.
            let icon_at = Pos2::new(count.left() - if p.win2k { 11.0 } else { 9.0 }, title_y);
            paint_icon(ui, Icon::Bot, icon_at, 12.0, p.foreground_extra_muted);
            right = icon_at.x - 14.0;
        }
        if *pinned && state.sidebar_grouping != SidebarGrouping::ByProject && right - left >= 48.0 {
            let center = Pos2::new(right - 6.0, title_y);
            paint_icon(ui, Icon::Pin, center, 12.0, p.foreground_extra_muted);
            right -= 18.0;
        }
        if let Some(pull) = ws.pull_request() && right - left >= 48.0 {
            let behind = if selected {
                p.surface_sidebar_selected
            } else if lit {
                p.surface_sidebar.blend(hover_fill(p))
            } else {
                p.surface_sidebar
            };
            paint_sidebar_mark(ui, p, pull, Pos2::new(right - 6.0, title_y), 12.0, behind);
            right -= 20.0;
        }
    }

    let unread = matches!(status, AgentStatus::NeedsInput | AgentStatus::Unread);
    let weight = if unread || is_active_ws {
        Weight::Medium
    } else {
        Weight::Regular
    };
    let title_color = if selected || is_active_ws || hovered || unread {
        p.foreground
    } else {
        p.foreground.lerp_to_gamma(p.foreground_muted, 0.4)
    };
    fit::paint_text(
        ui.painter(),
        left,
        title_y,
        (right - left).max(0.0),
        title,
        ui_font(weight, 13.0),
        title_color,
    );
    if two_line {
        let meta_right = if hovered && jump.is_none() {
            right
        } else {
            slot.right() - TRAILING_X
        };
        fit::paint_text(
            ui.painter(),
            left,
            slot.center().y + ui_row(9.0),
            (meta_right - left).max(0.0),
            meta,
            ui_font(Weight::Regular, 11.0),
            p.foreground_extra_muted,
        );
    }
    resp.widget_info(|| {
        let role = egui::Role::Button;
        if reorder.is_none() && waiting_on == 0 {
            return egui::WidgetInfo::selected(role, ui.is_enabled(), selected, title);
        }
        let mut label = title.to_string();
        if waiting_on > 0 {
            label.push_str(&format!(", waiting for {waiting_on}"));
        }
        if reorder.is_some() {
            label.push_str(", pinned workspace. Alt Up or Alt Down to reorder");
        }
        egui::WidgetInfo::selected(role, ui.is_enabled(), selected, label)
    });
    let ws_dir = ws.directory();
    context_menu(&resp, |ui| {
        let target = RenameTarget::Workspace(workspace_id.clone());
        actions.rename = super::workspace_tab::rename_menu(ui, state, &resp, target, ws.display_name());
        let new_row = MenuRow {
            icon: Some(Icon::Plus),
            label: "New agent in workspace",
            ..Default::default()
        };
        if menu_row(ui, p, new_row).clicked() {
            actions.new_agent_in_workspace = Some(workspace_id.clone());
        }
        let pin_row = MenuRow {
            icon: Some(if *pinned { Icon::PinOff } else { Icon::Pin }),
            label: if *pinned { "Unpin workspace" } else { "Pin workspace" },
            ..Default::default()
        };
        if menu_row(ui, p, pin_row).clicked() {
            actions.toggle_pin_workspace = Some(workspace_id.clone());
        }
        match state.workspace_status(workspace_id) {
            AgentStatus::Unread | AgentStatus::Failed | AgentStatus::RateLimited => {
                let row = MenuRow { icon: Some(Icon::Check), label: "Mark as read", ..Default::default() };
                if menu_row(ui, p, row).clicked() {
                    actions.mark_workspace_read = Some(workspace_id.clone());
                }
            }
            AgentStatus::Idle if ws.status == "done" && state.features().workspace_mark_unread => {
                let row = MenuRow { icon: Some(Icon::CircleDot), label: "Mark as unread", ..Default::default() };
                if menu_row(ui, p, row).clicked() {
                    actions.mark_workspace_unread = Some(workspace_id.clone());
                }
            }
            _ => {}
        }
        // Without a header, the project's own actions are here.
        let project = project_root.as_ref().zip(ws.project_id.as_ref());
        match project {
            Some((dir, project_id)) => {
                let row = MenuRow { icon: Some(Icon::FolderPlus), label: "New workspace in project", ..Default::default() };
                if menu_row(ui, p, row).clicked() {
                    actions.new_workspace_in_dir = Some(dir.clone());
                }
                focus_set_rows(ui, state, p, ws.effective_project_name(), project_id, actions);
            }
            None => focus_set_rows(ui, state, p, ws.display_name(), workspace_id, actions),
        }
        if !ws_dir.is_empty() {
            let copy_row = MenuRow {
                icon: Some(Icon::Copy),
                label: "Copy path",
                ..Default::default()
            };
            if menu_row(ui, p, copy_row).clicked() {
                actions.copy_dir = Some(ws_dir.to_owned());
            }
        }
        let copy_id_row = MenuRow {
            icon: Some(Icon::Copy),
            label: "Copy ID",
            ..Default::default()
        };
        if menu_row(ui, p, copy_id_row).clicked() {
            actions.copy_id = Some(workspace_id.clone());
        }
        if let Some(branch) = ws.branch.as_deref().map(str::trim).filter(|branch| !branch.is_empty()) {
            let row = MenuRow { icon: Some(Icon::GitBranch), label: "Copy branch name", ..Default::default() };
            if menu_row(ui, p, row).clicked() {
                actions.copy_branch = Some(branch.to_owned());
            }
        }
        if !ws_dir.is_empty() {
            open_folder_row(ui, state, p, ws_dir, actions);
        }
        if let Some(pull) = ws.pull_request().filter(|pull| is_web_link(&pull.url)) {
            let label = format!("Open {} {}", pull.noun().to_lowercase(), pull.name());
            let row = MenuRow { icon: Some(Icon::ExternalLink), label: &label, ..Default::default() };
            if menu_row(ui, p, row).clicked() {
                if let Err(err) = crate::browser::open_external_url(&pull.url) {
                    log::warn!("failed to open pull request link: {err}");
                    ui.ctx().open_url(egui::OpenUrl::new_tab(&pull.url));
                }
            }
        }
        menu_separator(ui, p);
        let archive_row = MenuRow {
            icon: Some(Icon::Archive),
            label: "Archive workspace",
            danger: true,
            ..Default::default()
        };
        if menu_row(ui, p, archive_row).clicked() {
            actions.archive_workspace = Some(workspace_id.clone());
        }
        if let Some((_, project_id)) = project {
            let row = MenuRow { icon: Some(Icon::Trash), label: "Remove project", danger: true, ..Default::default() };
            if menu_row(ui, p, row).clicked() {
                actions.remove_project = Some((project_id.clone(), ws.effective_project_name().to_owned()));
            }
        }
    });
    if resp.clicked()
        && !reorder.as_ref().is_some_and(|row| row.suppress_click)
        && !toggled_expand
        && actions.toggle_pin_workspace.is_none()
        && actions.archive_workspace.is_none()
        && actions.new_agent_in_workspace.is_none()
    {
        actions.open_workspace = Some(workspace_id.clone());
    }
}

/// Offers to open a folder of this computer in its file manager.
fn open_folder_row(ui: &mut Ui, state: &AppState, p: &Palette, dir: &str, actions: &mut ListActions) {
    if !state.is_local_host() {
        return;
    }
    let row = MenuRow { icon: Some(Icon::FolderOpen), label: "Open in file manager", ..Default::default() };
    if menu_row(ui, p, row).clicked() {
        actions.open_dir = Some(dir.to_owned());
    }
}

/// The text about a spent quota on a row, readable also on its own tint.
fn quota_ink(p: &Palette, selected: bool, lit: bool) -> egui::Color32 {
    let ink = p.dot_rate_limit;
    let row = if selected {
        p.surface_sidebar.blend(super::widgets::selected_fill(p))
    } else if lit {
        p.surface_sidebar.blend(hover_fill(p))
    } else {
        p.surface_sidebar
    };
    p.status_text(ink, row.blend(ink.gamma_multiply(0.14)))
}

#[allow(clippy::too_many_arguments)]
fn draw_agent_row(
    ui: &Ui,
    state: &AppState,
    row: &SidebarRow,
    jump: Option<usize>,
    slot: Rect,
    p: &Palette,
    pill: &Pill,
    lines: u32,
    actions: &mut ListActions,
) {
    let SidebarRowKind::Agent {
        agent_id,
        title,
        meta,
        identity_color,
        identity_initial,
        pinned,
        inside_project_group,
        guide_depth,
        is_subagent,
    } = &row.kind
    else {
        return;
    };
    let Some(entry) = state.agents.get(agent_id) else {
        return;
    };
    let id = ui.scope_id().with(("agent", agent_id));
    let current = state.selected_agent_id.as_deref();
    let can_drag = !cfg!(any(target_os = "ios", target_os = "android"))
        && state.active_view == ActiveView::Conversation
        && current.is_some_and(|id| id != agent_id);
    let sense = if can_drag {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    let resp = ui.interact(slot, id, sense);
    if can_drag && resp.drag_started_by(egui::PointerButton::Primary) {
        resp.dnd_set_drag_payload(DraggedSession(agent_id.clone()));
    }
    crate::render_cache::record_widget(&resp);
    // The row's own buttons cover it while hovered, so test the pointer as well.
    let hovered = resp.hovered() || resp.has_focus() || pointer_in(ui, slot);

    let selected = current.is_some_and(|id| {
        if state.config.sidebar_show_agents {
            id == agent_id
        } else {
            state.listed_agent(id) == agent_id
        }
    }) && state.active_view == ActiveView::Conversation;
    if !selected && ui.rect_contains_pointer(slot) {
        actions.hovered = Some((id, SidebarHoverTarget::Agent(agent_id.clone())));
    }
    let p = &p.in_row(selected);
    let density = state.config.density;
    let compact = density == DensityPreset::Compact;
    let lit = hovered || has_open_menu(ui, &resp);
    let fill_slot = beside_tree(slot, *guide_depth, p);
    paint_row_fill(ui, p, pill, id, fill_slot, selected, lit, compact);
    paint_row_focus(ui, p, fill_slot, resp.has_focus(), compact);

    let status = state.agent_status(agent_id);
    let waiting_for_quota = status == AgentStatus::RateLimited;
    let quota = quota_ink(p, selected, lit);
    let two_line = density.is_two_line_sidebar() && (waiting_for_quota || !meta.is_empty());
    let title_y = if two_line {
        slot.center().y - ui_row(8.0)
    } else {
        slot.center().y
    };
    paint_tree_guides(ui, slot, title_y, *guide_depth, density.sidebar_row_spacing(), lines, p);
    let indent = f32::from(*guide_depth) * INDENT_STEP;
    let icon_center = Pos2::new(slot.left() + ICON_COLUMN_X + indent, title_y);
    let anim_time = state.anim_time();
    if *inside_project_group {
        let shake = motion::paint_moment(ui.painter(), p, icon_center, agent_id);
        paint_status_indicator(ui.painter(), icon_center + shake, status, p, anim_time);
    } else {
        let image = state.project_icon_for_cwd(&entry.snapshot.cwd);
        let fallback = (*identity_color, *identity_initial);
        let icon_size = if compact { 14.0 } else { 16.0 };
        paint_project_icon(ui, icon_center, icon_size, image, fallback);
        let dot = icon_center + Vec2::splat(if compact { 5.0 } else { 7.0 });
        let behind = if selected {
            p.surface_sidebar_selected
        } else if lit {
            p.surface_sidebar.blend(hover_fill(p))
        } else {
            p.surface_sidebar
        };
        let shake = motion::paint_moment(ui.painter(), p, dot, agent_id);
        paint_status_badge(ui.painter(), dot + shake, status, p, behind, anim_time);
    }

    let fallback_mode = state.workspaces.is_empty();
    super::ping::mark_viewport(
        ui,
        &format!("agent.{agent_id}"),
        slot.shrink2(Vec2::new(ROW_INSET_X, 0.0)),
    );
    let left = slot.left() + TEXT_COLUMN_X + indent;
    let action_y = if two_line { slot.center().y } else { title_y };
    let mut right = slot.right() - TRAILING_X;
    if let Some(number) = jump {
        right -= paint_jump_number(ui, p, slot, title_y, number) + 8.0;
    } else if hovered {
        let btn_count = if fallback_mode { 2.0 } else { 1.0 };
        let step = if compact { 20.0 } else { 24.0 };
        let edge = if compact { 11.0 } else { 14.0 };
        right = slot.right() - ROW_INSET_X - if compact { 4.0 } else { 6.0 } - btn_count * step;
        let archive_tip = if *is_subagent {
            "Archive subagent"
        } else {
            "Archive agent"
        };
        let archive = row_action_button(Icon::Archive, archive_tip, compact).danger();
        let archive_at = Pos2::new(slot.right() - ROW_INSET_X - edge, action_y);
        if fallback_mode {
            let pin = if *pinned {
                row_action_button(Icon::PinOff, "Unpin agent", compact)
            } else {
                row_action_button(Icon::Pin, "Pin agent", compact)
            };
            let pin_at = archive_at - Vec2::new(step, 0.0);
            if pin.show_at(ui, p, pin_at, id.with("pin")).clicked() {
                actions.toggle_pin_agent = Some(agent_id.clone());
            } else if archive
                .show_at(ui, p, archive_at, id.with("archive"))
                .clicked()
            {
                actions.archive_agent = Some(agent_id.clone());
            }
        } else if archive
            .show_at(ui, p, archive_at, id.with("archive"))
            .clicked()
        {
            actions.archive_agent = Some(agent_id.clone());
        }
    } else if let Some(cpu) = state.busy_agents.get(agent_id) {
        let cores = state.processes.snapshot.cores;
        right -= paint_cpu_use(ui, p, right, title_y, *cpu, cores) + 8.0;
    } else {
        let trailing_w = match state.config.sidebar_trailing {
            SidebarTrailing::Timestamp => {
                if let Some(secs) = entry.updated_secs {
                    let text = relative_time(secs, state.frame_now_secs);
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_secs(30));
                    paint_trailing_text(ui, p, slot, title_y, &text)
                } else {
                    0.0
                }
            }
            SidebarTrailing::Provider => {
                let icon = Icon::for_provider(&entry.snapshot.provider);
                let center = Pos2::new(right - 7.0, title_y);
                paint_icon(ui, icon, center, 14.0, p.foreground_extra_muted);
                14.0
            }
            _ => 0.0,
        };
        if trailing_w > 0.0 {
            right -= trailing_w + 8.0;
        }
        if *pinned && state.sidebar_grouping != SidebarGrouping::ByProject && right - left >= 48.0 {
            let center = Pos2::new(right - 6.0, title_y);
            paint_icon(ui, Icon::Pin, center, 12.0, p.foreground_extra_muted);
            right -= 18.0;
        }
    }

    if waiting_for_quota && !two_line {
        let text = cached_no_wrap_galley(
            ui.painter(),
            "Quota limit",
            ui_font(Weight::Medium, 10.0),
            quota,
        );
        let size = text.size() + Vec2::new(12.0, 4.0);
        if right - left >= size.x + 76.0 {
            let rect = Rect::from_center_size(Pos2::new(right - size.x * 0.5, title_y), size);
            ui.painter().rect_filled(rect, row_radius(p, compact), p.dot_rate_limit.gamma_multiply(0.14));
            let top = row_galley_top(ui.painter(), rect.center().y, &text);
            ui.painter().galley(Pos2::new(rect.left() + 6.0, top), text, quota);
            right = rect.left() - 8.0;
        }
    }
    let unread =
        entry.snapshot.requires_attention.unwrap_or(false) || status == AgentStatus::NeedsInput;
    let weight = if unread {
        Weight::Medium
    } else {
        Weight::Regular
    };
    let title_color = if selected || hovered || unread {
        p.foreground
    } else if *is_subagent {
        p.foreground_muted
    } else {
        p.foreground.lerp_to_gamma(p.foreground_muted, 0.4)
    };
    fit::paint_text(
        ui.painter(),
        left,
        title_y,
        (right - left).max(0.0),
        title,
        ui_font(weight, if *is_subagent { 12.0 } else { 13.0 }),
        title_color,
    );
    if two_line {
        let meta_right = if hovered && jump.is_none() {
            right
        } else {
            slot.right() - TRAILING_X
        };
        fit::paint_text(
            ui.painter(),
            left,
            slot.center().y + ui_row(9.0),
            (meta_right - left).max(0.0),
            if waiting_for_quota { "Waiting for quota" } else { meta },
            ui_font(Weight::Regular, 11.0),
            if waiting_for_quota { quota } else { p.foreground_extra_muted },
        );
    }
    resp.widget_info(|| {
        let label = if waiting_for_quota {
            std::borrow::Cow::Owned(format!("{title}, waiting for quota"))
        } else {
            std::borrow::Cow::Borrowed(title.as_str())
        };
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label.as_ref())
    });
    let cwd = entry.snapshot.cwd.as_str();
    context_menu(&resp, |ui| {
        let target = RenameTarget::Agent(agent_id.clone());
        actions.rename = super::workspace_tab::rename_menu(ui, state, &resp, target, entry.snapshot.display_title());
        let open_row = MenuRow {
            icon: Some(Icon::MessageSquare),
            label: "Open in tab",
            ..Default::default()
        };
        if !selected && menu_row(ui, p, open_row).clicked() {
            actions.open_agent = Some(agent_id.clone());
        }
        if !selected && state.selected_agent_id.is_some()
            && !state.split_visible_agents().contains(agent_id)
            && menu_row(ui, p, MenuRow {
                icon: Some(Icon::Columns2),
                label: "Open beside conversation",
                ..Default::default()
            }).clicked()
        {
            actions.beside = Some(agent_id.clone());
        }
        if state.workspace_tabs().contains(agent_id) {
            let close_row = MenuRow {
                icon: Some(Icon::X),
                label: "Close tab",
                ..Default::default()
            };
            if menu_row(ui, p, close_row).clicked() {
                actions.close_tab = Some(agent_id.clone());
            }
        }
        if fallback_mode {
            let pin_row = MenuRow {
                icon: Some(if *pinned { Icon::PinOff } else { Icon::Pin }),
                label: if *pinned { "Unpin agent" } else { "Pin agent" },
                ..Default::default()
            };
            if menu_row(ui, p, pin_row).clicked() {
                actions.toggle_pin_agent = Some(agent_id.clone());
            }
        }
        if !cwd.is_empty() {
            let copy_row = MenuRow {
                icon: Some(Icon::Copy),
                label: "Copy path",
                ..Default::default()
            };
            if menu_row(ui, p, copy_row).clicked() {
                actions.copy_dir = Some(cwd.to_owned());
            }
            open_folder_row(ui, state, p, cwd, actions);
        }
        let copy_id_row = MenuRow {
            icon: Some(Icon::Copy),
            label: "Copy ID",
            ..Default::default()
        };
        if menu_row(ui, p, copy_id_row).clicked() {
            actions.copy_id = Some(agent_id.clone());
        }
        menu_separator(ui, p);
        let archive_row = MenuRow {
            icon: Some(Icon::Archive),
            label: if *is_subagent {
                "Archive subagent"
            } else {
                "Archive agent"
            },
            danger: true,
            ..Default::default()
        };
        if menu_row(ui, p, archive_row).clicked() {
            actions.archive_agent = Some(agent_id.clone());
        }
    });
    if resp.clicked() && actions.toggle_pin_agent.is_none() && actions.archive_agent.is_none() {
        actions.open_agent = Some(agent_id.clone());
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_provider_subagent_row(
    ui: &Ui,
    state: &AppState,
    row: &SidebarRow,
    slot: Rect,
    p: &Palette,
    pill: &Pill,
    lines: u32,
    actions: &mut ListActions,
) {
    let SidebarRowKind::ProviderSubagent {
        parent_agent_id,
        subagent_id,
        title,
        meta,
        guide_depth,
        is_swarm,
    } = &row.kind
    else {
        return;
    };
    let Some(desc) = state
        .provider_subagents_of(parent_agent_id)
        .iter()
        .find(|d| d.id == *subagent_id)
    else {
        return;
    };
    let id = ui.scope_id().with(("provider_subagent", parent_agent_id, subagent_id));
    let resp = ui.interact(slot, id, Sense::click());
    crate::render_cache::record_widget(&resp);
    let hovered = resp.hovered() || resp.has_focus() || pointer_in(ui, slot);
    let selected = state.active_view == ActiveView::Conversation
        && state.viewing_provider_subagent.as_ref().is_some_and(|(parent, sub)| {
            parent == parent_agent_id && sub == subagent_id
        });
    let lit = hovered || has_open_menu(ui, &resp);
    let under = if selected {
        p.surface_sidebar_selected
    } else if lit {
        p.surface_sidebar.blend(hover_fill(p))
    } else {
        p.surface_sidebar
    };
    let p = &p.in_row(selected);
    let density = state.config.density;
    let compact = density == DensityPreset::Compact;
    let fill_slot = beside_tree(slot, *guide_depth, p);
    paint_row_fill(ui, p, pill, id, fill_slot, selected, lit, compact);
    paint_row_focus(ui, p, fill_slot, resp.has_focus(), compact);

    let status = desc.agent_status();
    let state_label = desc.state_label();
    let two_line = density.is_two_line_sidebar() && !meta.is_empty();
    let title_y = if two_line {
        slot.center().y - ui_row(8.0)
    } else {
        slot.center().y
    };
    paint_tree_guides(ui, slot, title_y, *guide_depth, density.sidebar_row_spacing(), lines, p);
    let indent = f32::from(*guide_depth) * INDENT_STEP;
    let icon_center = Pos2::new(slot.left() + ICON_COLUMN_X + indent, title_y);
    paint_status_indicator(ui.painter(), icon_center, status, p, state.anim_time());

    let can_archive = status != AgentStatus::Running;
    let action_y = if two_line { slot.center().y } else { title_y };
    let mut right = slot.right() - TRAILING_X;
    let mut archived = false;
    if hovered && can_archive {
        let step = if compact { 20.0 } else { 24.0 };
        let edge = if compact { 11.0 } else { 14.0 };
        right = slot.right() - ROW_INSET_X - if compact { 4.0 } else { 6.0 } - step;
        let archive = row_action_button(Icon::Archive, "Archive subagent", compact).danger();
        let archive_at = Pos2::new(slot.right() - ROW_INSET_X - edge, action_y);
        if archive.show_at(ui, p, archive_at, id.with("archive")).clicked() {
            actions.archive_provider_subagent = Some((parent_agent_id.clone(), subagent_id.clone()));
            archived = true;
        }
    } else if !two_line {
        let painted = paint_cached_text(
            ui.painter(),
            Pos2::new(right, title_y),
            Align2::RIGHT_CENTER,
            state_label,
            ui_font(Weight::Regular, 11.0),
            state_color(p, status, under),
        );
        right -= painted.width() + 8.0;
    }

    let left = slot.left() + TEXT_COLUMN_X + indent;
    let title_color = if selected || hovered {
        p.foreground
    } else {
        p.foreground_muted
    };
    fit::paint_text(
        ui.painter(),
        left,
        title_y,
        (right - left).max(0.0),
        title,
        ui_font(if selected { Weight::Medium } else { Weight::Regular }, 12.0),
        title_color,
    );
    if two_line {
        let meta_right = if hovered && can_archive {
            right
        } else {
            slot.right() - TRAILING_X
        };
        fit::paint_text(
            ui.painter(),
            left,
            slot.center().y + ui_row(9.0),
            (meta_right - left).max(0.0),
            meta,
            ui_font(Weight::Regular, 11.0),
            state_color(p, status, under),
        );
    }
    resp.widget_info(|| {
        let kind = if *is_swarm { "swarm worker" } else { "subagent" };
        let spoken = match desc.swarm_model() {
            Some(model) => format!("{title} ({kind}, {state_label}, {model})"),
            None => format!("{title} ({kind}, {state_label})"),
        };
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, &spoken)
    });
    context_menu(&resp, |ui| {
        if menu_row(
            ui,
            p,
            MenuRow {
                icon: Some(Icon::MessageSquare),
                label: "Open transcript",
                ..Default::default()
            },
        )
        .clicked()
        {
            actions.open_provider_subagent = Some((parent_agent_id.clone(), subagent_id.clone()));
        }
        if menu_row(
            ui,
            p,
            MenuRow {
                icon: Some(Icon::Copy),
                label: "Copy ID",
                ..Default::default()
            },
        )
        .clicked()
        {
            actions.copy_id = Some(subagent_id.clone());
        }
        if can_archive {
            menu_separator(ui, p);
            if menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(Icon::Archive),
                    label: "Archive subagent",
                    danger: true,
                    ..Default::default()
                },
            )
            .clicked()
            {
                actions.archive_provider_subagent = Some((parent_agent_id.clone(), subagent_id.clone()));
            }
        }
    });
    if resp.clicked() && !archived {
        actions.open_provider_subagent = Some((parent_agent_id.clone(), subagent_id.clone()));
    }
}

fn footer_part_key(state: &AppState, separate_status: bool, controls: bool, has_graph: bool) -> u64 {
    let mut h = FxHasher::default();
    separate_status.hash(&mut h);
    controls.hash(&mut h);
    has_graph.hash(&mut h);
    (state.active_view == ActiveView::Settings).hash(&mut h);
    state.update_ready.hash(&mut h);
    state.yolo_mode.hash(&mut h);
    state.yolo_until.hash(&mut h);
    state.yolo_total_approved.hash(&mut h);
    state.config.builtin_plugin_uis.use_yolo().hash(&mut h);
    state.config.zen_mode.hash(&mut h);
    state.vibe.active.hash(&mut h);
    state.vibe.is_running().hash(&mut h);
    state.vibe.shows_dock_orb().hash(&mut h);
    super::vibe::orb_listening(state).hash(&mut h);
    (state.config.alert_mode() as u8).hash(&mut h);
    state.config.clipboard_sync.enabled.hash(&mut h);
    state.features().clipboard_sync.hash(&mut h);
    state.clipboard_sync.paused.hash(&mut h);
    state.config.experimental_aot_plugins.hash(&mut h);
    if state.config.experimental_aot_plugins {
        for (plugin_id, item) in footer_icons(state) {
            plugin_id.hash(&mut h);
            item.id.hash(&mut h);
        }
    }
    state.daemon_url.hash(&mut h);
    footer::host_name(state).hash(&mut h);
    connection_status(state).hash(&mut h);
    state.reconnecting.hash(&mut h);
    state.rtt.map(|d| d.as_millis()).hash(&mut h);
    state.config.ui_font_size.to_bits().hash(&mut h);
    h.finish()
}

fn footer_icons(state: &AppState) -> impl Iterator<Item = (&str, &plugin_aot::AotPluginScreen)> {
    state.aot_plugins.loaded_outputs()
        .filter(|(id, _)| state.lists_compiled(id))
        .flat_map(|(id, out)| out.footer_icons.iter().map(move |item| (id, item)))
}

fn show_footer(ui: &mut Ui, state: &mut AppState, p: &Palette, separate_status: bool, home_dx: f32, controls: bool) {
    let bar = ui.max_rect().shrink2(Vec2::new(ROW_INSET_X, 0.0));
    paint_hairline(ui, p, bar);
    // The buttons end level with the page card.
    let cy = bar.bottom() - 22.0;
    let host_y = if separate_status { bar.top() + 6.0 + ui_row(FOOTER_STATUS_HEIGHT) * 0.5 } else { cy };
    let id = ui.scope_id();
    let has_yolo = state.config.builtin_plugin_uis.use_yolo();
    let host_x = bar.left() + 14.0;
    let end = bar.right() - 14.0;
    // On a dedicated row, anchor modes to the left and utilities to the right.
    // Keep a full 24 pt target for each additional plugin before spreading out.
    let (button_step, group_gap) = if separate_status {
        let span = (end - host_x).max(0.0);
        let built_in_steps = if has_yolo { 7 } else { 6 };
        let capacity = ((span - 6.0).max(0.0) / 24.0).floor() as usize;
        let plugins = if state.config.experimental_aot_plugins {
            footer_icons(state).take(capacity.saturating_sub(built_in_steps)).count()
        } else {
            0
        };
        let steps = (built_in_steps + plugins) as f32;
        let min_step = 24.0_f32.min(span / steps);
        let step = ((span - 8.0) / steps).clamp(min_step, 32.0);
        (step, (span - step * steps).max(0.0))
    } else {
        (26.0, 8.0)
    };
    let mut x = end;
    // A short rule separates the groups when spacing alone can't.
    if group_gap < 24.0 {
        let divider = end - 4.5 * button_step - group_gap * 0.5;
        paint_vertical_rule(ui, divider, Rangef::new(cy - 8.0, cy + 8.0), p.border);
    }

    let help = help::show_button(ui, state, p, Pos2::new(x, cy));
    footer::help_menu(&help, state, p);
    x -= button_step;

    let settings_key = state.config.keybindings.display_for(ShortcutAction::OpenSettings);
    let gear = IconButton::new(Icon::Settings, "Settings")
        .small()
        .shortcut(&settings_key)
        .active(state.active_view == ActiveView::Settings);
    let gear = gear.show_at(ui, p, Pos2::new(x, cy), id.with("settings"));
    footer::settings_menu(&gear, state, p);
    if gear.clicked() {
        state.active_view = if state.active_view == ActiveView::Settings {
            ActiveView::Conversation
        } else {
            ActiveView::Settings
        };
    }
    x -= button_step;
    let theme_id = id.with("theme");
    let theme_key = state.config.keybindings.display_for(ShortcutAction::CycleTheme);
    let palette = IconButton::new(Icon::Palette, "Theme")
        .small()
        .shortcut(&theme_key)
        .active(egui::Popup::is_id_open(ui.ctx(), themes::popup_id_for(theme_id)))
        .show_at(ui, p, Pos2::new(x, cy), theme_id);
    themes::show(&palette, bar.right(), state, p);
    footer::theme_menu(&palette, state, p);
    x -= button_step;
    let refresh = IconButton::new(Icon::RefreshCw, "Refresh")
        .small()
        .show_at(ui, p, Pos2::new(x, cy), id.with("refresh"));
    footer::refresh_menu(&refresh, state, p);
    if refresh.clicked() {
        state.refresh();
    }
    x -= button_step;
    let tip = if state.update_ready {
        "A new build is installed. Restart into it."
    } else {
        "Restart. No newer build is installed."
    };
    let restart = IconButton::new(Icon::CircleArrowUp, tip)
        .small()
        .accent(state.update_ready)
        .show_at(ui, p, Pos2::new(x, cy), id.with("restart"));
    footer::restart_menu(&restart, state, p);
    state.restart_requested |= restart.clicked();
    x -= group_gap;
    if has_yolo {
        x -= button_step;
        let left = state.yolo_until.map(|until| ((until - state.frame_now_secs).max(1) + 59) / 60);
        let yolo_tip = if let Some(minutes) = left.filter(|_| state.yolo_mode) {
            format!("YOLO mode is on for {minutes} more min. Click to turn off.")
        } else if state.yolo_mode {
            if state.yolo_total_approved > 0 {
                format!(
                    "YOLO mode is on ({} auto-approved). Click to turn off.",
                    state.yolo_total_approved
                )
            } else {
                "YOLO mode is on. Auto-approves agent approval requests. Click to turn off."
                    .to_owned()
            }
        } else {
            "YOLO mode. Auto-approve agent approval requests.".to_owned()
        };
        let yolo = IconButton::new(Icon::Zap, &yolo_tip)
            .small()
            .warning(state.yolo_mode)
            .pulse(state.yolo_mode)
            .show_at(ui, p, Pos2::new(x, cy), id.with("yolo"));
        footer::yolo_menu(&yolo, state, p);
        if yolo.clicked() {
            state.request_toggle_yolo_mode();
        }
    }
    x -= button_step;
    state.zen_panels.record_home(ZenControl::Vibe, Pos2::new(x + home_dx, cy));
    if controls && state.vibe.shows_dock_orb() {
        super::vibe::show_dock_orb(ui, state, p, Pos2::new(x, cy), id.with("vibe"));
    } else if controls {
        let vibe_key = state.config.keybindings.display_for(ShortcutAction::VibeMode);
        let vibe_tip = if state.vibe.is_running() {
            "Vibe Mode is on. Click to stop."
        } else {
            "Vibe Mode. Play music."
        };
        let vibe_resp = IconButton::new(Icon::Disc3, vibe_tip)
            .small()
            .shortcut(&vibe_key)
            .active(state.vibe.is_running())
            .show_at(ui, p, Pos2::new(x, cy), id.with("vibe"));
        state.vibe.set_dock_rect(vibe_resp.rect);
        super::vibe::icon_menu(&vibe_resp, state);
        if vibe_resp.clicked() {
            let ctx = ui.ctx().clone();
            state.toggle_vibe_mode(&ctx);
        }
    }
    x -= button_step;
    let zen = if state.config.zen_mode {
        IconButton::new(Icon::Leaf, "Leave Zen Mode").small().active(true)
    } else {
        IconButton::new(Icon::Leaf, "Zen Mode. Ink on paper and gentle transitions.").small()
    };
    let zen_key = state.config.keybindings.display_for(ShortcutAction::ZenMode);
    state.zen_panels.record_home(ZenControl::Zen, Pos2::new(x + home_dx, cy));
    if controls {
        let zen = zen.shortcut(&zen_key).show_at(ui, p, Pos2::new(x, cy), id.with("zen"));
        footer::zen_menu(&zen, state, p);
        if zen.clicked() {
            let ctx = ui.ctx().clone();
            state.toggle_zen_mode(&ctx);
        }
    }
    // The center of the leftmost button in the row of the bell.
    let mut side_x = if separate_status { end + button_step } else { x };
    if crate::alerts::SUPPORTED {
        side_x -= button_step;
        let mode = state.config.alert_mode();
        let icon = match mode {
            AlertMode::Standard => Icon::Bell,
            AlertMode::NeedsInput => Icon::BellDot,
            AlertMode::Quiet => Icon::BellOff,
        };
        let next = mode.next();
        let tooltip = format!("Notifications · {}. Click for {}.", mode.label(), next.label());
        let bell = IconButton::new(icon, &tooltip)
            .small()
            .accent(mode == AlertMode::NeedsInput)
            .active(mode == AlertMode::Quiet)
            .show_at(ui, p, Pos2::new(side_x, host_y), id.with("notifications"));
        footer::alerts_menu(&bell, state, p);
        if bell.clicked() {
            footer::set_alert_mode(state, next);
        }
    }
    if state.config.clipboard_sync.enabled && state.features().clipboard_sync {
        side_x -= button_step;
        let paused = state.clipboard_sync.paused;
        let summary = state
            .clipboard_sync
            .summary_text(&state.config.clipboard_sync, Some(true));
        let summary = summary.trim().trim_end_matches('.');
        let (is_paused, hint) = if paused { (" is paused", "Click to resume.") } else { ("", "Click to pause.") };
        let tooltip = if summary.is_empty() {
            format!("Clipboard sync{is_paused}. {hint}")
        } else {
            format!("Clipboard sync{is_paused}. {summary}. {hint}")
        };
        let clip = IconButton::new(Icon::ClipboardPaste, &tooltip)
            .small()
            .accent(!paused)
            .active(paused)
            .show_at(ui, p, Pos2::new(side_x, host_y), id.with("clipboard_sync"));
        footer::clipboard_menu(&clip, state, p);
        if clip.clicked() {
            state.toggle_clipboard_sync_paused();
        }
    }
    if !separate_status {
        x = side_x;
    }
    footer::show_host_button(ui, state, p, Pos2::new(host_x, host_y), id.with("host"));
    let status_left = host_x + 15.0;

    // Allow for fractional steps without losing the last plugin to rounding.
    let first_icon = if separate_status { host_x - 0.5 } else { host_x + 130.0 };
    let mut plugin_event = None;
    if state.config.experimental_aot_plugins {
        for (plugin_id, item) in footer_icons(state) {
            let next = x - button_step;
            if next < first_icon {
                break;
            }
            x = next;
            let id = id.with((plugin_id, &item.id));
            if let Some(event) = plugin_aot::show_footer_icon(ui, p, item, Pos2::new(x, cy), id) {
                plugin_event = Some((plugin_id.to_owned(), event));
            }
        }
    }
    if let Some((plugin_id, event)) = plugin_event {
        state.dispatch_aot_event(&plugin_id, &event, ui.ctx());
    }

    let status_right = (if separate_status { side_x } else { x } - 16.0)
        .min(bar.right())
        .max(status_left);
    let status = Rect::from_min_max(
        Pos2::new(status_left, host_y - 12.0),
        Pos2::new(status_right, host_y + 12.0),
    );
    show_footer_status(ui, state, p, status);
}

fn show_footer_status(ui: &Ui, state: &AppState, p: &Palette, rect: Rect) {
    if rect.width() <= 0.0 {
        return;
    }
    // The host button already carries the connection dot.
    let cy = rect.center().y;
    let label_width = paint_truncated_text(
        ui.painter(), rect.left(), cy, rect.width(), connection_status(state),
        ui_font(Weight::SemiBold, 12.0), p.foreground,
    );
    if !matches!(state.connection, ConnectionState::Connected(_)) {
        return;
    }

    let mut x = rect.left() + label_width + 6.0;
    let font = ui_font(Weight::Regular, 12.0);
    if let Some(rtt) = state.rtt {
        let latency = crate::display::format_latency(rtt);
        let galley = cached_no_wrap_galley(ui.painter(), &latency, font.clone(), p.foreground_muted);
        if x + galley.size().x > rect.right() {
            return;
        }
        let top = row_galley_top(ui.painter(), cy, &galley);
        let width = galley.size().x;
        ui.painter().galley(Pos2::new(x, top), galley, p.foreground_muted);
        x += width + 8.0;
    }
    const MIN_GRAPH: f32 = 24.0;
    if rect.right() - x < MIN_GRAPH {
        return;
    }

    pane::changes_every_second();
    let wire = crate::turbopaseo::wire_telemetry_snapshot();
    let counts = [(Icon::ArrowDown, wire.rx_frames), (Icon::ArrowUp, wire.tx_frames)].map(|(icon, n)| {
        let text = cached_no_wrap_galley(ui.painter(), &format_compact_count(n), font.clone(), p.foreground_muted);
        (icon, text)
    });
    // Show both directions together. In tight spaces the graph still has the full tooltip.
    let arrow = crate::theme::icon_px(12.0);
    let gap = 4.0;
    let pair_width = counts[0].1.size().x + counts[1].1.size().x + 2.0 * arrow + gap;
    let show_counts = pair_width <= rect.right() - x;
    let graph_left = if show_counts { x + pair_width + 6.0 } else { x };
    let graph_width = (rect.right() - graph_left).min(112.0);
    let left = x;
    if show_counts {
        for (icon, text) in counts {
            paint_icon(ui, icon, Pos2::new(x + arrow * 0.5, cy), 12.0, p.foreground_muted);
            let top = row_galley_top(ui.painter(), cy, &text);
            let width = text.size().x;
            ui.painter().galley(Pos2::new(x + arrow, top), text, p.foreground_muted);
            x += arrow + width + gap;
        }
    }
    let right = if graph_width >= MIN_GRAPH && (!motion::is_calm() || state.zen_panels.flying()) {
        let graph = Rect::from_min_size(Pos2::new(graph_left, cy - 7.0), Vec2::new(graph_width, 14.0));
        paint_traffic_preview(ui, p, graph, &state.frame_stats);
        graph.right()
    } else if show_counts {
        left + pair_width
    } else {
        return;
    };
    let traffic_rect = Rect::from_x_y_ranges(left..=right, rect.y_range());
    crate::render_cache::record_tooltip_rect(traffic_rect);
    let response = ui.interact(traffic_rect, ui.scope_id().with("wire_traffic"), Sense::hover());
    if response.contains_pointer() {
        response.on_hover_ui(|ui| {
            let p = &p.on_own_surface();
            egui::Frame::new().inner_margin(8).show(ui, |ui| {
                ui.label(
                    RichText::new("Daemon traffic")
                        .font(ui_font(Weight::SemiBold, 13.0))
                        .color(p.foreground),
                );
                ui.add_space(6.0);
                let (plot, _) = ui.allocate_exact_size(Vec2::new(200.0, 30.0), Sense::hover());
                paint_traffic_preview(ui, p, plot, &state.frame_stats);
                ui.add_space(4.0);
                ui.label(muted(p, format!("Last {TRAFFIC_PREVIEW_SECONDS} seconds")));
                if let Some(sample) = state.frame_stats.seconds.back() {
                    ui.label(muted(p, format!(
                        "Latest · {}/s",
                        format_file_size(sample.wire_bytes.round() as u64),
                    )));
                }
                ui.add_space(4.0);
                ui.label(muted(p, format!(
                    "Received {} frames · {}",
                    wire.rx_frames,
                    format_file_size(wire.rx_wire_bytes),
                )));
                ui.label(muted(p, format!(
                    "Sent {} frames · {}",
                    wire.tx_frames,
                    format_file_size(wire.tx_wire_bytes),
                )));
            });
        });
    }
}

fn paint_traffic_preview(ui: &Ui, p: &Palette, rect: Rect, stats: &FrameStats) {
    if rect.width() < 2.0 || rect.height() <= 0.0 {
        return;
    }
    // Leave at least one point each for the bar and its gap. The tooltip always fits all samples.
    let columns = (rect.width() as usize / 2).clamp(1, TRAFFIC_PREVIEW_SECONDS);
    let samples = || stats.seconds.iter().rev().take(columns);
    let peak = samples().map(|sample| sample.wire_bytes).fold(1.0, f32::max);
    let step = rect.width() / columns as f32;
    let painter = ui.painter();
    painter.hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, p.border));
    for (index, sample) in samples().enumerate() {
        if sample.wire_bytes > 0.0 {
            let height = (rect.height() * sample.wire_bytes / peak).max(1.0);
            let right = rect.right() - index as f32 * step;
            let bar = Rect::from_min_max(
                Pos2::new(right - step + 1.0, rect.bottom() - height),
                Pos2::new(right, rect.bottom()),
            );
            painter.rect_filled(bar, CornerRadius::same(1), p.meter());
        }
    }
}

/// The state of the connection to the current host in a word.
fn connection_status(state: &AppState) -> &'static str {
    match &state.connection {
        ConnectionState::Connected(_) => "Online",
        ConnectionState::Connecting(_) => "Connecting",
        ConnectionState::Disconnected(_) if state.reconnecting => "Reconnecting",
        ConnectionState::Disconnected(_) => "Offline",
    }
}

fn connection_color(state: &AppState, p: &Palette) -> egui::Color32 {
    match &state.connection {
        ConnectionState::Connected(_) => p.dot_success,
        ConnectionState::Connecting(_) => p.dot_warning,
        ConnectionState::Disconnected(_) if state.reconnecting => p.dot_warning,
        ConnectionState::Disconnected(_) => p.dot_danger,
    }
}

pub(crate) fn saved_host_status(state: &AppState, host: &SavedHost) -> (bool, &'static str) {
    let at_relay = host.relay_url.as_deref() == Some(state.daemon_url.as_str());
    let current = host.is_at(&state.daemon_url) || at_relay;
    let status = if current {
        connection_status(state)
    } else {
        match state.host_presence.get(host.server_id.as_deref().unwrap_or(&host.id)) {
            Some(HostStatus::Online) => "Online",
            Some(HostStatus::Offline) => "Offline",
            Some(HostStatus::Connecting) => "Connecting",
            Some(HostStatus::Unknown) | None => "Unknown",
        }
    };
    (current, status)
}

/// Whether the window is at the host, with its status color and display text.
fn host_status(state: &AppState, p: &Palette, host: &SavedHost) -> (bool, egui::Color32, String) {
    let at_relay = host.relay_url.as_deref() == Some(state.daemon_url.as_str());
    let (current, status) = saved_host_status(state, host);
    if settings::connect::needs_pairing_link(host) {
        return (current, p.status_warning, "Needs pairing link".to_owned());
    }
    let dot = match status {
        "Online" => p.status_success,
        "Connecting" | "Reconnecting" => p.status_warning,
        "Offline" => p.status_danger,
        _ => p.dot_idle,
    };
    let detail = if host.is_relay || at_relay {
        format!("relay · {status}")
    } else if current
        && let ConnectionState::Connected(info) = &state.connection
        && !info.hostname.is_empty()
        && info.hostname != host.label
    {
        format!("{status} · {}", info.hostname)
    } else {
        status.to_owned()
    };
    (current, dot, detail)
}

fn show_host_row(ui: &mut Ui, state: &AppState, p: &Palette, host: &SavedHost) -> bool {
    let (current, dot, detail) = host_status(state, p, host);
    menu_row(ui, p, MenuRow {
        dot: Some(dot),
        label: &host.label,
        detail: &detail,
        announce_detail: true,
        selected: current,
        ..Default::default()
    }).clicked() && (!current || settings::connect::needs_pairing_link(host))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct SplitFrame {
        handle: Pos2,
        upper: f32,
        list: Rect,
        cursor: egui::CursorIcon,
    }

    fn split_frame(
        ctx: &egui::Context,
        state: &mut AppState,
        time: &mut f64,
        window_height: f32,
        events: Vec<egui::Event>,
    ) -> SplitFrame {
        *time += 1.0 / 60.0;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, window_height))),
            time: Some(*time),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| crate::ui::render_app(ui, state));
        out.textures_delta.clear();
        let update = out.platform_output.accesskit_update.expect("accessible sidebar");
        let node = update
            .nodes
            .iter()
            .find_map(|(_, node)| (node.label() == Some("Resize sidebar sections")).then_some(node))
            .expect("accessible splitter");
        assert_eq!(node.role(), egui::accesskit::Role::Slider);
        assert!(node.supports_action(egui::accesskit::Action::Focus));
        let bounds = node.bounds().expect("splitter bounds");
        assert_eq!(bounds.y1 - bounds.y0, 9.0);
        SplitFrame {
            handle: Pos2::new(
                ((bounds.x0 + bounds.x1) / 2.0) as f32,
                ((bounds.y0 + bounds.y1) / 2.0) as f32,
            ),
            upper: node.numeric_value().expect("upper section height") as f32,
            list: state.update_toast.sidebar.expect("workspace list"),
            cursor: out.platform_output.cursor_icon,
        }
    }

    fn split_button(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() }
    }

    #[test]
    fn sidebar_split_drag_keyboard_and_double_click() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.working_open = true;
        for i in 1..32 {
            let mut agent = state.agents["agent-0"].snapshot.clone();
            agent.id = format!("agent-{i}");
            state.agents.insert(agent.id.clone(), crate::state::AgentEntry::from_snapshot(agent, None));
        }
        state.rebuild_sorted_agents();
        state.config.animate_interface = false;
        let mut time = 0.0;
        let mut frame = |state: &mut AppState, height, events| split_frame(&ctx, state, &mut time, height, events);
        let default = frame(&mut state, 1000.0, vec![]);
        assert_eq!(state.sidebar_navigation_height, None);

        let grab = default.handle + Vec2::new(0.0, 3.0);
        let hover = frame(&mut state, 1000.0, vec![egui::Event::PointerMoved(grab)]);
        assert_eq!(hover.cursor, egui::CursorIcon::ResizeVertical);
        frame(&mut state, 1000.0, vec![split_button(grab, true)]);
        let up = grab - Vec2::new(0.0, 120.0);
        frame(&mut state, 1000.0, vec![egui::Event::PointerMoved(up)]);
        let moved_up = frame(&mut state, 1000.0, vec![]);
        assert_eq!(moved_up.upper, default.upper - 120.0);
        assert_eq!(moved_up.list.height(), default.list.height() + 120.0);
        let down = up + Vec2::new(0.0, 64.0);
        frame(&mut state, 1000.0, vec![egui::Event::PointerMoved(down)]);
        frame(&mut state, 1000.0, vec![split_button(down, false)]);
        let moved_down = frame(&mut state, 1000.0, vec![]);
        assert_eq!(moved_down.upper, moved_up.upper + 64.0);
        assert_eq!(moved_down.list.height(), moved_up.list.height() - 64.0);
        assert_eq!(state.sidebar_navigation_height, Some(moved_down.upper));

        frame(&mut state, 1000.0, crate::ui::tests::key_press(egui::Key::ArrowUp));
        assert_eq!(state.sidebar_navigation_height, Some(moved_down.upper - 8.0));
        frame(&mut state, 1000.0, crate::ui::tests::key_press(egui::Key::ArrowDown));
        assert_eq!(state.sidebar_navigation_height, Some(moved_down.upper));
        let at = frame(&mut state, 1000.0, vec![]).handle;
        for _ in 0..2 {
            frame(&mut state, 1000.0, vec![egui::Event::PointerMoved(at), split_button(at, true)]);
            frame(&mut state, 1000.0, vec![split_button(at, false)]);
        }
        assert_eq!(state.sidebar_navigation_height, None);
        let reset = frame(&mut state, 1000.0, vec![]);
        assert_eq!(reset.upper, default.upper);
        assert_eq!(reset.list.height(), default.list.height());

        frame(&mut state, 1000.0, vec![egui::Event::PointerMoved(reset.handle)]);
        frame(&mut state, 1000.0, vec![split_button(reset.handle, true)]);
        let top = reset.handle - Vec2::new(0.0, 1000.0);
        frame(&mut state, 1000.0, vec![egui::Event::PointerMoved(top)]);
        frame(&mut state, 1000.0, vec![split_button(top, false)]);
        let minimum = frame(&mut state, 1000.0, vec![]);
        assert_eq!(minimum.upper, ui_row(state.config.density.sidebar_nav_row_height()));

        frame(&mut state, 1000.0, vec![egui::Event::PointerMoved(minimum.handle)]);
        frame(&mut state, 1000.0, vec![split_button(minimum.handle, true)]);
        let bottom = minimum.handle + Vec2::new(0.0, 1000.0);
        frame(&mut state, 1000.0, vec![egui::Event::PointerMoved(bottom)]);
        frame(&mut state, 1000.0, vec![split_button(bottom, false)]);
        let expanded = frame(&mut state, 1000.0, vec![]);
        assert!(expanded.upper > default.upper);
        let preference = state.sidebar_navigation_height;
        assert_eq!(preference, Some(expanded.upper));
        state.sidebar_filter = "repo".into();
        let short = frame(&mut state, 460.0, vec![]);
        assert!(short.upper < expanded.upper);
        assert!(short.list.height() >= 2.0 * ui_row(state.config.density.sidebar_row_height()));
        assert_eq!(state.sidebar_navigation_height, preference);

        state.working_open = false;
        state.inbox_open = false;
        state.tools_open = false;
        state.changes.pane(Pane::Sidebar);
        let collapsed = frame(&mut state, 1000.0, vec![]);
        assert!(collapsed.upper <= 2.0 * ui_row(state.config.density.sidebar_nav_row_height()));
        assert_eq!(state.sidebar_navigation_height, preference);
    }

    #[test]
    fn sidebar_split_bounds_reserve_both_sections_when_there_is_room() {
        let bounds = navigation_bounds(301.75, 132.0, 28.0, 1.0);
        assert_eq!(bounds.clamp(-100.0), 28.0);
        assert_eq!(bounds.clamp(1000.0), 169.0);
        assert_eq!(navigation_bounds(140.0, 132.0, 28.0, 1.0), Rangef::new(8.0, 8.0));
        assert_eq!(navigation_bounds(100.0, 132.0, 28.0, 1.0), Rangef::new(0.0, 0.0));
        let zoomed = navigation_bounds(150.5, 100.0, 22.0, 1.25);
        assert_eq!(zoomed.min * 1.25, 28.0);
        assert_eq!(zoomed.max * 1.25, 63.0);
    }

    #[test]
    fn a_spent_quota_is_readable_on_every_row_of_every_theme() {
        use crate::theme::ThemeKind;
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            for (selected, lit) in [(false, false), (false, true), (true, false)] {
                let p = p.in_row(selected);
                let fill = if selected { crate::ui::widgets::selected_fill(&p) } else { hover_fill(&p) };
                let row = if selected || lit { p.surface_sidebar.blend(fill) } else { p.surface_sidebar };
                let badge = row.blend(p.dot_rate_limit.gamma_multiply(0.14));
                let ratio = crate::theme::contrast(quota_ink(&p, selected, lit), badge);
                assert!(ratio >= p.least_contrast(), "{kind:?}, selected {selected}, lit {lit}: {ratio}");
            }
        }
    }

    #[test]
    fn classic_selection_is_painted_over_the_list_background() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::Windows2000);
        let slot = Rect::from_min_size(Pos2::new(15.0, 20.0), Vec2::new(150.0, 22.0));
        let id = egui::Id::unique("classic_row");
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let pill = Pill::new(ui, id);
            crate::win2k::paint_bevel(
                ui.painter(),
                slot.expand(3.0),
                crate::win2k::WINDOW,
                crate::win2k::Edge::Sunken,
            );
            paint_row_fill(ui, &p.on_selection(), &pill, id, slot, true, false, false);
            pill.paint_styled(ui, &p, 0, p.surface_sidebar_selected);
        });
        out.textures_delta.clear();
        let row_fill = |shape: &egui::Shape| match shape {
            egui::Shape::Rect(rect) if rect.rect.contains(slot.center()) => Some(rect.fill),
            egui::Shape::Mesh(mesh) => {
                let quad = mesh.vertices.get(..4)?;
                Rect::from_two_pos(quad[0].pos, quad[3].pos)
                    .contains(slot.center())
                    .then_some(quad[0].color)
            }
            _ => None,
        };
        assert_eq!(
            out.shapes.iter().rev().find_map(|shape| row_fill(&shape.shape)),
            Some(p.surface_sidebar_selected),
        );
    }

    #[test]
    fn what_an_inbox_row_asks_for_is_readable_in_every_theme() {
        use crate::theme::{ThemeKind, contrast};
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        for (theme, open) in ThemeKind::ALL.into_iter().flat_map(|theme| [(theme, false), (theme, true)]) {
            let p = Palette::for_theme(theme);
            state.palette = p;
            state.selected_agent_id = open.then(|| "agent-0".to_owned());
            let fill = if open { super::super::widgets::selected_fill(&p) } else { egui::Color32::TRANSPARENT };
            let under = p.surface_sidebar.blend(fill);
            for (status, label) in [
                (AgentStatus::NeedsInput, "Reply"),
                (AgentStatus::Failed, "Failed"),
                (AgentStatus::Unread, "Done"),
                (AgentStatus::Running, "Working"),
            ] {
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                    let pill = Pill::new(ui, egui::Id::unique("inbox"));
                    attention_row(ui, &state, &pill, &mut ListActions::default(), "agent-0", status);
                });
                out.textures_delta.clear();
                let color = out.shapes.iter().find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        let own = text.galley.job.sections[0].format.color;
                        Some(if own == egui::Color32::PLACEHOLDER { text.fallback_color } else { own })
                    }
                    _ => None,
                });
                let color = color.unwrap_or_else(|| panic!("no {label}"));
                assert!(contrast(color, under) >= 4.5, "{label} in {theme:?}, open {open}: {color:?} on {under:?}");
            }
        }
    }

    fn assert_host_row(state: &AppState, host: &SavedHost, detail: &str, dot: egui::Color32) {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(270.0);
            show_host_row(ui, state, &state.palette, host);
        });
        out.textures_delta.clear();
        assert!(out.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == detail)
        }), "missing visible status {detail}");
        assert!(out.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Circle(circle) if circle.fill == dot)
        }), "missing status dot for {detail}");
        let name = format!("{}, {detail}", host.label);
        let update = out.platform_output.accesskit_update.expect("accessible names");
        assert!(update.nodes.iter().any(|(_, node)| node.label() == Some(name.as_str())));
    }

    #[test]
    fn host_row_shows_live_online_status_and_hostname() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        state.connection = ConnectionState::Connected(crate::protocol::ServerInfo {
            hostname: "devbox".into(),
            ..Default::default()
        });
        let host = SavedHost {
            label: "Local daemon".into(),
            ws_url: state.daemon_url.clone(),
            ..Default::default()
        };
        assert_host_row(&state, &host, "Online · devbox", state.palette.status_success);
    }

    #[test]
    fn host_row_shows_offline_connecting_and_reconnecting() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let host = SavedHost {
            label: "Local daemon".into(),
            ws_url: state.daemon_url.clone(),
            ..Default::default()
        };
        state.connection = ConnectionState::Connecting(state.daemon_url.clone());
        assert_host_row(&state, &host, "Connecting", state.palette.status_warning);
        state.connection = ConnectionState::Disconnected("Connection refused".into());
        assert_host_row(&state, &host, "Offline", state.palette.status_danger);
        state.reconnecting = true;
        assert_host_row(&state, &host, "Reconnecting", state.palette.status_warning);
    }

    #[test]
    fn host_row_shows_reported_relay_presence() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let host = SavedHost {
            id: "relay-host".into(),
            server_id: Some("remote".into()),
            label: "Remote".into(),
            is_relay: true,
            ..Default::default()
        };
        assert_host_row(&state, &host, "relay · Unknown", state.palette.dot_idle);
        state.host_presence.insert("remote".into(), HostStatus::Online);
        assert_host_row(&state, &host, "relay · Online", state.palette.status_success);
        state.host_presence.insert("remote".into(), HostStatus::Offline);
        assert_host_row(&state, &host, "relay · Offline", state.palette.status_danger);
    }

    #[test]
    fn sidebar_pinned_workspace_drag_clamps_and_keeps_click_and_keyboard_activation() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.sidebar_grouping = SidebarGrouping::ByProject;
        state.config.sidebar_sort = crate::config::SidebarSort::AlphabeticalAsc;
        state.config.sidebar_show_agents = false;
        for (id, title, pinned) in [
            ("a", "First pin", true),
            ("b", "Second pin", true),
            ("c", "Unpinned workspace", false),
        ] {
            let ws = crate::protocol::WorkspaceDescriptor {
                id: id.into(),
                name: title.into(),
                title: Some(title.into()),
                workspace_directory: Some(format!("/tmp/{id}")),
                pinned_at: pinned.then(|| "2026-12-01T00:00:00Z".into()),
                ..Default::default()
            };
            state.workspaces.insert(id.into(), ws);
        }
        state.rebuild_sorted_workspaces();
        let frame = |state: &mut AppState, events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 900.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| crate::ui::render_app(ui, state));
            out.textures_delta.clear();
            out
        };
        let normal = egui::Modifiers::NONE;
        let before = frame(&mut state, Vec::new());
        let sidebar_width = state.left_sidebar_width;
        let at = |out: &egui::FullOutput, title| {
            out.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == title
                    && text.pos.x < sidebar_width => Some(text.visual_bounding_rect().center()),
                _ => None,
            }).unwrap_or_else(|| panic!("missing row {title}"))
        };
        let first = at(&before, "First pin");
        let below = at(&before, "Unpinned workspace");
        let pointer = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: normal,
        };
        frame(&mut state, vec![egui::Event::PointerMoved(first), pointer(first, true)]);
        let jitter = first + Vec2::new(0.0, 2.0);
        frame(&mut state, vec![egui::Event::PointerMoved(jitter), pointer(jitter, false)]);
        assert_eq!(state.selected_workspace_id.as_deref(), Some("a"));
        assert_eq!(state.sorted_workspace_ids, ["a", "b", "c"]);

        frame(&mut state, vec![egui::Event::PointerMoved(first), pointer(first, true)]);
        frame(&mut state, vec![egui::Event::PointerMoved(below)]);
        assert_eq!(state.sorted_workspace_ids, ["a", "b", "c"]);
        frame(&mut state, vec![pointer(below, false)]);
        assert_eq!(state.sorted_workspace_ids, ["b", "a", "c"]);

        let alt = egui::Modifiers::ALT;
        frame(&mut state, vec![egui::Event::Key {
            key: egui::Key::ArrowUp,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: alt,
        }]);
        assert_eq!(state.sorted_workspace_ids, ["a", "b", "c"]);
    }

    #[test]
    fn a_workspace_row_shows_and_says_how_much_it_waits_for() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        let ws = serde_json::json!({ "id": "ws", "name": "harbour", "workspaceDirectory": "/tmp/repo" });
        state.workspaces.insert("ws".into(), serde_json::from_value(ws).expect("a workspace"));
        state.agents.get_mut("agent-0").expect("the agent").snapshot.workspace_id = Some("ws".into());
        let row = |state: &mut AppState, waiting_on: usize| {
            state.agents.get_mut("agent-0").expect("the agent").snapshot.waiting_on = Some(waiting_on);
            state.rebuild_sorted_agents();
            state.rebuild_sorted_workspaces();
            state.changes.everything();
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| crate::ui::render_app(ui, state));
            let update = out.platform_output.accesskit_update.take().expect("accessible names");
            let blue = state.palette.dot_running;
            let count = out.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "37" => Some(text.visual_bounding_rect()),
                _ => None,
            });
            let dashes = out.shapes.iter().filter(|shape| match (&shape.shape, count) {
                (egui::Shape::Path(path), Some(count)) => {
                    path.stroke.color == egui::epaint::ColorMode::Solid(blue)
                        && path.visual_bounding_rect().right() < count.left()
                        && path.visual_bounding_rect().left() > count.left() - 18.0
                }
                _ => false,
            });
            let dashes = dashes.count();
            out.textures_delta.clear();
            let names = update.nodes.iter().filter_map(|(_, node)| node.label().map(str::to_owned));
            let name = names.into_iter().find(|name| name == "harbour" || name.starts_with("harbour, waiting")).expect("the row");
            (name, count.is_some(), dashes)
        };
        assert_eq!(row(&mut state, 37), ("harbour, waiting for 37".to_owned(), true, 8));
        assert_eq!(row(&mut state, 0), ("harbour".to_owned(), false, 0));
    }

    #[test]
    fn the_row_of_a_page_that_opens_scrolls_into_view() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.tools_open = true;
        let mut time = 0.0;
        // Where the texts of the list are, each with the part of the window that shows it.
        let mut frame = |state: &mut AppState, height: f32, events: Vec<egui::Event>| {
            state.changes.everything();
            time += 1.0 / 60.0;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, height))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| crate::ui::render_app(ui, state));
            out.textures_delta.clear();
            let texts = out.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.pos.x < 200.0 => {
                    Some((text.galley.text().to_owned(), text.visual_bounding_rect(), shape.clip_rect))
                }
                _ => None,
            });
            texts.collect::<Vec<_>>()
        };
        let mut is_shown = |state: &mut AppState, height: f32, name: &str| {
            let texts = (0..60).map(|_| frame(state, height, Vec::new())).last().expect("frames");
            texts.iter().any(|(text, rect, clip)| text == name && clip.contains_rect(*rect))
        };
        for theme in [crate::theme::ThemeKind::Windows2000, crate::theme::ThemeKind::PaseoDark] {
            state.palette = Palette::for_theme(theme);
            ctx.data_mut(|data| data.clear());
            assert!(!is_shown(&mut state, 600.0, "YOLO mode"), "the list is long enough to hide its last row");
            state.open_view(ActiveView::Yolo);
            assert!(is_shown(&mut state, 600.0, "YOLO mode"), "{theme:?}");
            state.open_view(ActiveView::Conversation);
        }

        // A click on a row that the edge of the list cuts.
        let cut = |(text, rect, clip): &(String, Rect, Rect)| {
            let is_page = ["Statistics", "Map", "Sweep", "Resources", "Bug reports"].contains(&text.as_str());
            (is_page && rect.top() + 3.0 < clip.bottom() && clip.bottom() < rect.bottom() - 1.0)
                .then(|| (text.clone(), rect.left_top() + Vec2::new(2.0, 1.0)))
        };
        ctx.data_mut(|data| data.clear());
        let (height, (name, at)) = (560..1100)
            .step_by(4)
            .map(|height| height as f32)
            .find_map(|height| frame(&mut state, height, Vec::new()).iter().find_map(cut).map(|row| (height, row)))
            .expect("a height at which the list ends within a row");
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        for event in [egui::Event::PointerMoved(at), button(true), button(false)] {
            frame(&mut state, height, vec![event]);
        }
        assert_ne!(state.active_view, ActiveView::Conversation, "the click opened {name}");
        let texts = (0..60).map(|_| frame(&mut state, height, Vec::new())).last().expect("frames");
        assert!(texts.iter().any(|(text, rect, clip)| *text == name && clip.contains_rect(*rect)));
    }

    #[test]
    fn right_clicking_attention_headers_toggles_tasks_and_hides_sections() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        // Put one agent in Finished (unread) and one in Working (running).
        let finished = state.agents.get_mut("agent-0").expect("seed agent");
        finished.snapshot.status = "idle".into();
        finished.snapshot.requires_attention = Some(true);
        let running = crate::state::AgentEntry::from_snapshot(
            crate::protocol::AgentSnapshot {
                id: "agent-1".into(),
                title: Some("Runner".into()),
                status: "running".into(),
                ..Default::default()
            },
            None,
        );
        state.agents.insert("agent-1".into(), running);
        state.rebuild_sorted_agents();
        state.config.timeline_tasks.sidebar_tasks_card = false;

        let mut time = 0.0;
        let mut frame = |state: &mut AppState, events: Vec<egui::Event>| {
            state.changes.everything();
            time += 1.0 / 60.0;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| crate::ui::render_app(ui, state));
            out.textures_delta.clear();
            out.shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => {
                        Some((text.galley.text().to_owned(), text.visual_bounding_rect()))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let click = |pos: Pos2, button: egui::PointerButton| {
            [
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton { pos, button, pressed: true, modifiers: Default::default() },
                egui::Event::PointerButton { pos, button, pressed: false, modifiers: Default::default() },
            ]
        };

        let texts = frame(&mut state, Vec::new());
        assert!(!texts.iter().any(|(text, _)| text == "2 tasks"), "card starts hidden");
        let finished_pos = texts
            .iter()
            .find_map(|(text, rect)| (text == "Finished").then(|| rect.center()))
            .expect("Finished row");

        // Right-click Finished -> menu shows "Show Tasks card".
        for event in click(finished_pos, egui::PointerButton::Secondary) {
            frame(&mut state, vec![event]);
        }
        let menu_texts = frame(&mut state, Vec::new());
        let show_pos = menu_texts
            .iter()
            .find_map(|(text, rect)| (text == "Show Tasks card").then(|| rect.center()))
            .expect("Show Tasks card menu item");
        assert!(!state.inbox_open, "right-click must not expand Finished");

        // Click "Show Tasks card" -> card turns on and renders.
        for event in click(show_pos, egui::PointerButton::Primary) {
            frame(&mut state, vec![event]);
        }
        assert!(state.config.timeline_tasks.sidebar_tasks_card);
        let texts = frame(&mut state, Vec::new());
        assert!(texts.iter().any(|(text, _)| text == "2 tasks"), "card renders after showing");

        // Right-click Working while shown -> menu shows "Hide Tasks card".
        let working_pos = texts
            .iter()
            .find_map(|(text, rect)| (text == "Working").then(|| rect.center()))
            .expect("Working row");
        for event in click(working_pos, egui::PointerButton::Secondary) {
            frame(&mut state, vec![event]);
        }
        let menu_texts = frame(&mut state, Vec::new());
        let hide_pos = menu_texts
            .iter()
            .find_map(|(text, rect)| (text == "Hide Tasks card").then(|| rect.center()))
            .expect("Hide Tasks card menu item");
        assert!(!state.working_open, "right-click must not expand Working");

        for event in click(hide_pos, egui::PointerButton::Primary) {
            frame(&mut state, vec![event]);
        }
        assert!(!state.config.timeline_tasks.sidebar_tasks_card);

        state.config.timeline_tasks.enabled = false;
        for (header, hide_label) in [("Finished", "Hide Inbox"), ("Working", "Hide Working")] {
            let texts = frame(&mut state, Vec::new());
            let header_pos = texts
                .iter()
                .find_map(|(text, rect)| (text == header).then(|| rect.center()))
                .expect("attention header");
            for event in click(header_pos, egui::PointerButton::Secondary) {
                frame(&mut state, vec![event]);
            }
            let menu_texts = frame(&mut state, Vec::new());
            assert!(!menu_texts.iter().any(|(text, _)| text == "Show Tasks card"));
            let hide_pos = menu_texts
                .iter()
                .find_map(|(text, rect)| (text == hide_label).then(|| rect.center()))
                .expect("hide section menu item");
            for event in click(hide_pos, egui::PointerButton::Primary) {
                frame(&mut state, vec![event]);
            }
            assert!(!frame(&mut state, Vec::new()).iter().any(|(text, _)| text == header));
        }
        assert!(!state.config.sidebar.inbox.visible);
        assert!(!state.config.sidebar.working.visible);
    }

    #[test]
    fn header_identity_resolves_regular_worktree_agent_and_fallback() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        state.selected_agent_id = None;
        state.selected_workspace_id = None;
        state.agents.clear();
        state.workspaces.clear();

        // 1. No workspace or agent active -> clean fallback without "Paseo".
        let empty = resolve_header_identity(&state);
        assert_eq!(empty.title, "hexu");
        assert_eq!(empty.subtitle, None);
        assert!(empty.icon.is_none());
        assert!(!empty.has_workspace);
        assert_ne!(empty.title, "Paseo");

        // Non-workspace global view when no workspace is active.
        state.active_view = ActiveView::Settings;
        let settings = resolve_header_identity(&state);
        assert_eq!(settings.title, "Settings");
        assert!(!settings.has_workspace);
        state.active_view = ActiveView::Conversation;

        // Register a project icon by project_id and root path.
        let icon_bytes: std::sync::Arc<[u8]> = std::sync::Arc::from(b"<svg/>".as_slice());
        state
            .project_icons
            .insert("prj-hexu".into(), ("bytes://prj-hexu.svg".into(), std::sync::Arc::clone(&icon_bytes)));
        state
            .project_by_root
            .insert("/home/user/projects/hexu".into(), "prj-hexu".into());

        // 2. Regular main workspace.
        let main_ws: crate::protocol::WorkspaceDescriptor = serde_json::from_value(serde_json::json!({
            "id": "ws-main",
            "projectId": "prj-hexu",
            "projectDisplayName": "hexu",
            "projectRootPath": "/home/user/projects/hexu",
            "workspaceDirectory": "/home/user/projects/hexu",
            "workspaceKind": "main",
            "name": "main",
            "branch": "main"
        }))
        .expect("main workspace");
        state.workspaces.insert("ws-main".into(), main_ws);
        state.selected_workspace_id = Some("ws-main".into());

        let main_header = resolve_header_identity(&state);
        assert_eq!(main_header.title, "hexu");
        assert_eq!(main_header.subtitle.as_deref(), Some("main"));
        assert!(!main_header.is_worktree);
        assert_eq!(main_header.icon.map(|(uri, _)| uri.as_str()), Some("bytes://prj-hexu.svg"));

        // 3. Git worktree (icon resolved via project_root_path even when projectId is absent).
        let wt_ws: crate::protocol::WorkspaceDescriptor = serde_json::from_value(serde_json::json!({
            "id": "ws-wt",
            "projectDisplayName": "hexu",
            "projectRootPath": "/home/user/projects/hexu",
            "workspaceDirectory": "/home/user/.paseo/worktrees/hexu/fix-inbox",
            "worktreeSlug": "fix-inbox",
            "workspaceKind": "worktree",
            "name": "fix-inbox",
            "title": "Fix inbox",
            "branch": "feat/fix-inbox"
        }))
        .expect("worktree workspace");
        state.workspaces.insert("ws-wt".into(), wt_ws);
        state.selected_workspace_id = Some("ws-wt".into());

        let wt_header = resolve_header_identity(&state);
        assert_eq!(wt_header.title, "Fix inbox");
        assert_eq!(wt_header.subtitle.as_deref(), Some("hexu · feat/fix-inbox"));
        assert!(wt_header.is_worktree);
        assert_eq!(wt_header.icon.map(|(uri, _)| uri.as_str()), Some("bytes://prj-hexu.svg"));
        assert!(wt_header.tooltip_lines.iter().any(|(line, _)| line == "Worktree · hexu"));
        assert!(wt_header.tooltip_lines.iter().any(|(line, _)| line == "Branch: feat/fix-inbox"));
        assert!(wt_header.tooltip_lines.iter().any(|(line, is_code)| *is_code && line.contains("fix-inbox")));

        // 4. Fallback via selected_agent_id when selected_workspace_id is None.
        let inbox_agent = crate::state::AgentEntry::from_snapshot(
            crate::protocol::AgentSnapshot {
                id: "red-agent".into(),
                workspace_id: Some("ws-wt".into()),
                cwd: "/home/user/.paseo/worktrees/hexu/fix-inbox".into(),
                status: "error".into(),
                title: Some("Red alert".into()),
                ..Default::default()
            },
            None,
        );
        state.agents.insert("red-agent".into(), inbox_agent);
        state.selected_workspace_id = None;
        state.selected_agent_id = Some("red-agent".into());

        let from_agent = resolve_header_identity(&state);
        assert_eq!(from_agent.title, "Fix inbox");
        assert!(from_agent.is_worktree);
        assert_eq!(from_agent.icon.map(|(uri, _)| uri.as_str()), Some("bytes://prj-hexu.svg"));
    }

    #[test]
    fn clicking_inbox_item_updates_sidebar_header_to_active_worktree_immediately() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.agents.clear();
        state.workspaces.clear();
        state.selected_agent_id = None;
        state.selected_workspace_id = None;

        let main_ws: crate::protocol::WorkspaceDescriptor = serde_json::from_value(serde_json::json!({
            "id": "ws-main",
            "projectDisplayName": "hexu",
            "projectRootPath": "/tmp/hexu",
            "workspaceDirectory": "/tmp/hexu",
            "workspaceKind": "main",
            "name": "main",
            "branch": "main"
        }))
        .expect("main workspace");
        let wt_ws: crate::protocol::WorkspaceDescriptor = serde_json::from_value(serde_json::json!({
            "id": "ws-wt",
            "projectDisplayName": "hexu",
            "projectRootPath": "/tmp/hexu",
            "workspaceDirectory": "/tmp/worktrees/fix-inbox",
            "worktreeSlug": "fix-inbox",
            "workspaceKind": "worktree",
            "name": "fix-inbox",
            "branch": "fix-inbox"
        }))
        .expect("worktree workspace");
        state.workspaces.insert("ws-main".into(), main_ws);
        state.workspaces.insert("ws-wt".into(), wt_ws);

        let main_agent = crate::state::AgentEntry::from_snapshot(
            crate::protocol::AgentSnapshot {
                id: "main-agent".into(),
                workspace_id: Some("ws-main".into()),
                cwd: "/tmp/hexu".into(),
                status: "idle".into(),
                title: Some("Main chat".into()),
                ..Default::default()
            },
            None,
        );
        let failed_agent = crate::state::AgentEntry::from_snapshot(
            crate::protocol::AgentSnapshot {
                id: "red-agent".into(),
                workspace_id: Some("ws-wt".into()),
                cwd: "/tmp/worktrees/fix-inbox".into(),
                status: "error".into(),
                title: Some("Broken build".into()),
                last_error: Some("tests failed".into()),
                ..Default::default()
            },
            None,
        );
        state.agents.insert("main-agent".into(), main_agent);
        state.agents.insert("red-agent".into(), failed_agent);
        state.rebuild_sorted_agents();
        state.rebuild_sorted_workspaces();
        state.select_workspace("ws-main".into());
        state.inbox_open = true;

        let mut time = 0.0;
        let mut run = |state: &mut AppState, events: Vec<egui::Event>| {
            time += 1.0 / 60.0;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| crate::ui::render_app(ui, state));
            out.textures_delta.clear();
            let texts: Vec<(String, Rect)> = out
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => {
                        Some((text.galley.text().to_owned(), text.visual_bounding_rect()))
                    }
                    _ => None,
                })
                .collect();
            let titles: Vec<String> = out
                .viewport_output
                .values()
                .flat_map(|vp| vp.commands.iter())
                .filter_map(|cmd| match cmd {
                    egui::ViewportCommand::Title(title) => Some(title.clone()),
                    _ => None,
                })
                .collect();
            (texts, titles)
        };

        let (texts, _) = run(&mut state, Vec::new());
        let top = crate::ui::titlebar::top_offset(&state);
        let left_inset = if crate::ui::titlebar::is_active(&state) {
            crate::ui::titlebar::RESIZE_BORDER
        } else {
            0.0
        };
        let header_texts: Vec<&str> = texts
            .iter()
            .filter(|(_, rect)| {
                rect.center().y >= top
                    && rect.center().y < top + BAR_HEIGHT
                    && rect.left() < left_inset + state.left_sidebar_width
            })
            .map(|(text, _)| text.as_str())
            .collect();
        assert!(header_texts.contains(&"hexu"), "expected active project in header: {header_texts:?}");
        assert!(!header_texts.contains(&"Paseo"), "static Paseo label must not render: {header_texts:?}");

        // Click the red failed item in Inbox.
        let red_pos = texts
            .iter()
            .find_map(|(text, rect)| {
                (text == "Broken build" && rect.center().y > top + BAR_HEIGHT).then(|| rect.center())
            })
            .expect("Broken build row in Inbox");
        let click = [
            egui::Event::PointerMoved(red_pos),
            egui::Event::PointerButton {
                pos: red_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            },
            egui::Event::PointerButton {
                pos: red_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            },
        ];
        let mut last_texts = Vec::new();
        let mut emitted_titles = Vec::new();
        for event in click {
            let (t, titles) = run(&mut state, vec![event]);
            last_texts = t;
            emitted_titles.extend(titles);
        }

        assert_eq!(state.selected_agent_id.as_deref(), Some("red-agent"));
        assert_eq!(state.selected_workspace_id.as_deref(), Some("ws-wt"));
        let header_texts: Vec<&str> = last_texts
            .iter()
            .filter(|(_, rect)| {
                rect.center().y >= top
                    && rect.center().y < top + BAR_HEIGHT
                    && rect.left() < left_inset + state.left_sidebar_width
            })
            .map(|(text, _)| text.as_str())
            .collect();
        assert!(
            header_texts.contains(&"fix-inbox"),
            "sidebar header must immediately switch to clicked Inbox worktree: {header_texts:?}"
        );
        assert!(
            header_texts.contains(&"hexu"),
            "sidebar header should keep owning project visible: {header_texts:?}"
        );
        assert!(!header_texts.contains(&"Paseo"));
        assert_eq!(
            emitted_titles.last().map(String::as_str),
            Some("Broken build · hexu/fix-inbox - hexu")
        );
    }

    #[test]
    fn sidebar_header_truncates_long_worktree_name_without_overlapping_right_buttons() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.left_sidebar_width = 220.0;
        let ws: crate::protocol::WorkspaceDescriptor = serde_json::from_value(serde_json::json!({
            "id": "ws-long",
            "projectDisplayName": "extremely-long-project-repository-name-for-truncation",
            "workspaceDirectory": "/tmp/worktrees/very-long-worktree-branch-name",
            "workspaceKind": "worktree",
            "name": "very-long-worktree-branch-name-that-must-truncate-cleanly",
            "branch": "feat/very-long-worktree-branch-name-that-must-truncate-cleanly"
        }))
        .expect("long worktree");
        state.workspaces.insert("ws-long".into(), ws);
        state.selected_workspace_id = Some("ws-long".into());
        state.rebuild_sorted_workspaces();
        state.changes.everything();

        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| crate::ui::render_app(ui, &mut state));
        let update = out.platform_output.accesskit_update.take().expect("accesskit update");
        out.textures_delta.clear();

        // Command palette button sits at `bar.right() - ROW_INSET_X - 14.0 - 30.0`, width `CONTROL_HEIGHT`.
        let top = crate::ui::titlebar::top_offset(&state);
        let left_inset = if crate::ui::titlebar::is_active(&state) {
            crate::ui::titlebar::RESIZE_BORDER
        } else {
            0.0
        };
        let bar_right = left_inset + state.left_sidebar_width - 1.0;
        let search_left = bar_right - ROW_INSET_X - 14.0 - 30.0 - CONTROL_HEIGHT * 0.5;
        let header_texts: Vec<(String, Rect)> = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text)
                    if text.visual_bounding_rect().center().y >= top
                        && text.visual_bounding_rect().center().y < top + BAR_HEIGHT
                        && text.visual_bounding_rect().left() < bar_right =>
                {
                    Some((text.galley.text().to_owned(), text.visual_bounding_rect()))
                }
                _ => None,
            })
            .collect();
        assert!(!header_texts.is_empty(), "header should paint text");
        for (text, rect) in &header_texts {
            assert_ne!(text, "Paseo");
            assert!(
                rect.right() <= search_left,
                "header text {text:?} right edge {} overlaps search button at {search_left}",
                rect.right()
            );
        }
        assert!(
            update.nodes.iter().any(|(_, node)| {
                node.label().is_some_and(|label| {
                    label.contains("very-long-worktree-branch-name")
                        && label.contains("worktree")
                })
            }),
            "accessible name should identify active worktree"
        );
    }

    #[test]
    fn header_part_key_changes_when_any_header_input_changes() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        state.agents.clear();
        state.workspaces.clear();
        state.selected_agent_id = None;
        state.selected_workspace_id = None;

        let base = header_part_key(&state);

        // Changing fallback view changes key.
        state.active_view = ActiveView::Settings;
        let view_key = header_part_key(&state);
        assert_ne!(base, view_key);
        state.active_view = ActiveView::Conversation;

        // Selecting a workspace changes key.
        let ws: crate::protocol::WorkspaceDescriptor = serde_json::from_value(serde_json::json!({
            "id": "ws-1",
            "projectId": "p1",
            "projectDisplayName": "alpha",
            "workspaceDirectory": "/tmp/alpha",
            "workspaceKind": "worktree",
            "name": "wt-a",
            "branch": "wt-a"
        }))
        .expect("workspace");
        state.workspaces.insert("ws-1".into(), ws);
        state.selected_workspace_id = Some("ws-1".into());
        let ws_key = header_part_key(&state);
        assert_ne!(base, ws_key);

        // Loading a project icon changes key.
        state
            .project_icons
            .insert("p1".into(), ("bytes://p1.png".into(), std::sync::Arc::from(b"png".as_slice())));
        let icon_key = header_part_key(&state);
        assert_ne!(ws_key, icon_key);

        // Renaming the workspace changes key.
        state.workspaces.get_mut("ws-1").unwrap().title = Some("Renamed worktree".into());
        let renamed_key = header_part_key(&state);
        assert_ne!(icon_key, renamed_key);

        // Opening command palette changes key (updates button active state).
        state.command_center.open = true;
        let palette_key = header_part_key(&state);
        assert_ne!(renamed_key, palette_key);
    }

    #[test]
    fn loaded_custom_project_icon_invalidates_sidebar_and_renders_texture_instead_of_letter_badge() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        crate::media::install_fast_image_loaders(&ctx);
        state.agents.clear();
        state.workspaces.clear();
        state.projects.clear();
        state.project_by_root.clear();
        state.project_icons.clear();
        state.selected_agent_id = None;
        state.selected_workspace_id = None;
        let (tx, rx) = crossbeam_channel::unbounded();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx: rx });

        let ws: crate::protocol::WorkspaceDescriptor = serde_json::from_value(serde_json::json!({
            "id": "ws-hexu",
            "projectId": "prj-hexu",
            "projectDisplayName": "hexu",
            "workspaceDirectory": "/tmp/hexu",
            "workspaceKind": "main",
            "name": "main",
            "branch": "main"
        }))
        .expect("workspace");
        state.workspaces.insert("ws-hexu".into(), ws);
        state.selected_workspace_id = Some("ws-hexu".into());

        // Before the icon arrives, paint_project_icon paints the fallback letter badge ("T").
        fn count_shape_images(shape: &egui::Shape) -> usize {
            match shape {
                egui::Shape::Mesh(m) => usize::from(m.texture_id != egui::TextureId::Managed(0)),
                egui::Shape::Rect(r) => {
                    usize::from(r.brush.as_ref().is_some_and(|b| b.fill_texture_id != egui::TextureId::Managed(0)))
                }
                egui::Shape::Vec(v) => v.iter().map(count_shape_images).sum(),
                _ => 0,
            }
        }
        fn shape_has_letter_t(shape: &egui::Shape) -> bool {
            match shape {
                egui::Shape::Text(t) => t.galley.text() == "T",
                egui::Shape::Vec(v) => v.iter().any(shape_has_letter_t),
                _ => false,
            }
        }
        let render_icon = |ctx: &egui::Context, state: &AppState| -> (usize, bool) {
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260.0, 80.0)));
            let mut out = ctx.run_ui(input, |ui| {
                let header = resolve_header_identity(state);
                let fallback = (egui::Color32::from_rgb(80, 120, 200), 'T');
                paint_project_icon(ui, egui::pos2(24.0, 24.0), 16.0, header.icon, fallback);
            });
            out.textures_delta.clear();
            let images: usize = out.shapes.iter().map(|cs| count_shape_images(&cs.shape)).sum();
            let letter_t = out.shapes.iter().any(|cs| shape_has_letter_t(&cs.shape));
            (images, letter_t)
        };

        let (before_images, before_letter_t) = render_icon(&ctx, &state);
        assert_eq!(before_images, 0);
        assert!(before_letter_t);
        let key_before = header_part_key(&state);
        let cache_before = state.project_icons_version;

        // Deliver ProjectsListed + ProjectIconLoaded with a real 2x2 PNG icon.
        let png_bytes: Vec<u8> = {
            let mut buf = Vec::new();
            let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([0x20, 0x80, 0xe0, 0xff]));
            img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
                .expect("encode png");
            buf
        };
        tx.send(crate::client::DaemonEvent::ProjectsListed(vec![
            crate::protocol::ProjectDescriptor {
                project_id: "prj-hexu".into(),
                project_display_name: "hexu".into(),
                project_icon_revision: Some("custom:v1".into()),
                project_root_path: "/tmp/hexu".into(),
                ..Default::default()
            },
        ]))
        .unwrap();
        tx.send(crate::client::DaemonEvent::ProjectIconLoaded {
            project_id: "prj-hexu".into(),
            mime_type: "image/png".into(),
            bytes: std::sync::Arc::from(png_bytes.clone()),
            color: Some(egui::Color32::from_rgb(0x20, 0x80, 0xe0)),
        })
        .unwrap();
        state.changes = crate::pane::Changes::default();
        assert!(state.drain_daemon_events(&ctx));
        assert_ne!(
            state.changes,
            crate::pane::Changes::default(),
            "ProjectIconLoaded must invalidate retained panes"
        );
        assert!(state.project_icons_version > cache_before);
        let key_v1 = header_part_key(&state);
        assert_ne!(key_before, key_v1);

        let render_settled = |ctx: &egui::Context, state: &AppState| -> (usize, bool) {
            let mut last = render_icon(ctx, state);
            for _ in 0..200 {
                if last.0 >= 1 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
                last = render_icon(ctx, state);
            }
            last
        };

        let (v1_images, v1_letter_t) = render_settled(&ctx, &state);
        assert!(
            v1_images >= 1,
            "loaded custom PNG icon must paint a real image texture"
        );
        assert!(
            !v1_letter_t,
            "loaded custom PNG icon must replace the fallback letter badge"
        );

        // Replacing the custom icon with a new PNG bumps version and URI so retained headers update.
        let png_v2: Vec<u8> = {
            let mut buf = Vec::new();
            let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([0x10, 0xb9, 0x81, 0xff]));
            img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
                .expect("encode png v2");
            buf
        };
        let uri_v1 = state.project_icons["prj-hexu"].0.clone();
        tx.send(crate::client::DaemonEvent::ProjectIconLoaded {
            project_id: "prj-hexu".into(),
            mime_type: "image/png".into(),
            bytes: std::sync::Arc::from(png_v2),
            color: Some(egui::Color32::from_rgb(0x10, 0xb9, 0x81)),
        })
        .unwrap();
        assert!(state.drain_daemon_events(&ctx));
        let uri_v2 = state.project_icons["prj-hexu"].0.clone();
        assert_ne!(uri_v1, uri_v2);
        assert_ne!(key_v1, header_part_key(&state));

        // Replacing with an SVG icon also decodes, invalidates, and paints a texture.
        let svg_bytes: Vec<u8> = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="#f59e0b"/></svg>"##.to_vec();
        tx.send(crate::client::DaemonEvent::ProjectIconLoaded {
            project_id: "prj-hexu".into(),
            mime_type: "image/svg+xml".into(),
            bytes: std::sync::Arc::from(svg_bytes),
            color: Some(egui::Color32::from_rgb(0xf5, 0x9e, 0x0b)),
        })
        .unwrap();
        assert!(state.drain_daemon_events(&ctx));
        let (svg_images, svg_letter_t) = render_settled(&ctx, &state);
        assert!(
            svg_images >= 1,
            "loaded custom SVG icon must paint a real image texture"
        );
        assert!(
            !svg_letter_t,
            "loaded custom SVG icon must replace the fallback letter badge"
        );

        // Clearing the icon restores the fallback cleanly.
        tx.send(crate::client::DaemonEvent::ProjectIconCleared("prj-hexu".into()))
            .unwrap();
        assert!(state.drain_daemon_events(&ctx));
        let (clear_images, clear_letter_t) = render_icon(&ctx, &state);
        assert_eq!(clear_images, 0);
        assert!(clear_letter_t);
    }

    #[test]
    fn pinned_manager_row_renders_at_top_and_updates_key_on_state_change() {
        let ctx = egui::Context::default();
        let mut state = AppState::new(
            crate::config::DEFAULT_DAEMON_URL.into(),
            None,
            crate::theme::ThemeKind::PaseoDark,
            fastframe_text::detect(),
            None,
            Default::default(),
        );
        state.connection = ConnectionState::Connected(Default::default());
        state.plugins.push(crate::plugins::PluginListItem {
            id: crate::manager::PLUGIN.into(),
            name: Some("Paseo Manager".into()),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
        assert!(state.manager_row_visible());

        let key_initial = manager_row_key(&state);
        state.manager.ensuring = true;
        assert_ne!(key_initial, manager_row_key(&state));
        state.manager.ensuring = false;
        state.config.manager_name = "Jarvis".into();
        let key_jarvis = manager_row_key(&state);
        assert_ne!(key_initial, key_jarvis);

        let mut row_top = f32::INFINITY;
        let mut header_bottom = 0.0_f32;
        let mut tree = SidebarTree::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let p = state.palette;
            let pill = Pill::new(ui, egui::Id::unique("test_mgr_pill"));
            header_bottom = ui.cursor().top() + BAR_HEIGHT;
            let before = ui.cursor().top();
            let act = show_pinned_manager_row(ui, &state, &p, Some(&pill), ROW_INSET_X);
            row_top = before;
            assert!(act.is_none());
            show_sidebar(ui, &mut state, &mut tree, true);
        });
        out.textures_delta.clear();
        assert!(row_top < header_bottom);

        // Stays visible across every ActiveView when enabled and pinned, outside any scroll area.
        for view in ActiveView::ALL {
            state.active_view = view;
            assert!(
                state.manager_row_visible(),
                "Manager row must stay visible in view {view:?}"
            );
        }

        // Unpinning hides the top row.
        state.set_manager_pinned(false);
        assert!(!state.manager_row_visible());

        // Re-pinning and disabling the plugin hides it too.
        state.set_manager_pinned(true);
        assert!(state.manager_row_visible());
        state.plugins[0].enabled = false;
        assert!(!state.manager_row_visible());
    }

    fn sidebar_menu_frame(
        ctx: &egui::Context,
        state: &mut AppState,
        time: &mut f64,
        height: f32,
        events: Vec<egui::Event>,
    ) -> Vec<(String, Rect)> {
        state.changes.everything();
        *time += 1.0 / 60.0;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, height))),
            time: Some(*time),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| crate::ui::render_app(ui, state));
        out.textures_delta.clear();
        out.shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => {
                    Some((text.galley.text().to_owned(), text.visual_bounding_rect()))
                }
                _ => None,
            })
            .collect()
    }

    fn pointer_click(pos: Pos2, button: egui::PointerButton) -> [egui::Event; 3] {
        [
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button,
                pressed: true,
                modifiers: Default::default(),
            },
            egui::Event::PointerButton {
                pos,
                button,
                pressed: false,
                modifiers: Default::default(),
            },
        ]
    }

    fn enable_all_sidebar_tools(state: &mut AppState) {
        state.tools_open = true;
        state.plugins_listed = true;
        state.connection = ConnectionState::Connected(Default::default());
        state.config.experimental_aot_plugins = true;
        for id in ["paseo-subscriptions", "paseo-alias", "paseo-cleanup"] {
            if !state.plugins.iter().any(|p| p.id == id) {
                state.plugins.push(crate::plugins::PluginListItem {
                    id: id.into(),
                    name: Some(id.into()),
                    enabled: true,
                    status: "running".into(),
                    ..Default::default()
                });
            }
        }
        state.plugins.push(crate::plugins::PluginListItem {
            id: "sortie".into(),
            name: Some("Sortie".into()),
            path: "/tmp/fake-sortie".into(),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
        state.aot_plugins.show_output(
            "sortie",
            serde_json::json!({
                "screens": [{
                    "id": "sessions",
                    "title": "Sortie",
                    "tree": { "kind": "text", "text": "Sortie" }
                }]
            }),
        );
    }

    #[test]
    fn sidebar_tool_rows_open_tailored_context_menus_and_suppress_hover_tooltip() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        enable_all_sidebar_tools(&mut state);
        let mut time = 0.0;
        let height = 1600.0;

        let cases: &[(&str, &str, &[&str])] = &[
            ("Tasks", "View the task board", &["Open Tasks", "Hide Tasks card", "Configure sidebar…", "Hide from sidebar"]),
            ("Schedules", "Schedule agent runs", &["Open Schedules", "New schedule", "Refresh", "Hide from sidebar"]),
            ("Hive", "Split work across agents", &["Open Hive", "New run", "Hive settings", "Hide from sidebar"]),
            ("Visual Ask", "Interactive visual prompts", &["Open Visual Ask", "Pin to sidebar", "Configure sidebar…"]),
            ("Agent Arena", "Compare two agents", &["Open Agent Arena", "New round", "Hide from sidebar"]),
            ("Skills", "Manage installed skills", &["Open Skills", "Check for updates", "Rescan skill folders", "Hide from sidebar"]),
            ("Aliases", "Manage slash commands", &["Open Aliases", "Refresh", "Hide from sidebar"]),
            ("Agent graph", "Explore agents, projects and messages", &["Open Agent graph", "Reset view", "Switch to 2D", "Hide from sidebar"]),
            ("Map", "Browse all workspaces by project", &["Open Map", "Configure sidebar…", "Hide from sidebar"]),
            ("Resources", "Inspect CPU, memory and disk use", &["Open Resources", "Refresh", "Show CPU use", "Hide from sidebar"]),
            ("Statistics", "Review usage and activity over time", &["Open Statistics", "Refresh", "Hide from sidebar"]),
            ("Subscriptions", "Check usage limits", &["Open Subscriptions", "Refresh usage", "Add account", "Hide from sidebar"]),
            ("Import sessions", "Resume sessions from the command line", &["Open Import sessions", "Refresh", "Hide from sidebar"]),
            ("Sweep", "Review quiet workspaces for archiving", &["Open Sweep", "Refresh queue", "Hide from sidebar"]),
            ("Cleanup", "Review stalled work", &["Open Cleanup", "Rescan", "Hide from sidebar"]),
            ("YOLO mode", "Auto-approval is off", &["Open YOLO mode", "Configure sidebar…", "Hide from sidebar"]),
            ("Bug reports", "Review bug reports", &["Open Bug reports", "Report a bug", "Bug report settings", "Hide from sidebar"]),
            ("Sortie", "", &["Open Sortie", "Recompile plugin UI", "Plugin settings…", "Hide from sidebar"]),
        ];

        for &(row_label, hint_fragment, expected_items) in cases {
            // Dismiss any previous popup before locating and right-clicking the next row.
            sidebar_menu_frame(&ctx, &mut state, &mut time, height, vec![
                egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default(),
                },
                egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: Default::default(),
                },
            ]);
            sidebar_menu_frame(&ctx, &mut state, &mut time, height, Vec::new());
            assert!(!egui::Popup::is_any_open(&ctx), "previous popup stayed open before {row_label:?}");
            let mut texts = sidebar_menu_frame(&ctx, &mut state, &mut time, height, Vec::new());
            let mut pos = texts
                .iter()
                .find_map(|(text, rect)| (text == row_label && rect.left() < 220.0).then(|| rect.center()))
                .unwrap_or_else(|| panic!("sidebar row {row_label:?} not found"));
            // Scroll the agent_navigation ScrollArea when the row sits past its 480px cap.
            for _ in 0..8 {
                if pos.y <= 640.0 {
                    break;
                }
                sidebar_menu_frame(
                    &ctx,
                    &mut state,
                    &mut time,
                    height,
                    vec![
                        egui::Event::PointerMoved(Pos2::new(120.0, 400.0)),
                        egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: Vec2::new(0.0, -120.0),
                            phase: egui::TouchPhase::Move,
                            source: egui::MouseWheelSource::Wheel,
                            modifiers: Default::default(),
                        },
                    ],
                );
                texts = sidebar_menu_frame(&ctx, &mut state, &mut time, height, Vec::new());
                pos = texts
                    .iter()
                    .find_map(|(text, rect)| (text == row_label && rect.left() < 220.0).then(|| rect.center()))
                    .unwrap_or_else(|| panic!("sidebar row {row_label:?} not found after scroll"));
            }

            // Hover briefly so tooltip delay would trigger if unsuppressed.
            sidebar_menu_frame(&ctx, &mut state, &mut time, height, vec![egui::Event::PointerMoved(pos)]);
            for event in pointer_click(pos, egui::PointerButton::Secondary) {
                sidebar_menu_frame(&ctx, &mut state, &mut time, height, vec![event]);
            }
            time += 1.0;
            let menu_texts = sidebar_menu_frame(&ctx, &mut state, &mut time, height, Vec::new());
            for expected in expected_items.iter().copied().chain(["Pin to sidebar", "Configure sidebar…"]) {
                assert!(
                    menu_texts.iter().any(|(text, _)| text == expected),
                    "row {row_label:?} missing menu item {expected:?}; got {:?}",
                    menu_texts.iter().map(|(t, _)| t.as_str()).filter(|t| t.len() < 40).collect::<Vec<_>>()
                );
            }
            if row_label == "YOLO mode" {
                assert!(
                    !menu_texts.iter().any(|(text, _)| text.contains("Turn on") || text.contains("Arm") || text.contains("Enable YOLO")),
                    "YOLO menu must never arm YOLO mode without confirmation"
                );
                assert!(
                    !menu_texts.iter().any(|(text, _)| text == "Turn off YOLO mode"),
                    "Turn off YOLO mode must only show when armed"
                );
            }
            if !hint_fragment.is_empty() {
                assert!(
                    !menu_texts.iter().any(|(text, _)| text.contains(hint_fragment)),
                    "hover tooltip {hint_fragment:?} must be suppressed while {row_label:?} menu is open"
                );
            }
        }
    }

    #[test]
    fn sidebar_tool_context_menu_actions_execute_and_respect_active_and_yolo_state() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        enable_all_sidebar_tools(&mut state);
        let mut time = 0.0;
        let height = 1600.0;

        // Keep the whole inventory in view while removing rows. The scroll test above
        // covers the default height. Here a moving row can open its neighbor's menu.
        state.sidebar_navigation_height = Some(880.0);
        let click_menu_item = |state: &mut AppState, time: &mut f64, row_label: &str, item_label: &str| {
            let texts = sidebar_menu_frame(&ctx, state, time, height, Vec::new());
            let row_pos = texts
                .iter()
                .find_map(|(text, rect)| (text == row_label && rect.left() < 220.0).then(|| rect.center()))
                .unwrap_or_else(|| panic!("row {row_label:?} missing"));
            for event in pointer_click(row_pos, egui::PointerButton::Secondary) {
                sidebar_menu_frame(&ctx, state, time, height, vec![event]);
            }
            let menu_texts = sidebar_menu_frame(&ctx, state, time, height, Vec::new());
            let open = format!("Open {row_label}");
            let focus = format!("Focus {row_label}");
            assert!(menu_texts.iter().any(|(text, _)| text == &open || text == &focus),
                "wrong menu for {row_label:?} at {row_pos:?}: {menu_texts:?}");
            let item_pos = menu_texts
                .iter()
                .find_map(|(text, rect)| (text == item_label).then(|| rect.center()))
                .unwrap_or_else(|| panic!("menu item {item_label:?} missing for row {row_label:?}"));
            for event in pointer_click(item_pos, egui::PointerButton::Primary) {
                sidebar_menu_frame(&ctx, state, time, height, vec![event]);
            }
        };

        // 1. Resources: toggle Show CPU use.
        let initial_cpu = state.config.show_cpu_use;
        click_menu_item(&mut state, &mut time, "Resources", "Show CPU use");
        assert_eq!(state.config.show_cpu_use, !initial_cpu);

        // 2. Schedules: New schedule opens view and creates editor draft.
        assert!(state.schedules.editor.is_none());
        click_menu_item(&mut state, &mut time, "Schedules", "New schedule");
        assert_eq!(state.active_view, ActiveView::Schedules);
        assert!(state.schedules.editor.is_some());

        // 3. Active row switches label from "Open Schedules" to "Focus Schedules".
        click_menu_item(&mut state, &mut time, "Schedules", "Focus Schedules");
        assert_eq!(state.active_view, ActiveView::Schedules);

        // 4. Hive: New run opens Hive on the new run screen.
        click_menu_item(&mut state, &mut time, "Hive", "New run");
        assert_eq!(state.active_view, ActiveView::Spydr);
        assert_eq!(state.spydr.view.screen_key(), "new");

        // 5. Agent graph: Switch to 2D switches dimension.
        assert!(!state.graph.view.is_flat());
        click_menu_item(&mut state, &mut time, "Agent graph", "Switch to 2D");
        assert_eq!(state.active_view, ActiveView::AgentGraph);
        assert!(state.graph.view.is_flat());

        // 6. Bug reports: Report a bug opens view and form.
        click_menu_item(&mut state, &mut time, "Bug reports", "Report a bug");
        assert_eq!(state.active_view, ActiveView::BugReports);
        assert!(state.bug_reports.form.open);

        // 7. YOLO mode: Turn off YOLO mode appears when armed and disarms it.
        state.enable_yolo_mode();
        assert!(state.yolo_mode);
        click_menu_item(&mut state, &mut time, "YOLO mode", "Turn off YOLO mode");
        assert!(!state.yolo_mode);

        // Hiding a shortcut leaves the open view and the plugin intact.
        state.open_view(ActiveView::Map);
        click_menu_item(&mut state, &mut time, "Map", "Hide from sidebar");
        assert!(state.config.builtin_plugin_uis.use_map());
        assert_eq!(state.active_view, ActiveView::Map);
        assert!(state.config.sidebar.hidden_tools.contains(page_plugin_id(Page::Map)));

        click_menu_item(&mut state, &mut time, "Sortie", "Hide from sidebar");
        assert!(state.config.uses_compiled_plugin_ui("sortie"));
        assert!(state.config.sidebar.hidden_tools.contains("screen:6:sortie:sessions"), "{:?}", state.config.sidebar.hidden_tools);

        state.config.settings_level = crate::config::SettingsLevel::Simple;
        click_menu_item(&mut state, &mut time, "Schedules", "Configure sidebar…");
        assert_eq!(state.active_view, ActiveView::Settings);
        assert_eq!(state.config.settings_level, crate::config::SettingsLevel::Standard);
        let texts = sidebar_menu_frame(&ctx, &mut state, &mut time, height, Vec::new());
        assert!(texts.iter().any(|(text, _)| text == "Layout & rows"));
    }

    #[test]
    fn pins_are_unique_above_tools_and_follow_category_and_section_visibility() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        enable_all_sidebar_tools(&mut state);
        state.config.sidebar.toggle_pin(page_plugin_id(Page::Schedules));
        state.config.sidebar.toggle_pin("screen:6:sortie:sessions");
        let mut time = 0.0;
        let mut frame = |state: &mut AppState| {
            let texts = sidebar_menu_frame(&ctx, state, &mut time, 1100.0, Vec::new());
            ["Schedules", "Sortie", "Tools", "Working", "Skills"].map(|label| {
                let mut rows = texts.iter().filter(|(s, rect)| s == label && rect.left() < 220.0);
                let first = rows.next().map(|(_, rect)| rect.center().y);
                assert!(rows.next().is_none(), "duplicate {label}");
                first
            })
        };
        let [schedule, plugin, tools, working, skills] = frame(&mut state);
        assert!(schedule.unwrap() < plugin.unwrap() && plugin.unwrap() < tools.unwrap());
        assert!(working.unwrap() < tools.unwrap() && skills.is_some());
        state.config.sidebar.order.swap(3, 4);
        state.tools_open = false;
        let [schedule, plugin, tools, working, skills] = frame(&mut state);
        assert!(tools.unwrap() < working.unwrap());
        assert!(schedule.is_some() && plugin.is_some() && skills.is_none());
        state.config.sidebar.tools.visible = false;
        state.config.sidebar.working.visible = false;
        state.config.sidebar.hidden_categories.insert(ToolCategory::Work);
        let [schedule, plugin, tools, working, _] = frame(&mut state);
        assert!(schedule.is_none() && plugin.is_some() && tools.is_none() && working.is_none());
        state.config.reset_sidebar();
        let [schedule, plugin, tools, working, _] = frame(&mut state);
        assert!(schedule.is_none() && plugin.is_none() && tools.is_some() && working.is_some());
    }

    #[test]
    fn tool_group_header_and_tools_fold_expose_context_menus() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        enable_all_sidebar_tools(&mut state);
        let mut time = 0.0;
        let height = 1600.0;

        let texts = sidebar_menu_frame(&ctx, &mut state, &mut time, height, Vec::new());
        let tools_pos = texts
            .iter()
            .find_map(|(text, rect)| (text == "Tools" && rect.left() < 220.0).then(|| rect.center()))
            .expect("Tools fold row");
        for event in pointer_click(tools_pos, egui::PointerButton::Secondary) {
            sidebar_menu_frame(&ctx, &mut state, &mut time, height, vec![event]);
        }
        let menu_texts = sidebar_menu_frame(&ctx, &mut state, &mut time, height, Vec::new());
        for expected in ["Expand all groups", "Collapse all groups", "Configure sidebar…"] {
            assert!(menu_texts.iter().any(|(text, _)| text == expected), "missing {expected:?} on Tools menu");
        }

        // Right-click a group header ("Work & automation").
        sidebar_menu_frame(&ctx, &mut state, &mut time, height, vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }]);
        let texts = sidebar_menu_frame(&ctx, &mut state, &mut time, height, Vec::new());
        let group_pos = texts
            .iter()
            .find_map(|(text, rect)| (text == "Work & automation" && rect.left() < 220.0).then(|| rect.center()))
            .expect("Work & automation header");
        for event in pointer_click(group_pos, egui::PointerButton::Secondary) {
            sidebar_menu_frame(&ctx, &mut state, &mut time, height, vec![event]);
        }
        let menu_texts = sidebar_menu_frame(&ctx, &mut state, &mut time, height, Vec::new());
        for expected in ["Collapse group", "Expand all groups", "Collapse all groups", "Configure sidebar…"] {
            assert!(menu_texts.iter().any(|(text, _)| text == expected), "missing {expected:?} on group header menu");
        }
    }

    /// One frame of the app, with the rectangles of its accessible names and of its texts.
    fn footer_frame(
        ctx: &egui::Context,
        state: &mut AppState,
        time: &mut f64,
        events: Vec<egui::Event>,
    ) -> (Vec<(String, Rect)>, Vec<(String, Rect)>) {
        state.changes.everything();
        *time += 1.0 / 60.0;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 900.0))),
            time: Some(*time),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| crate::ui::render_app(ui, state));
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.take().expect("accessible names").nodes;
        let named = nodes
            .iter()
            .filter_map(|(_, node)| {
                let bounds = node.bounds()?;
                let min = Pos2::new(bounds.x0 as f32, bounds.y0 as f32);
                let max = Pos2::new(bounds.x1 as f32, bounds.y1 as f32);
                Some((node.label()?.to_owned(), Rect::from_min_max(min, max)))
            })
            .collect();
        let texts = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.visual_bounding_rect())),
                _ => None,
            })
            .collect();
        (named, texts)
    }

    fn footer_button(named: &[(String, Rect)], prefix: &str) -> Rect {
        let exact = matches!(prefix, "Refresh" | "Theme" | "Settings");
        let matches = |label: &str| if exact { label == prefix } else { label.starts_with(prefix) };
        named
            .iter()
            .find_map(|(label, rect)| (matches(label) && rect.top() > 700.0).then_some(*rect))
            .unwrap_or_else(|| panic!("no footer button {prefix:?}"))
    }

    #[test]
    fn the_filter_is_pinned_below_the_list_and_help_ends_the_footer() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.config.animate_interface = false;
        let mut time = 0.0;
        let layout = |state: &mut AppState, time: &mut f64| {
            footer_frame(&ctx, state, time, Vec::new());
            let (named, _) = footer_frame(&ctx, state, time, Vec::new());
            let field = ctx.read_response(filter_field(&ctx).expect("filter field")).expect("drawn").rect;
            (field, state.update_toast.sidebar.expect("workspace list"), named)
        };

        let (field, list, named) = layout(&mut state, &mut time);
        let bell = footer_button(&named, "Notifications");
        assert!(list.bottom() <= field.top(), "list {list:?} above filter {field:?}");
        assert!(field.bottom() <= bell.top(), "filter {field:?} above status row {bell:?}");
        assert!(bell.top() - field.bottom() < 24.0, "nothing between filter {field:?} and status row {bell:?}");

        let help = footer_button(&named, "Help and diagnostics");
        let settings = footer_button(&named, "Settings");
        assert!(help.left() >= settings.right() - 0.5, "help {help:?} right of settings {settings:?}");
        assert!(state.left_sidebar_width - help.right() < 24.0, "help {help:?} ends the footer");

        state.sidebar_filter = "run".into();
        let (filtered, list, named) = layout(&mut state, &mut time);
        // Its text area narrows for the clear button.
        assert_eq!(filtered.left_top(), field.left_top(), "the field stays in place while it is typed in");
        let tabs = named
            .iter()
            .find_map(|(label, rect)| label.starts_with("Matching tabs only").then_some(*rect))
            .expect("tab filter");
        assert!(list.bottom() <= tabs.top() && tabs.bottom() <= filtered.top(), "{list:?} {tabs:?}");
    }

    #[test]
    fn every_footer_button_has_a_context_menu_that_acts() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.config.animate_interface = false;
        state.connection = ConnectionState::Connected(
            serde_json::from_value(serde_json::json!({ "features": { "clipboardSync": true } }))
                .expect("server info"),
        );
        state.config.clipboard_sync.enabled = true;
        let mut time = 0.0;

        // Right-clicks the footer button and clicks `pick`, after checking the rows.
        let mut choose = |state: &mut AppState, button: &str, rows: &[&str], pick: &str| {
            state.active_view = ActiveView::Conversation;
            footer_frame(&ctx, state, &mut time, Vec::new());
            let (named, _) = footer_frame(&ctx, state, &mut time, Vec::new());
            let at = footer_button(&named, button).center();
            for event in pointer_click(at, egui::PointerButton::Secondary) {
                footer_frame(&ctx, state, &mut time, vec![event]);
            }
            time += 1.0;
            let (_, texts) = footer_frame(&ctx, state, &mut time, Vec::new());
            let find = |row: &str| {
                texts
                    .iter()
                    .rev()
                    .find_map(|(text, rect)| (text == row).then_some(rect.center()))
                    .unwrap_or_else(|| panic!("{button:?} menu misses {row:?}"))
            };
            for row in rows {
                find(row);
            }
            let diagnostics = texts.iter().any(|(text, _)| text == "Copy diagnostics");
            assert!(!diagnostics, "{button:?} menu opened the Help panel too");
            let row = find(pick);
            for event in pointer_click(row, egui::PointerButton::Primary) {
                footer_frame(&ctx, state, &mut time, vec![event]);
            }
            footer_frame(&ctx, state, &mut time, Vec::new());
            assert!(!egui::Popup::is_any_open(&ctx), "{button:?} menu stayed open after {pick:?}");
        };

        choose(
            &mut state,
            "Help and diagnostics",
            &["Keyboard shortcuts", "Feature tour", "Report a bug", "Copy version info"],
            "Keyboard shortcuts",
        );
        assert_eq!(state.active_view, ActiveView::Settings);

        choose(
            &mut state,
            "Settings",
            &["Open Settings", "Appearance", "Shortcuts", "Connections", "Plugins", "Configure sidebar…"],
            "Appearance",
        );
        assert_eq!(state.active_view, ActiveView::Settings);

        let theme = state.theme;
        choose(&mut state, "Theme", &["Appearance settings"], "Next theme");
        assert_eq!(state.theme, theme.next());

        choose(
            &mut state,
            "Refresh",
            &["Refresh workspaces and agents", "Reconnect to daemon"],
            "Connection settings",
        );
        assert_eq!(state.active_view, ActiveView::Settings);

        choose(&mut state, "Restart", &["Update settings"], "Restart UI");
        assert!(std::mem::take(&mut state.restart_requested));

        choose(
            &mut state,
            "YOLO mode",
            &["Turn on YOLO mode…", "Turn on for 15 minutes…", "Open YOLO mode"],
            "Turn on for 1 hour…",
        );
        assert!(state.yolo_confirm_open && !state.yolo_mode, "the warning comes first");
        assert_eq!(crate::session::recall::<Option<u32>>("yolo/minutes"), Some(Some(60)));
        state.yolo_confirm_open = false;

        choose(&mut state, "Notifications", &["Notification settings"], "Quiet");
        assert_eq!(state.config.alert_mode(), AlertMode::Quiet);

        choose(&mut state, "Clipboard sync", &["Clipboard sync settings"], "Pause clipboard sync");
        assert!(state.clipboard_sync.paused);

        choose(&mut state, "Vibe Mode", &[], "Start Vibe Mode");
        assert!(state.vibe.active);
        state.exit_vibe_mode(&ctx);

        choose(&mut state, "Zen Mode", &["Zen Mode settings"], "Enter Zen Mode");
        assert!(state.config.zen_mode);
    }

    fn connect(state: &mut AppState, hostname: &str) {
        let info = serde_json::json!({
            "serverId": "srv_devbox",
            "hostname": hostname,
            "features": { "clipboardSync": true },
        });
        state.connection = ConnectionState::Connected(serde_json::from_value(info).expect("server info"));
    }

    fn save_hosts(state: &mut AppState) {
        let current = SavedHost {
            id: "devbox".into(),
            label: "Devbox".into(),
            ws_url: state.daemon_url.clone(),
            server_id: Some("srv_devbox".into()),
            ..Default::default()
        };
        let other = SavedHost {
            id: "basement".into(),
            label: "Build server in the basement".into(),
            ws_url: "ws://basement.test:6767/ws".into(),
            is_relay: true,
            ..Default::default()
        };
        state.config.hosts = vec![current, other];
    }

    /// Clicks the host button named `name` and returns the texts on screen once its menu is open.
    fn open_host_menu(
        ctx: &egui::Context,
        state: &mut AppState,
        time: &mut f64,
        name: &str,
        button: egui::PointerButton,
    ) -> Vec<(String, Rect)> {
        footer_frame(ctx, state, time, Vec::new());
        let (named, _) = footer_frame(ctx, state, time, Vec::new());
        for event in pointer_click(footer_button(&named, name).center(), button) {
            footer_frame(ctx, state, time, vec![event]);
        }
        *time += 1.0;
        footer_frame(ctx, state, time, Vec::new()).1
    }

    fn click_menu_row(ctx: &egui::Context, state: &mut AppState, time: &mut f64, texts: &[(String, Rect)], row: &str) {
        let at = texts.iter().rev().find_map(|(text, rect)| (text == row).then_some(rect.center()));
        let at = at.unwrap_or_else(|| panic!("no row {row:?} in {texts:?}"));
        for event in pointer_click(at, egui::PointerButton::Primary) {
            footer_frame(ctx, state, time, vec![event]);
        }
        footer_frame(ctx, state, time, Vec::new());
        assert!(!egui::Popup::is_any_open(ctx), "the menu stayed open after {row:?}");
    }

    #[test]
    fn clicking_the_host_button_lists_the_status_and_the_hosts() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.config.animate_interface = false;
        save_hosts(&mut state);
        connect(&mut state, "devbox.lan");
        let endpoint = crate::cua::redact_url_for_display(&state.daemon_url);
        let mut time = 0.0;
        for button in [egui::PointerButton::Primary, egui::PointerButton::Secondary] {
            let texts = open_host_menu(&ctx, &mut state, &mut time, "devbox.lan · Online", button);
            for expected in [
                "devbox.lan",
                endpoint.as_str(),
                "Server ID: srv_devbox",
                "Devbox",
                "Online · devbox.lan",
                "Build server in the basement",
                "relay · Unknown",
                "Connection settings",
            ] {
                assert!(texts.iter().any(|(text, _)| text == expected), "{button:?} misses {expected:?}: {texts:?}");
            }
            assert!(!texts.iter().any(|(text, _)| text == "Reconnect"), "nothing to reconnect");
            click_menu_row(&ctx, &mut state, &mut time, &texts, "Copy host ID");
        }

        let name = "devbox.lan · Online";
        let texts = open_host_menu(&ctx, &mut state, &mut time, name, egui::PointerButton::Primary);
        click_menu_row(&ctx, &mut state, &mut time, &texts, "Connection settings");
        assert_eq!(state.active_view, ActiveView::Settings);
        state.active_view = ActiveView::Conversation;

        let texts = open_host_menu(&ctx, &mut state, &mut time, name, egui::PointerButton::Primary);
        click_menu_row(&ctx, &mut state, &mut time, &texts, "Build server in the basement");
        assert_eq!(state.daemon_url, "ws://basement.test:6767/ws");
    }

    #[test]
    fn the_host_menu_leads_to_adding_sharing_and_repairing_hosts() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.config.animate_interface = false;
        state.config.settings_level = crate::config::SettingsLevel::Simple;
        save_hosts(&mut state);
        state.config.hosts.push(SavedHost {
            id: "srv_b".into(),
            label: "Studio".into(),
            ws_url: "wss://relay.test:443/ws?serverId=srv_b&role=client&v=2".into(),
            is_relay: true,
            ..Default::default()
        });
        connect(&mut state, "devbox.lan");
        let url = state.daemon_url.clone();
        let mut time = 0.0;
        for row in ["Add host…", "Access from anywhere…", "Studio"] {
            state.active_view = ActiveView::Conversation;
            let name = "devbox.lan · Online";
            let texts = open_host_menu(&ctx, &mut state, &mut time, name, egui::PointerButton::Primary);
            assert!(texts.iter().any(|(text, _)| text == "Needs pairing link"), "{texts:?}");
            click_menu_row(&ctx, &mut state, &mut time, &texts, row);
            assert_eq!(state.active_view, ActiveView::Settings, "{row}");
            let texts = footer_frame(&ctx, &mut state, &mut time, Vec::new()).1;
            assert!(texts.iter().any(|(text, _)| text.contains("pairing link")), "{row}: {texts:?}");
        }
        assert_eq!(state.lan.repair_host.as_deref(), Some("srv_b"));
        assert_eq!(state.daemon_url, url, "a host without its key is not connected to");
    }

    #[test]
    fn an_offline_host_menu_shows_the_reason_and_reconnects() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.config.animate_interface = false;
        save_hosts(&mut state);
        state.connection = ConnectionState::Disconnected("Connection refused".into());
        let mut time = 0.0;
        let texts = open_host_menu(&ctx, &mut state, &mut time, "Devbox · Offline", egui::PointerButton::Primary);
        for expected in ["Connection refused", "Server ID: srv_devbox", "Copy host ID"] {
            assert!(texts.iter().any(|(text, _)| text == expected), "misses {expected:?}: {texts:?}");
        }
        click_menu_row(&ctx, &mut state, &mut time, &texts, "Reconnect");
        assert!(matches!(state.connection, ConnectionState::Connecting(_)));
    }

    #[test]
    fn the_host_menu_hides_the_key_of_a_relay() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.config.animate_interface = false;
        state.daemon_url = "relay://relay.test:443/srv_a?ssl=true&key=topsecret".into();
        state.config.hosts = vec![SavedHost {
            label: "Remote".into(),
            ws_url: "ws://remote.test:6767/ws".into(),
            relay_url: Some(state.daemon_url.clone()),
            ..Default::default()
        }];
        state.connection = ConnectionState::Disconnected("Timed out".into());
        let mut time = 0.0;
        let texts = open_host_menu(&ctx, &mut state, &mut time, "Remote · Offline", egui::PointerButton::Primary);
        assert!(texts.iter().any(|(text, _)| text == "relay://relay.test:443/srv_a"), "{texts:?}");
        assert!(!texts.iter().any(|(text, _)| text.contains("topsecret")), "{texts:?}");
    }

    #[test]
    fn the_host_menu_is_as_wide_as_its_rows() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        save_hosts(&mut state);
        let mut cut = Vec::new();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let p = state.palette;
                let id = egui::Id::unique("host_button");
                egui::Popup::open_id(ui.ctx(), footer::host_popup_id(id));
                footer::show_host_button(ui, &mut state, &p, Pos2::new(20.0, 700.0), id);
            });
            out.textures_delta.clear();
            cut = out.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text().starts_with("Build") || text.galley.text().starts_with("relay") => {
                    Some((text.galley.text().to_owned(), text.galley.elided))
                }
                _ => None,
            }).collect();
        }
        assert_eq!(cut, [("relay · Unknown".to_owned(), false), ("Build server in the basement".to_owned(), false)]);
    }

    #[test]
    fn the_dot_of_the_host_button_follows_the_connection_in_every_theme() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let url = state.daemon_url.clone();
        for theme in crate::theme::ThemeKind::ALL {
            let p = Palette::for_theme(theme);
            state.palette = p;
            let offline = || ConnectionState::Disconnected("Connection refused".into());
            for (connection, reconnecting, color) in [
                (ConnectionState::Connected(Default::default()), false, p.dot_success),
                (ConnectionState::Connecting(url.clone()), false, p.dot_warning),
                (offline(), true, p.dot_warning),
                (offline(), false, p.dot_danger),
            ] {
                state.connection = connection;
                state.reconnecting = reconnecting;
                let center = Pos2::new(40.0, 40.0);
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                    footer::show_host_button(ui, &mut state, &p, center, egui::Id::unique("host_button"));
                });
                out.textures_delta.clear();
                let button = Rect::from_center_size(center, Vec2::splat(24.0));
                let dot = out.shapes.iter().rev().find_map(|shape| match &shape.shape {
                    egui::Shape::Circle(circle) if button.contains_rect(circle.visual_bounding_rect()) => Some(circle.fill),
                    _ => None,
                });
                assert_eq!(dot, Some(color), "{theme:?}, {}", connection_status(&state));
            }
        }
    }

    #[test]
    fn the_footer_is_tight_and_its_buttons_stay_apart_at_every_width() {
        use crate::theme::ThemeKind;
        assert_eq!(footer_height(false), 48.0);
        assert_eq!(footer_height(true), 48.0 + ui_row(26.0));
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.config.animate_interface = false;
        connect(&mut state, "devbox.lan");
        state.config.clipboard_sync.enabled = true;
        let mut time = 0.0;
        let themes = [
            ThemeKind::PaseoDark,
            ThemeKind::Windows2000,
            ThemeKind::MacOs9,
            ThemeKind::NextStep,
            ThemeKind::WinXp,
        ];
        for (theme, width) in themes.into_iter().flat_map(|theme| [220.0, 232.0, 280.0, 440.0, 580.0].map(|width| (theme, width))) {
            state.palette = Palette::for_theme(theme);
            ctx.data_mut(|data| data.clear());
            state.left_sidebar_width = width;
            footer_frame(&ctx, &mut state, &mut time, Vec::new());
            let (named, texts) = footer_frame(&ctx, &mut state, &mut time, Vec::new());
            assert!((state.left_sidebar_width - width).abs() <= 2.0, "{width} became {}", state.left_sidebar_width);
            let buttons = [
                "devbox.lan · Online", "Notifications", "Clipboard sync", "Zen Mode", "Vibe Mode", "YOLO mode",
                "Restart", "Refresh", "Theme", "Settings", "Help and diagnostics",
            ]
            .map(|name| (name, footer_button(&named, name)));
            for (index, (name, rect)) in buttons.iter().enumerate() {
                assert!(rect.left() >= 0.0 && rect.right() <= width, "{name} leaves the sidebar: {rect:?}");
                for (other, beside) in &buttons[index + 1..] {
                    assert!(!rect.shrink(0.5).intersects(beside.shrink(0.5)), "{theme:?} {width}: {name} {rect:?} on {other} {beside:?}");
                }
            }
            let host = buttons[0].1;
            let help = buttons[10].1;
            let online = texts.iter().find_map(|(text, rect)| {
                (text == "Online" && rect.top() > 700.0 && rect.left() < width).then_some(*rect)
            });
            let online = online.expect("connection status");
            for (name, rect) in &buttons {
                assert!(!online.intersects(*rect), "{theme:?} {width}: the status is on {name}");
            }
            let one_row = width > 320.0 + ui_row(185.0);
            assert_eq!((host.center().y - help.center().y).abs() < 1.0, one_row, "{width}");
            if !one_row {
                let bell = buttons[1].1;
                let zen = buttons[3].1;
                assert_eq!(host.center().x, zen.center().x, "left column at {width}");
                assert_eq!(bell.center().x, help.center().x, "right column at {width}");
            }
            let field = ctx.read_response(filter_field(&ctx).expect("filter field")).expect("drawn").rect;
            let below = help.center().y + 22.0 - field.bottom();
            assert!(below <= footer_height(!one_row) + 14.0, "{theme:?} {width}: {below} below the filter");
            assert!(field.bottom() <= host.top(), "{theme:?} {width}: filter {field:?} on {host:?}");
        }
    }

    #[test]
    fn deleting_a_focus_set_requires_inline_confirmation() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.config.animate_interface = false;
        let name = state.add_focus_set("Backend", ["ws-1".to_owned()].into());
        state.choose_focus_set(Some(name.clone()));
        let mut time = 0.0;

        let open_focus = |state: &mut AppState, time: &mut f64| {
            let (named, _) = footer_frame(&ctx, state, time, Vec::new());
            let btn = named
                .iter()
                .find_map(|(label, rect)| (label == "Focus sets").then_some(rect.center()))
                .expect("Focus sets button");
            for event in pointer_click(btn, egui::PointerButton::Primary) {
                footer_frame(&ctx, state, time, vec![event]);
            }
            footer_frame(&ctx, state, time, Vec::new()).1
        };

        let texts = open_focus(&mut state, &mut time);
        let delete_row = texts
            .iter()
            .rev()
            .find_map(|(text, rect)| (text == "Delete this set").then_some(rect.center()))
            .expect("Delete this set row");
        for event in pointer_click(delete_row, egui::PointerButton::Primary) {
            footer_frame(&ctx, &mut state, &mut time, vec![event]);
        }
        let confirm_texts = footer_frame(&ctx, &mut state, &mut time, Vec::new()).1;
        assert!(
            state.config.focus_sets.iter().any(|s| s.name == name),
            "single click must not delete focus set immediately"
        );
        let keep_pos = confirm_texts
            .iter()
            .rev()
            .find_map(|(text, rect)| (text == "Keep").then_some(rect.center()))
            .expect("Keep confirmation button");
        assert!(
            confirm_texts.iter().any(|(text, _)| text == "Delete"),
            "Delete confirmation button should appear"
        );

        // Clicking Keep aborts deletion and restores the menu row.
        for event in pointer_click(keep_pos, egui::PointerButton::Primary) {
            footer_frame(&ctx, &mut state, &mut time, vec![event]);
        }
        let after_keep = footer_frame(&ctx, &mut state, &mut time, Vec::new()).1;
        assert!(state.config.focus_sets.iter().any(|s| s.name == name));
        let delete_row = after_keep
            .iter()
            .rev()
            .find_map(|(text, rect)| (text == "Delete this set").then_some(rect.center()))
            .expect("Delete this set row restored after Keep");

        // Confirming Delete removes the focus set and closes the popup.
        for event in pointer_click(delete_row, egui::PointerButton::Primary) {
            footer_frame(&ctx, &mut state, &mut time, vec![event]);
        }
        let confirm_texts = footer_frame(&ctx, &mut state, &mut time, Vec::new()).1;
        let confirm_delete = confirm_texts
            .iter()
            .rev()
            .find_map(|(text, rect)| (text == "Delete").then_some(rect.center()))
            .expect("Delete confirmation button");
        for event in pointer_click(confirm_delete, egui::PointerButton::Primary) {
            footer_frame(&ctx, &mut state, &mut time, vec![event]);
        }
        footer_frame(&ctx, &mut state, &mut time, Vec::new());
        assert!(
            !state.config.focus_sets.iter().any(|s| s.name == name),
            "confirmed Delete must remove focus set"
        );
        assert!(state.focus_set.is_none());
    }

    #[test]
    fn narrow_list_header_truncates_focus_set_and_count_without_overlapping_buttons() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.config.animate_interface = false;
        state.left_sidebar_width = 220.0;
        for i in 0..120 {
            let id = format!("ws-{i}");
            state.workspaces.insert(
                id.clone(),
                crate::protocol::WorkspaceDescriptor {
                    id,
                    name: format!("workspace-{i}"),
                    workspace_directory: Some(format!("/tmp/ws-{i}")),
                    ..Default::default()
                },
            );
        }
        state.rebuild_sorted_workspaces();
        let long_name = state.add_focus_set("Very Long Focus Set Name For Narrow Sidebar", ["ws-0".to_owned()].into());
        state.choose_focus_set(Some(long_name));
        let mut time = 0.0;
        footer_frame(&ctx, &mut state, &mut time, Vec::new());
        let (named, texts) = footer_frame(&ctx, &mut state, &mut time, Vec::new());
        let add_project = named
            .iter()
            .find_map(|(label, rect)| (label == "Add project").then_some(*rect))
            .expect("Add project button");
        let header_y = add_project.y_range();
        for (text, rect) in &texts {
            if rect.left() < state.left_sidebar_width && rect.y_range().intersects(header_y) {
                assert!(
                    rect.right() <= add_project.left() + 0.5,
                    "list header text {text:?} ({rect:?}) overlaps Add project button ({add_project:?})"
                );
            }
        }
    }

    #[test]
    fn footer_and_list_header_keys_invalidate_on_state_changes() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let mut tree = SidebarTree::default();
        tree.ensure_fresh(&state, false);

        let base_footer = footer_part_key(&state, true, true, true);
        state.config.zen_mode = !state.config.zen_mode;
        assert_ne!(base_footer, footer_part_key(&state, true, true, true));
        state.config.zen_mode = !state.config.zen_mode;

        state.config.set_alert_mode(AlertMode::Quiet);
        assert_ne!(base_footer, footer_part_key(&state, true, true, true));
        state.config.set_alert_mode(AlertMode::Standard);

        state.update_ready = true;
        assert_ne!(base_footer, footer_part_key(&state, true, true, true));
        state.update_ready = false;

        state.clipboard_sync.paused = true;
        assert_ne!(base_footer, footer_part_key(&state, true, true, true));
        state.clipboard_sync.paused = false;

        state.yolo_total_approved = 3;
        assert_ne!(base_footer, footer_part_key(&state, true, true, true));
        state.yolo_total_approved = 0;

        state.daemon_url = "ws://other.test:6767/ws".into();
        assert_ne!(base_footer, footer_part_key(&state, true, true, true));

        let base_header = list_header_part_key(&state, &tree, false);
        state.focus_set = Some("Core".into());
        assert_ne!(base_header, list_header_part_key(&state, &tree, false));
        state.focus_set = None;

        state.sidebar_filter = "abc".into();
        assert_ne!(base_header, list_header_part_key(&state, &tree, false));
    }

    #[test]
    fn active_tab_filter_count_is_readable_in_every_theme() {
        use crate::theme::{ThemeKind, contrast};
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.filter_open_tabs = true;
        state.sidebar_filter = "run".into();
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            state.palette = p;
            let classic_selected = p.classic_controls() || p.high_contrast;
            let bg = if classic_selected {
                p.surface_sidebar_selected
            } else {
                p.surface_sidebar.blend(p.accent_bright.gamma_multiply(0.13))
            };
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.set_width(200.0);
                show_tab_filter(ui, &mut state, &p);
            });
            out.textures_delta.clear();
            let color = out
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text().contains('/') => {
                        let own = text.galley.job.sections[0].format.color;
                        Some(if own == egui::Color32::PLACEHOLDER { text.fallback_color } else { own })
                    }
                    _ => None,
                })
                .expect("tab filter count text");
            let ratio = contrast(color, bg);
            assert!(ratio >= p.least_contrast(), "{kind:?}: {color:?} on {bg:?} ratio {ratio}");
        }
    }

    #[test]
    fn tool_group_header_toggles_with_arrow_keys_when_focused() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let key = ToolCategory::Work.fold_key();
        crate::session::remember_flag(key, false);
        let mut run = |events: Vec<egui::Event>, focus: bool| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 120.0))),
                events,
                ..Default::default()
            };
            let mut action = None;
            let mut out = ctx.run_ui(input, |ui| {
                ui.push_id("test_tool_group", |ui| {
                    if focus {
                        let id = ui.make_persistent_id(key);
                        ui.memory_mut(|m| m.request_focus(id));
                    }
                    let mut groups = ToolGroups::default();
                    groups.show(ui, &state.palette, ToolCategory::Work, &mut action);
                });
            });
            out.textures_delta.clear();
            if let Some(a) = action {
                apply_tool_menu_action(&ctx, &mut state, a);
            }
        };
        run(Vec::new(), true);
        assert!(!crate::session::recall::<bool>(key).unwrap_or(false));
        run(crate::ui::tests::key_press(egui::Key::ArrowLeft), false);
        assert!(crate::session::recall::<bool>(key).unwrap_or(false), "ArrowLeft collapses focused tool group");
        run(crate::ui::tests::key_press(egui::Key::ArrowRight), false);
        assert!(!crate::session::recall::<bool>(key).unwrap_or(false), "ArrowRight expands focused tool group");
    }

    #[test]
    fn disconnected_empty_sidebar_shows_error_reason_and_reconnect_button() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.config.animate_interface = false;
        state.agents.clear();
        state.workspaces.clear();
        state.listed_agent_ids.clear();
        state.sorted_workspace_ids.clear();
        state.sidebar_tree.mark_dirty();
        state.reconnecting = false;
        state.connection = ConnectionState::Disconnected("Connection refused".into());
        let mut time = 0.0;
        let texts = sidebar_menu_frame(&ctx, &mut state, &mut time, 800.0, Vec::new());
        assert!(texts.iter().any(|(text, _)| text == "Not connected"), "{texts:?}");
        assert!(texts.iter().any(|(text, _)| text == "Connection refused"), "{texts:?}");
        assert!(texts.iter().any(|(text, _)| text == "Reconnect"), "{texts:?}");
    }

    #[test]
    fn choosing_and_clearing_focus_sets_rebuilds_the_sidebar_tree_immediately() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.config.animate_interface = false;
        state.config.sidebar_show_agents = false;
        for (id, name) in [("ws-a", "Alpha"), ("ws-b", "Beta")] {
            state.workspaces.insert(
                id.into(),
                crate::protocol::WorkspaceDescriptor {
                    id: id.into(),
                    name: name.into(),
                    title: Some(name.into()),
                    workspace_directory: Some(format!("/tmp/{id}")),
                    ..Default::default()
                },
            );
        }
        state.rebuild_sorted_workspaces();
        state.add_focus_set("OnlyAlpha", ["ws-a".to_owned()].into());
        state.add_focus_set("EmptySet", ["ws-missing".to_owned()].into());
        let mut time = 0.0;

        let open_focus = |state: &mut AppState, time: &mut f64| {
            let (named, _) = footer_frame(&ctx, state, time, Vec::new());
            let btn = named
                .iter()
                .find_map(|(label, rect)| (label == "Focus sets").then_some(rect.center()))
                .expect("Focus sets button");
            for event in pointer_click(btn, egui::PointerButton::Primary) {
                footer_frame(&ctx, state, time, vec![event]);
            }
            footer_frame(&ctx, state, time, Vec::new()).1
        };

        // Pick OnlyAlpha -> Beta must disappear immediately on the next frame.
        let menu_texts = open_focus(&mut state, &mut time);
        click_menu_row(&ctx, &mut state, &mut time, &menu_texts, "OnlyAlpha");
        let (_, texts) = footer_frame(&ctx, &mut state, &mut time, Vec::new());
        assert!(texts.iter().any(|(t, r)| t == "Alpha" && r.left() < 260.0), "{texts:?}");
        assert!(!texts.iter().any(|(t, r)| t == "Beta" && r.left() < 260.0), "{texts:?}");

        // Pick EmptySet -> empty state appears, clicking "Show all workspaces" restores both.
        let menu_texts = open_focus(&mut state, &mut time);
        click_menu_row(&ctx, &mut state, &mut time, &menu_texts, "EmptySet");
        let (_, texts) = footer_frame(&ctx, &mut state, &mut time, Vec::new());
        let show_all = texts
            .iter()
            .find_map(|(t, r)| (t == "Show all workspaces").then_some(r.center()))
            .expect("Show all workspaces button");
        for event in pointer_click(show_all, egui::PointerButton::Primary) {
            footer_frame(&ctx, &mut state, &mut time, vec![event]);
        }
        let (_, texts) = footer_frame(&ctx, &mut state, &mut time, Vec::new());
        assert!(texts.iter().any(|(t, r)| t == "Alpha" && r.left() < 260.0), "{texts:?}");
        assert!(texts.iter().any(|(t, r)| t == "Beta" && r.left() < 260.0), "{texts:?}");
    }

    #[test]
    fn attention_row_is_not_selected_when_another_view_is_open() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.selected_agent_id = Some("agent-0".into());
        state.active_view = ActiveView::Settings;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let pill = Pill::new(ui, egui::Id::unique("inbox_view_check"));
            attention_row(ui, &state, &pill, &mut ListActions::default(), "agent-0", AgentStatus::Running);
            assert!(pill.place().is_none(), "attention row must not claim selection pill outside Conversation view");
        });
        out.textures_delta.clear();
        let update = out.platform_output.accesskit_update.expect("accesskit update");
        let row_selected = update.nodes.iter().any(|(_, node)| {
            node.label().is_some_and(|l| l.contains("Running task"))
                && node.is_selected() == Some(true)
        });
        assert!(!row_selected, "attention row must not report selected when Settings is active");
    }

    #[test]
    fn pinned_manager_row_handles_rate_limited_and_preserves_contrast_in_every_theme() {
        use crate::theme::{ThemeKind, contrast};
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.manager.agent_id = Some("agent-0".into());
        let agent = state.agents.get_mut("agent-0").expect("seed agent");
        agent.snapshot.status = "rate_limited".into();
        agent.snapshot.last_error = Some("429".into());

        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            state.palette = p;
            state.selected_agent_id = None;
            let under = if !p.classic_controls() && !p.high_contrast {
                p.surface_sidebar.blend(p.accent_bright.gamma_multiply(0.08))
            } else {
                p.surface_sidebar
            };
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.set_width(240.0);
                show_pinned_manager_row(ui, &state, &p, None, ROW_INSET_X);
            });
            out.textures_delta.clear();
            let color = out
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == "Limited" => {
                        let own = text.galley.job.sections[0].format.color;
                        Some(if own == egui::Color32::PLACEHOLDER { text.fallback_color } else { own })
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing Limited badge in {kind:?}"));
            let ratio = contrast(color, under);
            assert!(ratio >= p.least_contrast(), "{kind:?}: {color:?} on {under:?} ratio {ratio}");
        }
    }

    #[test]
    fn classic_host_button_does_not_paint_selection_rim_when_menu_is_open() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let p = Palette::for_theme(crate::theme::ThemeKind::Windows2000);
        state.palette = p;
        let center = Pos2::new(40.0, 200.0);
        let id = egui::Id::unique("win2k_host_btn");
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::Popup::open_id(ui.ctx(), footer::host_popup_id(id));
            footer::show_host_button(ui, &mut state, &p, center, id);
        });
        out.textures_delta.clear();
        let button = Rect::from_center_size(center, Vec2::splat(24.0));
        let has_selection_rim = out.shapes.iter().any(|shape| match &shape.shape {
            egui::Shape::Circle(circle) => {
                button.contains_rect(circle.visual_bounding_rect())
                    && circle.fill == crate::win2k::SELECTION
            }
            _ => false,
        });
        assert!(!has_selection_rim, "Win2K host button dot rim must not use dark selection blue");
    }

    #[test]
    fn comfortable_density_hover_buttons_do_not_overlap_meta_text() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.config.animate_interface = false;
        state.config.density = DensityPreset::Comfortable;
        state.config.sidebar_show_agents = false;
        state.left_sidebar_width = 230.0;
        let ws = crate::protocol::WorkspaceDescriptor {
            id: "ws-comfy".into(),
            name: "Comfy workspace".into(),
            title: Some("Comfy workspace".into()),
            branch: Some("feat/extremely-long-branch-name-that-would-collide".into()),
            workspace_directory: Some("/tmp/comfy".into()),
            ..Default::default()
        };
        state.workspaces.insert("ws-comfy".into(), ws);
        state.rebuild_sorted_workspaces();
        let mut time = 0.0;
        let (_, texts) = footer_frame(&ctx, &mut state, &mut time, Vec::new());
        let row_pos = texts
            .iter()
            .find_map(|(t, r)| (t == "Comfy workspace" && r.left() < 230.0).then_some(r.center()))
            .expect("Comfy workspace row");
        footer_frame(&ctx, &mut state, &mut time, vec![egui::Event::PointerMoved(row_pos)]);
        let (named, texts) = footer_frame(&ctx, &mut state, &mut time, Vec::new());
        let new_agent_btn = named
            .iter()
            .find_map(|(label, rect)| (label == "New agent in workspace").then_some(*rect))
            .expect("hover action button on workspace row");
        let meta_rect = texts
            .iter()
            .find_map(|(t, r)| {
                (t.contains("feat/extremely") && r.left() < 230.0).then_some(*r)
            })
            .expect("second-line meta text");
        assert!(
            meta_rect.right() <= new_agent_btn.left() + 0.5,
            "meta text {meta_rect:?} overlaps hover button {new_agent_btn:?}"
        );
    }

    #[test]
    fn yolo_footer_tooltip_uses_ceiling_minutes_without_off_by_one() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.config.animate_interface = false;
        state.frame_now_secs = 1000;
        state.yolo_mode = true;
        state.yolo_until = Some(1900); // exact 15 minutes
        let mut time = 0.0;
        let (named, _) = footer_frame(&ctx, &mut state, &mut time, Vec::new());
        let yolo_label = named
            .iter()
            .find_map(|(label, rect)| (rect.top() > 700.0 && label.starts_with("YOLO mode")).then_some(label.as_str()))
            .expect("YOLO footer button");
        assert!(
            yolo_label.contains("15 more min"),
            "900s timer should report 15 more min, got {yolo_label:?}"
        );
    }
}
