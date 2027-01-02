//! Drag-and-drop state and overlays for reordering tabs and dropping tabs or panes into split view.

use crate::icons::Icon;
use crate::motion;
use crate::protocol::AgentStatus;
use crate::state::{ActiveView, AppState};
use crate::tabs_layout::{PaneContent, SplitDropZone, SplitLayout, TabGroupsState};
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::widgets::{cached_no_wrap_galley, paint_icon_at, paint_status_indicator, paint_truncated_text};
use egui::emath::GuiRounding as _;
use egui::{Color32, CornerRadius, CursorIcon, Id, Key, LayerId, Order, Pos2, Rect, Stroke, StrokeKind, Vec2};
use fastframe_fonts::Weight;

/// Minimum pointer travel in logical pixels before a press turns into a drag.
const DRAG_THRESHOLD: f32 = 5.0;
/// Vertical leeway above the tab bar before a drag leaves the strip for split view.
const BAR_TOP_SLACK: f32 = 28.0;
/// Vertical leeway below the tab bar before a drag tears off into split view.
const BAR_BOTTOM_SLACK: f32 = 24.0;
/// Horizontal leeway around a vertical tab strip before a drag tears off into split view.
const RAIL_SIDE_SLACK: f32 = 24.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DragSource {
    Tab {
        id: String,
    },
    Content {
        content: PaneContent,
    },
    Group {
        group_id: String,
    },
    SplitPane {
        pane_id: u64,
        content: Option<PaneContent>,
    },
}

impl Default for DragSource {
    fn default() -> Self {
        Self::Tab { id: String::new() }
    }
}

#[derive(Clone, Debug, Default)]
struct DragSnapshot {
    workspace_id: Option<String>,
    tab_order: Option<Vec<String>>,
    open_tabs: Vec<String>,
    tab_groups: TabGroupsState,
    active_view: ActiveView,
    selected: Option<String>,
    selected_terminal: Option<String>,
    selected_browser: Option<String>,
    split_layout: Option<SplitLayout>,
}

impl DragSnapshot {
    fn capture(state: &AppState) -> Self {
        let workspace_id = state.selected_workspace_id.clone();
        let tab_order = workspace_id
            .as_deref()
            .and_then(|ws| state.tab_order.get(ws).cloned());
        Self {
            workspace_id,
            tab_order,
            open_tabs: state.open_tabs.clone(),
            tab_groups: state.tab_groups.clone(),
            active_view: state.active_view,
            selected: state.selected_agent_id.clone(),
            selected_terminal: state.terminal_tabs.selected.clone(),
            selected_browser: state.browser.selected_tab_id.clone(),
            split_layout: state.split_layout.clone(),
        }
    }

    /// Shows the page (conversation, terminal, or browser) that the press on the tab replaced,
    /// so that the dragged tab can be dropped beside it.
    fn restore_page(&self, state: &mut AppState) {
        state.split_layout.clone_from(&self.split_layout);
        match self.active_view {
            ActiveView::Terminal => {
                if let Some(tid) = &self.selected_terminal {
                    state.terminal_tabs.selected = Some(tid.clone());
                }
                state.active_view = ActiveView::Terminal;
            }
            ActiveView::Browser => {
                if let Some(bid) = &self.selected_browser {
                    state.browser.selected_tab_id = Some(bid.clone());
                }
                state.active_view = ActiveView::Browser;
            }
            ActiveView::Cua => {
                state.active_view = ActiveView::Cua;
            }
            ActiveView::Conversation => {
                let shown = self.selected.clone().filter(|id| state.agents.contains_key(id));
                if let Some(id) = shown.filter(|id| state.selected_agent_id.as_ref() != Some(id)) {
                    state.select_agent(id);
                }
                state.active_view = ActiveView::Conversation;
            }
            other => {
                state.active_view = other;
            }
        }
    }

    fn restore(&self, state: &mut AppState) {
        if let Some(ws) = &self.workspace_id {
            match &self.tab_order {
                Some(order) => {
                    state.tab_order.insert(ws.clone(), order.clone());
                }
                None => {
                    state.tab_order.remove(ws);
                }
            }
        } else {
            state.open_tabs = self.open_tabs.clone();
        }
        state.tab_groups = self.tab_groups.clone();
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplitDropTarget {
    pub pane_id: Option<u64>,
    pub pane_rect: Rect,
    pub zone: SplitDropZone,
}

#[derive(Clone, Debug)]
pub struct TabBarDrag {
    pub source: DragSource,
    pub pointer_x: f32,
    pub grab_offset_x: f32,
}

#[derive(Clone, Debug)]
pub struct VerticalTabDrag {
    pub source: DragSource,
    pub pointer_y: f32,
    pub grab_offset_y: f32,
}

#[derive(Clone, Debug, Default)]
struct DragState {
    source: DragSource,
    origin: Pos2,
    last_pointer: Pos2,
    grab_offset: Vec2,
    active: bool,
    in_tab_bar: bool,
    snapshot: std::sync::Arc<DragSnapshot>,
    reordered_in_bar: bool,
    hovered_collapsed_group: Option<String>,
    drop_target: Option<SplitDropTarget>,
}

fn state_id() -> Id {
    Id::unique("hexu_ui_tab_drag_state")
}

/// Starts tracking a potential tab drag on primary press.
pub fn begin_tab_press(
    ctx: &egui::Context,
    state: &AppState,
    tab_id: String,
    origin: Pos2,
    grab_offset: Vec2,
) {
    begin_press(
        ctx,
        state,
        DragSource::Tab { id: tab_id },
        origin,
        grab_offset,
        true,
    );
}

/// Starts tracking a potential tab-group chip drag on primary press.
pub fn begin_group_press(
    ctx: &egui::Context,
    state: &AppState,
    group_id: String,
    origin: Pos2,
    grab_offset: Vec2,
) {
    begin_press(
        ctx,
        state,
        DragSource::Group { group_id },
        origin,
        grab_offset,
        true,
    );
}

/// Starts tracking a potential Terminal, Browser, or CUA tab drag on primary press.
pub fn begin_content_press(
    ctx: &egui::Context,
    state: &AppState,
    content: PaneContent,
    origin: Pos2,
    grab_offset: Vec2,
) {
    begin_press(
        ctx,
        state,
        DragSource::Content { content },
        origin,
        grab_offset,
        false,
    );
}

/// Starts tracking a potential split-pane header drag on primary press.
pub fn begin_pane_press(
    ctx: &egui::Context,
    state: &AppState,
    pane_id: u64,
    content: Option<PaneContent>,
    origin: Pos2,
    grab_offset_x: f32,
) {
    begin_press(
        ctx,
        state,
        DragSource::SplitPane { pane_id, content },
        origin,
        Vec2::new(grab_offset_x, 0.0),
        false,
    );
}

fn begin_press(
    ctx: &egui::Context,
    state: &AppState,
    source: DragSource,
    origin: Pos2,
    grab_offset: Vec2,
    in_tab_bar: bool,
) {
    let existing = ctx.data(|d| d.get_temp::<DragState>(state_id()));
    // Keep the initial pass-0 snapshot when a view switch triggers an egui discard pass.
    if existing.is_some_and(|d| d.active || (d.source == source && d.origin == origin)) {
        return;
    }
    ctx.data_mut(|d| {
        d.insert_temp(
            state_id(),
            DragState {
                source,
                origin,
                last_pointer: origin,
                grab_offset,
                active: false,
                in_tab_bar,
                snapshot: std::sync::Arc::new(DragSnapshot::capture(state)),
                reordered_in_bar: false,
                hovered_collapsed_group: None,
                drop_target: None,
            },
        );
    });
}

/// Updates active drag state at the start of each UI frame (threshold check, Escape cancel).
pub fn begin_frame(ctx: &egui::Context, state: &mut AppState) {
    let Some(mut drag) = ctx.data(|d| d.get_temp::<DragState>(state_id())) else {
        return;
    };
    let escape = if drag.active {
        ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
    } else {
        false
    };
    if escape {
        if drag.reordered_in_bar {
            drag.snapshot.restore(state);
        }
        ctx.data_mut(|d| d.remove_temp::<DragState>(state_id()));
        ctx.request_repaint();
        return;
    }
    let (primary_down, pointer_pos) = ctx.input(|i| {
        (
            i.pointer.primary_down(),
            i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()),
        )
    });
    if let Some(pos) = pointer_pos {
        drag.last_pointer = pos;
    }
    if !drag.active {
        if (drag.last_pointer - drag.origin).length() >= DRAG_THRESHOLD {
            drag.active = true;
        } else if !primary_down {
            ctx.data_mut(|d| d.remove_temp::<DragState>(state_id()));
            return;
        }
    }
    drag.drop_target = None;
    drag.hovered_collapsed_group = None;
    if drag.active {
        crate::render_cache::mark_dynamic_animation();
        ctx.set_cursor_icon(CursorIcon::Grabbing);
    }
    ctx.data_mut(|d| d.insert_temp(state_id(), drag));
}

/// Returns whether any tab, group, or pane drag is currently active.
pub fn is_active(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<DragState>(state_id()).is_some_and(|s| s.active))
}

/// Returns whether a potential or active tab, group, or pane drag is currently tracked.
pub fn is_tracking(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<DragState>(state_id()).is_some())
}

/// Returns the pane ID currently being dragged, if any.
pub fn dragged_pane(ctx: &egui::Context) -> Option<u64> {
    ctx.data(|d| {
        d.get_temp::<DragState>(state_id()).and_then(|s| {
            s.active.then_some(()).and_then(|()| match s.source {
                DragSource::SplitPane { pane_id, .. } => Some(pane_id),
                _ => None,
            })
        })
    })
}

/// The active drag while it is inside the tab bar, for horizontal reordering. A tab or group that
/// leaves the bar vertically gets its order from before the drag back, so that tearing it off into
/// a split pane never scrambles the strip.
pub fn tab_bar_drag(ctx: &egui::Context, state: &mut AppState, bar: Rect) -> Option<TabBarDrag> {
    let mut drag = ctx.data(|d| d.get_temp::<DragState>(state_id()))?;
    if !drag.active || matches!(drag.source, DragSource::SplitPane { .. } | DragSource::Content { .. }) {
        return None;
    }
    let y = drag.last_pointer.y;
    let in_band = y >= bar.top() - BAR_TOP_SLACK && y <= bar.bottom() + BAR_BOTTOM_SLACK;
    if in_band {
        drag.in_tab_bar = true;
        let info = TabBarDrag {
            source: drag.source.clone(),
            pointer_x: drag.last_pointer.x,
            grab_offset_x: drag.grab_offset.x,
        };
        ctx.data_mut(|d| d.insert_temp(state_id(), drag));
        Some(info)
    } else {
        if drag.in_tab_bar {
            drag.in_tab_bar = false;
            if drag.reordered_in_bar {
                drag.snapshot.restore(state);
                drag.reordered_in_bar = false;
            }
            drag.snapshot.restore_page(state);
            ctx.data_mut(|d| d.insert_temp(state_id(), drag));
        }
        None
    }
}

/// The active drag while it is inside the vertical tab strip on the left, for vertical reordering.
/// Pulling it out sideways restores the order from before the drag and enables the split-view drop.
pub fn vertical_tab_bar_drag(
    ctx: &egui::Context,
    state: &mut AppState,
    rail: Rect,
) -> Option<VerticalTabDrag> {
    let mut drag = ctx.data(|d| d.get_temp::<DragState>(state_id()))?;
    if !drag.active || matches!(drag.source, DragSource::SplitPane { .. } | DragSource::Content { .. }) {
        return None;
    }
    let x = drag.last_pointer.x;
    let in_band = x >= rail.left() - RAIL_SIDE_SLACK && x <= rail.right() + RAIL_SIDE_SLACK;
    if in_band {
        drag.in_tab_bar = true;
        let info = VerticalTabDrag {
            source: drag.source.clone(),
            pointer_y: drag.last_pointer.y,
            grab_offset_y: drag.grab_offset.y,
        };
        ctx.data_mut(|d| d.insert_temp(state_id(), drag));
        Some(info)
    } else {
        if drag.in_tab_bar {
            drag.in_tab_bar = false;
            if drag.reordered_in_bar {
                drag.snapshot.restore(state);
                drag.reordered_in_bar = false;
            }
            drag.snapshot.restore_page(state);
            ctx.data_mut(|d| d.insert_temp(state_id(), drag));
        }
        None
    }
}

/// Notes that the active drag mutated tab order inside the tab bar.
pub fn mark_reordered_in_bar(ctx: &egui::Context) {
    ctx.data_mut(|d| {
        if let Some(mut drag) = d.get_temp::<DragState>(state_id()) {
            drag.reordered_in_bar = true;
            d.insert_temp(state_id(), drag);
        }
    });
}

/// Records a collapsed group chip hovered during a tab-bar drag (to add the tab on release).
pub fn set_hovered_collapsed_group(ctx: &egui::Context, group_id: Option<String>) {
    ctx.data_mut(|d| {
        if let Some(mut drag) = d.get_temp::<DragState>(state_id()) {
            drag.hovered_collapsed_group = group_id;
            d.insert_temp(state_id(), drag);
        }
    });
}

/// Registers a candidate split-view drop area (`pane_id == None` for the single-pane view).
pub fn register_drop_zone(ctx: &egui::Context, pane_id: Option<u64>, pane_rect: Rect) {
    let Some(mut drag) = ctx.data(|d| d.get_temp::<DragState>(state_id())) else {
        return;
    };
    if !drag.active
        || (drag.in_tab_bar
            && !matches!(drag.source, DragSource::SplitPane { .. } | DragSource::Content { .. }))
    {
        return;
    }
    if let DragSource::SplitPane { pane_id: src, .. } = drag.source
        && pane_id == Some(src)
    {
        return;
    }
    if let Some(zone) = SplitDropZone::from_rect_and_pos(pane_rect, drag.last_pointer) {
        drag.drop_target = Some(SplitDropTarget {
            pane_id,
            pane_rect,
            zone,
        });
        ctx.data_mut(|d| d.insert_temp(state_id(), drag));
    }
}

/// Paints active split drop overlays and floating drag ghost, and commits the drop on release.
pub fn finish_frame(ctx: &egui::Context, state: &mut AppState) {
    let Some(drag) = ctx.data(|d| d.get_temp::<DragState>(state_id())) else {
        return;
    };
    if !drag.active {
        return;
    }

    let p = state.palette;
    if let Some(target) = drag.drop_target {
        paint_drop_preview(ctx, &p, &drag.source, target, state.is_split_visible());
    }
    if !drag.in_tab_bar
        || matches!(drag.source, DragSource::SplitPane { .. } | DragSource::Content { .. })
    {
        paint_drag_ghost(ctx, state, &p, &drag.source, drag.last_pointer);
    }

    let primary_down = ctx.input(|i| i.pointer.primary_down());
    if !primary_down {
        ctx.data_mut(|d| d.remove_temp::<DragState>(state_id()));
        if drag.in_tab_bar {
            if let (DragSource::Tab { id }, Some(gid)) =
                (&drag.source, &drag.hovered_collapsed_group)
            {
                state.add_tab_to_group(id, gid);
            }
        } else if let Some(target) = drag.drop_target {
            match drag.source {
                DragSource::Tab { id } => {
                    state.drop_tab_into_split(id, target.pane_id, target.zone);
                }
                DragSource::Content { content } => {
                    state.drop_content_into_split(content, target.pane_id, target.zone);
                }
                DragSource::Group { group_id } => {
                    state.drop_group_into_split(&group_id, target.pane_id, target.zone);
                }
                DragSource::SplitPane { pane_id, .. } => {
                    if let Some(target_pane) = target.pane_id {
                        state.drop_pane_into_split(pane_id, target_pane, target.zone);
                    }
                }
            }
        }
        ctx.request_repaint();
    }
}

fn paint_drop_preview(
    ctx: &egui::Context,
    p: &Palette,
    source: &DragSource,
    target: SplitDropTarget,
    is_split: bool,
) {
    let raw_preview = target.zone.preview_rect(target.pane_rect).shrink(4.0);
    if raw_preview.width() < 8.0 || raw_preview.height() < 8.0 {
        return;
    }
    let zone_key = (target.pane_id.unwrap_or(0) << 4) | (target.zone as u64);
    let preview = motion::settle(Id::unique("hexu_ui_split_drop_rect"), zone_key, raw_preview);
    let layer = LayerId::new(Order::Foreground, Id::unique("hexu_ui_split_drop_preview"));
    let painter = ctx.layer_painter(layer);

    let classic = p.win2k || p.macos9 || p.nextstep;
    let preview_radius = if classic {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(8)
    };

    // Outline of the targeted pane, to tell it from the others.
    if is_split {
        painter.rect_stroke(
            target.pane_rect.shrink(2.0),
            preview_radius,
            Stroke::new(1.0, p.accent_bright.gamma_multiply(0.32)),
            StrokeKind::Inside,
        );
    }

    let fill_alpha = if p.dark { 0.17 } else { 0.13 };
    painter.rect_filled(
        preview,
        preview_radius,
        p.accent_tint(fill_alpha),
    );
    painter.rect_stroke(
        preview,
        preview_radius,
        Stroke::new(2.0, p.accent_bright.gamma_multiply(0.92)),
        StrokeKind::Inside,
    );

    let label = match (source, target.zone, is_split) {
        (DragSource::SplitPane { .. }, SplitDropZone::Left, _) => "Move left",
        (DragSource::SplitPane { .. }, SplitDropZone::Right, _) => "Move right",
        (DragSource::SplitPane { .. }, SplitDropZone::Top, _) => "Move top",
        (DragSource::SplitPane { .. }, SplitDropZone::Bottom, _) => "Move bottom",
        (_, SplitDropZone::Left, _) => "Split left",
        (_, SplitDropZone::Right, _) => "Split right",
        (_, SplitDropZone::Top, _) => "Split top",
        (_, SplitDropZone::Bottom, _) => "Split bottom",
        (DragSource::SplitPane { .. }, SplitDropZone::Center, _) => "Swap panes",
        (DragSource::Group { .. }, SplitDropZone::Center, _) => "Split group",
        (_, SplitDropZone::Center, true) => "Replace pane",
        (_, SplitDropZone::Center, false) => "Open tab",
    };

    let font = ui_font(Weight::Medium, 12.5);
    let galley = cached_no_wrap_galley(&painter, label, font.clone(), p.foreground);
    const WIRE_W: f32 = 20.0;
    const WIRE_H: f32 = 14.0;
    let pill_h = ui_row(30.0);
    let max_pill_w = preview.width() - 12.0;
    let compact_w = WIRE_W + 16.0;
    if max_pill_w < compact_w || preview.height() < pill_h + 6.0 {
        return;
    }
    let show_label = max_pill_w >= 12.0 + WIRE_W + 8.0 + 24.0 + 12.0;
    let pill_w = if show_label {
        (12.0 + WIRE_W + 8.0 + galley.size().x + 12.0).min(max_pill_w)
    } else {
        compact_w
    };
    let pill_radius = if classic {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(9)
    };
    let pill = Rect::from_center_size(preview.center(), Vec2::new(pill_w, pill_h));
    painter.add(ctx.global_style().visuals.popup_shadow.as_shape(pill, pill_radius));
    painter.rect_filled(pill, pill_radius, p.surface1);
    painter.rect_stroke(
        pill,
        pill_radius,
        Stroke::new(1.0, p.accent_bright.gamma_multiply(0.85)),
        StrokeKind::Inside,
    );
    let cy = pill.center().y;
    let wire_x = if show_label {
        pill.left() + 12.0
    } else {
        (pill.center().x - WIRE_W * 0.5).round_to_pixels(painter.pixels_per_point())
    };
    let wire = Rect::from_min_size(
        Pos2::new(wire_x, (cy - WIRE_H * 0.5).round_to_pixels(painter.pixels_per_point())),
        Vec2::new(WIRE_W, WIRE_H),
    );
    paint_zone_wireframe(&painter, p, wire, target.zone);
    if show_label {
        let text_x = wire.right() + 8.0;
        paint_truncated_text(
            &painter,
            text_x,
            cy,
            (pill.right() - 12.0 - text_x).max(0.0),
            label,
            font,
            p.foreground,
        );
    }
}

/// Paints a miniature split-layout diagram highlighting which region `zone` occupies.
fn paint_zone_wireframe(
    painter: &egui::Painter,
    p: &Palette,
    rect: Rect,
    zone: SplitDropZone,
) {
    let classic = p.win2k || p.macos9 || p.nextstep;
    let outer_radius = if classic { CornerRadius::ZERO } else { CornerRadius::same(3) };
    let inner_radius = if classic { CornerRadius::ZERO } else { CornerRadius::same(2) };
    painter.rect_filled(rect, outer_radius, p.surface0);
    painter.rect_stroke(
        rect,
        outer_radius,
        Stroke::new(1.0, p.border_accent),
        StrokeKind::Inside,
    );
    let inner = rect.shrink(2.0);
    let active = match zone {
        SplitDropZone::Left => inner.with_max_x(inner.center().x - 0.5),
        SplitDropZone::Right => inner.with_min_x(inner.center().x + 0.5),
        SplitDropZone::Top => inner.with_max_y(inner.center().y - 0.5),
        SplitDropZone::Bottom => inner.with_min_y(inner.center().y + 0.5),
        SplitDropZone::Center => inner,
    };
    painter.rect_filled(active, inner_radius, p.accent_bright);
}

fn ghost_for_content<'a>(
    state: &'a AppState,
    p: &Palette,
    content: &'a PaneContent,
) -> (String, Option<&'a str>, Option<Icon>, Option<Color32>) {
    match content {
        PaneContent::Agent { id } => {
            let title = state
                .agents
                .get(id)
                .map_or_else(|| id.clone(), |a| a.snapshot.display_title().to_owned());
            let gc = state
                .tab_groups
                .group_of(id)
                .map(|g| g.color.color(p.dark));
            (title, Some(id.as_str()), None, gc)
        }
        PaneContent::Terminal { id, .. } => (
            crate::ui::terminal::terminal_title(state, id.as_deref()),
            None,
            Some(Icon::SquareTerminal),
            None,
        ),
        PaneContent::Browser { id } => {
            let (title, _) = crate::ui::browser::browser_title(state, id.as_deref());
            (title, None, Some(Icon::Globe), None)
        }
        PaneContent::Cua { .. } => (
            crate::ui::cua::cua_pane_title(state),
            None,
            Some(Icon::Monitor),
            None,
        ),
        PaneContent::Unknown => ("Pane".to_owned(), None, Some(Icon::Columns2), None),
    }
}

fn paint_drag_ghost(
    ctx: &egui::Context,
    state: &AppState,
    p: &Palette,
    source: &DragSource,
    pointer: Pos2,
) {
    let (title, agent_id, content_icon, group_color): (
        String,
        Option<&str>,
        Option<Icon>,
        Option<Color32>,
    ) = match source {
        DragSource::Tab { id } => {
            let title = state
                .agents
                .get(id)
                .map_or_else(|| id.clone(), |a| a.snapshot.display_title().to_owned());
            let gc = state
                .tab_groups
                .group_of(id)
                .map(|g| g.color.color(p.dark));
            (title, Some(id.as_str()), None, gc)
        }
        DragSource::Content { content } => ghost_for_content(state, p, content),
        DragSource::Group { group_id } => {
            let Some(g) = state.tab_groups.get(group_id) else {
                return;
            };
            let label = if g.name.trim().is_empty() {
                format!("Group ({})", g.members.len())
            } else {
                format!("{} · {}", g.name.trim(), g.members.len())
            };
            (label, None, None, Some(g.color.color(p.dark)))
        }
        DragSource::SplitPane { content, .. } => match content {
            Some(c) => ghost_for_content(state, p, c),
            None => ("Pane".to_owned(), None, Some(Icon::Columns2), None),
        },
    };

    let layer = LayerId::new(Order::Tooltip, Id::unique("hexu_ui_tab_drag_ghost"));
    let painter = ctx.layer_painter(layer);
    let font = ui_font(Weight::Medium, 12.5);
    let screen = ctx.viewport_rect();
    let max_ghost_w = (screen.width() - 16.0).max(60.0);
    let text_w = cached_no_wrap_galley(&painter, &title, font.clone(), p.foreground)
        .size()
        .x
        .min(ui_row(180.0));
    let pill_w = (32.0 + text_w + 14.0)
        .clamp(ui_row(90.0), ui_row(226.0))
        .min(max_ghost_w);
    let pill_h = ui_row(28.0);
    let size = Vec2::new(pill_w, pill_h);
    let min_corner = screen.min + Vec2::splat(8.0);
    let max_corner = (screen.max - size - Vec2::splat(8.0)).max(min_corner);
    let rect = Rect::from_min_size((pointer + Vec2::new(12.0, 10.0)).clamp(min_corner, max_corner).round(), size);
    let radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(7)
    };
    painter.add(ctx.global_style().visuals.popup_shadow.as_shape(rect, radius));
    painter.rect_filled(rect, radius, p.surface1);
    let border = group_color.unwrap_or(p.accent_bright).gamma_multiply(0.85);
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );

    let cy = rect.center().y;
    let mark_pos = Pos2::new(rect.left() + 15.0, cy);
    if let Some(aid) = agent_id
        && let Some(entry) = state.agents.get(aid)
    {
        let status = entry.snapshot.agent_status();
        if status != AgentStatus::Idle {
            paint_status_indicator(&painter, mark_pos, status, p, state.anim_time());
        } else {
            let icon = if state.subagents.owner(aid).is_some() {
                Icon::Bot
            } else {
                Icon::for_provider(&entry.snapshot.provider)
            };
            paint_icon_at(ctx, &painter, icon, mark_pos, 14.0, p.foreground_muted);
        }
    } else if let Some(icon) = content_icon {
        paint_icon_at(ctx, &painter, icon, mark_pos, 14.0, p.foreground_muted);
    } else if let Some(color) = group_color {
        painter.circle_filled(mark_pos, 4.0, color);
    } else {
        paint_icon_at(ctx, &painter, Icon::Columns2, mark_pos, 14.0, p.foreground_muted);
    }
    paint_truncated_text(
        &painter,
        rect.left() + 28.0,
        cy,
        rect.width() - 38.0,
        &title,
        font,
        p.foreground,
    );
}

#[test]
fn drag_readers_share_the_original_order() {
    let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
    state.open_tabs = vec!["first".into(), "second".into()];
    begin_tab_press(&ctx, &state, "first".into(), Pos2::ZERO, Vec2::ZERO);
    state.open_tabs.reverse();
    let read = || ctx.data(|d| d.get_temp::<DragState>(state_id()).unwrap());
    let first = read();
    let second = read();
    assert_eq!(first.snapshot.open_tabs, ["first", "second"]);
    assert_eq!(first.snapshot.open_tabs.as_ptr(), second.snapshot.open_tabs.as_ptr());
}
