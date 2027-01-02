//! Recursive horizontal and vertical split panes for viewing agents, terminals, browser tabs, and CUA at once.

use crate::compaction;
use crate::icons::Icon;
use crate::keybindings::ShortcutAction;
use crate::protocol::AgentStatus;
use crate::state::{AppState, ConnectionState};
use crate::tabs_layout::{
    MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, PaneContent, SplitAxis, SplitNode, SplitPreset,
};
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::tab_drag;
use crate::ui::timeline::{self, TimelineOpts};
use crate::ui::widgets::{
    ButtonKind, IconButton, MENU_ROW_HEIGHT, MenuRow, TextButton, cached_no_wrap_galley,
    context_menu, hover_fill, menu_caption, menu_row, menu_separator, menu_scroll, muted,
    paint_focus_ring, paint_hairline, paint_icon, paint_meter, paint_meter_mark, paint_spinner,
    paint_status_indicator, paint_truncated_text, paint_waiting_ring, pointer_in, tooltip,
};
use egui::{
    Color32, CornerRadius, CursorIcon, Id, LayerId, Order, Pos2, Rect, Sense, Stroke,
    StrokeKind, Ui, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;

const PANE_HEADER_H: f32 = 30.0;
const DIVIDER_HIT: f32 = 8.0;
const PICKER_WIDTH: f32 = 280.0;
const NO_TAB: &str = "Select tab";
/// Magnetic snap threshold around 50% when dragging a split divider.
const SNAP_CENTER_EPS: f32 = 0.015;

enum SplitAction {
    Focus(u64),
    SplitPane(u64, SplitAxis),
    ClosePane(u64),
    ToggleMaximize(u64),
    UnsplitTo(Option<PaneContent>),
    SwapPanes(u64, u64),
    AssignContent(u64, PaneContent),
    ToggleBroadcast(String),
    BroadcastAllPanes,
    StopAgent(String),
    SetRatio(Vec<bool>, f32),
    ApplyPreset(SplitPreset),
    Equalize,
    /// Starts an agent for this empty pane.
    NewAgent(u64),
    /// Starts a terminal for this pane.
    NewTerminal(u64),
    /// Opens a browser tab for this pane.
    NewBrowser(u64),
}

/// Paints a miniature wireframe blueprint of `preset` inside `rect`.
pub fn paint_preset_blueprint(
    painter: &egui::Painter,
    rect: Rect,
    preset: SplitPreset,
    fill: Color32,
    stroke: Color32,
) {
    let gap = 2.0;
    let radius = CornerRadius::same(2);
    let draw_cell = |r: Rect| {
        painter.rect(r, radius, fill, Stroke::new(1.0, stroke), StrokeKind::Inside);
    };
    let cx = rect.center().x;
    let cy = rect.center().y;
    match preset {
        SplitPreset::SideBySide => {
            draw_cell(Rect::from_min_max(rect.min, Pos2::new(cx - gap * 0.5, rect.max.y)));
            draw_cell(Rect::from_min_max(Pos2::new(cx + gap * 0.5, rect.min.y), rect.max));
        }
        SplitPreset::Stacked => {
            draw_cell(Rect::from_min_max(rect.min, Pos2::new(rect.max.x, cy - gap * 0.5)));
            draw_cell(Rect::from_min_max(Pos2::new(rect.min.x, cy + gap * 0.5), rect.max));
        }
        SplitPreset::FocusLeft => {
            let split_x = rect.left() + (rect.width() * 0.56).round();
            draw_cell(Rect::from_min_max(rect.min, Pos2::new(split_x - gap * 0.5, rect.max.y)));
            draw_cell(Rect::from_min_max(
                Pos2::new(split_x + gap * 0.5, rect.min.y),
                Pos2::new(rect.max.x, cy - gap * 0.5),
            ));
            draw_cell(Rect::from_min_max(
                Pos2::new(split_x + gap * 0.5, cy + gap * 0.5),
                rect.max,
            ));
        }
        SplitPreset::Grid2x2 => {
            draw_cell(Rect::from_min_max(rect.min, Pos2::new(cx - gap * 0.5, cy - gap * 0.5)));
            draw_cell(Rect::from_min_max(
                Pos2::new(cx + gap * 0.5, rect.min.y),
                Pos2::new(rect.max.x, cy - gap * 0.5),
            ));
            draw_cell(Rect::from_min_max(
                Pos2::new(rect.min.x, cy + gap * 0.5),
                Pos2::new(cx - gap * 0.5, rect.max.y),
            ));
            draw_cell(Rect::from_min_max(Pos2::new(cx + gap * 0.5, cy + gap * 0.5), rect.max));
        }
    }
}

/// Renders a horizontal row of clickable visual layout preset tiles and returns the chosen preset.
pub fn show_preset_strip(ui: &mut Ui, p: &Palette, id_salt: impl egui::AsIdSalt) -> Option<SplitPreset> {
    let mut chosen = None;
    ui.push_id(id_salt, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(6.0);
            // An even width splits into equal halves on whole pixels.
            let available = ui.available_width();
            let tile_w = (((available - 18.0) * 0.125).floor() * 2.0)
                .clamp(44.0, 62.0)
                .min(available);
            let tile_radius = if p.win2k || p.macos9 || p.nextstep {
                CornerRadius::ZERO
            } else {
                CornerRadius::same(6)
            };
            for preset in SplitPreset::ALL {
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(tile_w, 34.0), Sense::click());
                let hot = resp.hovered() || resp.has_focus();
                let bg = if hot {
                    p.accent_tint(0.16)
                } else {
                    p.surface2.gamma_multiply(0.75)
                };
                let border = if hot { p.accent_bright } else { p.border };
                ui.painter().rect(
                    rect,
                    tile_radius,
                    bg,
                    Stroke::new(1.0, border),
                    StrokeKind::Inside,
                );
                paint_focus_ring(ui, p, rect, &resp);
                let inner = rect.shrink2(Vec2::new(7.0, 6.0));
                let cell_fill = if hot {
                    p.accent_tint(0.28)
                } else {
                    p.foreground_muted.gamma_multiply(0.12)
                };
                let cell_stroke = if hot { p.accent_bright } else { p.foreground_muted };
                paint_preset_blueprint(ui.painter(), inner, preset, cell_fill, cell_stroke);
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), preset.label()));
                if tooltip(resp, p, preset.label(), None).clicked() {
                    chosen = Some(preset);
                }
            }
        });
    });
    chosen
}

/// Renders the active split layout inside `ui.max_rect()`.
pub fn show_split_view(ui: &mut Ui, state: &mut AppState, opts: TimelineOpts) {
    if let Some(layout) = &mut state.split_layout {
        layout.settle_focus(state.selected_agent_id.as_deref());
    }
    let Some(layout) = state.split_layout.clone() else {
        state.sync_browser_screencasts(Vec::new());
        timeline::show_timeline(ui, state, opts);
        return;
    };
    let bounds = Rect::from_min_max(ui.max_rect().min.round(), ui.max_rect().max.round());
    let mut actions: Vec<SplitAction> = Vec::new();
    let mut visible_browsers: Vec<String> = Vec::new();
    if let Some(max_id) = layout.maximized_pane() {
        render_leaf(
            ui,
            state,
            opts,
            max_id,
            layout.content_of_pane(max_id),
            true,
            true,
            bounds,
            &mut visible_browsers,
            &mut actions,
        );
    } else {
        let mut path = Vec::new();
        render_node(
            ui,
            state,
            opts,
            &layout.root,
            layout.active_pane,
            bounds,
            &mut path,
            &mut visible_browsers,
            &mut actions,
        );
    }
    state.sync_browser_screencasts(visible_browsers);
    // The message box below belongs to all of the panes.
    if state.split_has_agent_pane() {
        paint_hairline(ui, &state.palette, bounds.with_min_y(bounds.bottom() - 1.0));
    }

    for action in actions {
        match action {
            SplitAction::Focus(pane_id) => state.focus_split_pane(pane_id),
            SplitAction::SplitPane(pane_id, axis) => state.split_pane(pane_id, axis, None),
            SplitAction::ClosePane(pane_id) => state.close_split_pane(pane_id),
            SplitAction::ToggleMaximize(pane_id) => {
                state.toggle_maximize_split_pane(Some(pane_id));
            }
            SplitAction::UnsplitTo(content) => state.unsplit_to_content(content),
            SplitAction::SwapPanes(source_pane, target_pane) => {
                state.drop_pane_into_split(
                    source_pane,
                    target_pane,
                    crate::tabs_layout::SplitDropZone::Center,
                );
            }
            SplitAction::AssignContent(pane_id, content) => {
                state.set_split_pane_content(pane_id, content);
            }
            SplitAction::ToggleBroadcast(agent_id) => {
                state.toggle_broadcast_target(&agent_id);
            }
            SplitAction::BroadcastAllPanes => {
                state.broadcast_to_split_panes();
            }
            SplitAction::StopAgent(agent_id) => {
                state.stop_agent(agent_id);
            }
            SplitAction::SetRatio(node_path, ratio) => {
                if let Some(layout) = &mut state.split_layout {
                    layout.set_ratio_at_path(&node_path, ratio);
                }
            }
            SplitAction::ApplyPreset(preset) => {
                let mut contents = state.split_visible_contents();
                let wanted = match preset {
                    SplitPreset::Grid2x2 => 4,
                    SplitPreset::FocusLeft => 3,
                    SplitPreset::SideBySide | SplitPreset::Stacked => 2,
                };
                if contents.len() < wanted {
                    for id in state.visual_workspace_tabs() {
                        let candidate = PaneContent::agent(id);
                        if !contents.contains(&candidate) {
                            contents.push(candidate);
                            if contents.len() >= wanted {
                                break;
                            }
                        }
                    }
                }
                if contents.len() < wanted {
                    let ws = state.terminal_tabs.workspace.clone();
                    for term in state.tab_terminals() {
                        let candidate = PaneContent::terminal(Some(term.id.clone()), ws.clone());
                        if !contents.contains(&candidate) {
                            contents.push(candidate);
                            if contents.len() >= wanted {
                                break;
                            }
                        }
                    }
                }
                if contents.len() < wanted {
                    let tailremote_id = state.cua.tailremote_tab_id.as_deref();
                    for tab in &state.browser.tabs {
                        if Some(tab.browser_id.as_str()) == tailremote_id {
                            continue;
                        }
                        let candidate = PaneContent::browser(Some(tab.browser_id.clone()));
                        if !contents.contains(&candidate) {
                            contents.push(candidate);
                            if contents.len() >= wanted {
                                break;
                            }
                        }
                    }
                }
                state.apply_split_preset_contents(contents, preset);
            }
            SplitAction::Equalize => state.equalize_splits(),
            SplitAction::NewAgent(pane_id) => {
                if let Some(layout) = &mut state.split_layout {
                    layout.active_pane = pane_id;
                }
                let ws = state.selected_workspace_id.clone();
                state.open_new_agent_in_workspace(ws);
            }
            SplitAction::NewTerminal(pane_id) => {
                state.create_terminal_in_pane(pane_id);
            }
            SplitAction::NewBrowser(pane_id) => {
                state.create_browser_in_pane(pane_id);
            }
        }
    }
}

struct SplitGeometry {
    first_rect: Rect,
    second_rect: Rect,
    divider_hit: Rect,
    line: [Pos2; 2],
}

fn split_geometry(rect: Rect, axis: SplitAxis, ratio: f32, gap: u8) -> SplitGeometry {
    let (min, max) = match axis {
        SplitAxis::Horizontal => (rect.left(), rect.right()),
        SplitAxis::Vertical => (rect.top(), rect.bottom()),
    };
    let span = max - min;
    let gap = f32::from(gap).min((span - 2.0).max(0.0));
    let first_end = (min + span * ratio - gap * 0.5).round().clamp(min, max - gap);
    let second_start = first_end + gap;
    let center = first_end + gap * 0.5;
    let hit_radius = DIVIDER_HIT.max(gap) * 0.5;
    let hit = center - hit_radius..=center + hit_radius;

    let (first_rect, second_rect, divider_hit, line) = match axis {
        SplitAxis::Horizontal => (
            rect.with_max_x(first_end),
            rect.with_min_x(second_start),
            Rect::from_x_y_ranges(hit, rect.y_range()),
            [Pos2::new(center, rect.top()), Pos2::new(center, rect.bottom())],
        ),
        SplitAxis::Vertical => (
            rect.with_max_y(first_end),
            rect.with_min_y(second_start),
            Rect::from_x_y_ranges(rect.x_range(), hit),
            [Pos2::new(rect.left(), center), Pos2::new(rect.right(), center)],
        ),
    };
    SplitGeometry { first_rect, second_rect, divider_hit, line }
}

#[allow(clippy::too_many_arguments)]
fn render_node(
    ui: &mut Ui,
    state: &mut AppState,
    opts: TimelineOpts,
    node: &SplitNode,
    active_pane: u64,
    rect: Rect,
    path: &mut Vec<bool>,
    visible_browsers: &mut Vec<String>,
    actions: &mut Vec<SplitAction>,
) {
    match node {
        SplitNode::Leaf { pane_id, content } => {
            render_leaf(
                ui,
                state,
                opts,
                *pane_id,
                content.as_ref(),
                *pane_id == active_pane,
                false,
                rect,
                visible_browsers,
                actions,
            );
        }
        SplitNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let p = state.palette;
            let SplitGeometry { first_rect, second_rect, divider_hit, line } =
                split_geometry(rect, *axis, *ratio, state.config.split_pane_gap);

            path.push(false);
            render_node(
                ui,
                state,
                opts,
                first,
                active_pane,
                first_rect,
                path,
                visible_browsers,
                actions,
            );
            path.pop();

            path.push(true);
            render_node(
                ui,
                state,
                opts,
                second,
                active_pane,
                second_rect,
                path,
                visible_browsers,
                actions,
            );
            path.pop();

            // Interactive resize divider with magnetic 50% detent and live ratio readout
            let div_id = ui.scope_id().with(("split_divider", path.clone()));
            let resp = ui.interact(divider_hit, div_id, Sense::click_and_drag());
            let cursor = match axis {
                SplitAxis::Horizontal => CursorIcon::ResizeHorizontal,
                SplitAxis::Vertical => CursorIcon::ResizeVertical,
            };
            let resp = resp.on_hover_cursor(cursor);
            resp.widget_info(|| {
                let label = match axis {
                    SplitAxis::Horizontal => "Resize side-by-side panes",
                    SplitAxis::Vertical => "Resize stacked panes",
                };
                WidgetInfo::slider(ui.is_enabled(), f64::from(*ratio) * 100.0, label)
            });
            let mut shown_ratio = *ratio;
            let mut snapped = false;
            if resp.double_clicked() {
                shown_ratio = 0.5;
                snapped = true;
                actions.push(SplitAction::SetRatio(path.clone(), 0.5));
            } else if resp.dragged()
                && let Some(pos) = resp.interact_pointer_pos()
            {
                let raw = match axis {
                    SplitAxis::Horizontal if rect.width() > 1.0 => {
                        (pos.x - rect.left()) / rect.width()
                    }
                    SplitAxis::Vertical if rect.height() > 1.0 => {
                        (pos.y - rect.top()) / rect.height()
                    }
                    _ => *ratio,
                };
                let next_ratio = if (raw - 0.5).abs() <= SNAP_CENTER_EPS {
                    snapped = true;
                    0.5
                } else {
                    raw.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO)
                };
                shown_ratio = next_ratio;
                if (next_ratio - *ratio).abs() > 0.001 {
                    actions.push(SplitAction::SetRatio(path.clone(), next_ratio));
                }
            } else if resp.has_focus() {
                ui.memory_mut(|mem| {
                    mem.set_focus_lock_filter(div_id, egui::EventFilter {
                        horizontal_arrows: *axis == SplitAxis::Horizontal,
                        vertical_arrows: *axis == SplitAxis::Vertical,
                        ..Default::default()
                    });
                });
                let (decrease, increase) = match axis {
                    SplitAxis::Horizontal => (egui::Key::ArrowLeft, egui::Key::ArrowRight),
                    SplitAxis::Vertical => (egui::Key::ArrowUp, egui::Key::ArrowDown),
                };
                let (reset_center, step) = ui.input(|i| {
                    let reset = i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space);
                    let delta = if i.modifiers.shift { 0.08 } else { 0.02 };
                    let step = match (i.key_pressed(decrease), i.key_pressed(increase)) {
                        (true, false) => -delta,
                        (false, true) => delta,
                        _ => 0.0,
                    };
                    (reset, step)
                });
                if reset_center {
                    actions.push(SplitAction::SetRatio(path.clone(), 0.5));
                } else if step != 0.0 {
                    let next_ratio = (*ratio + step).clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO);
                    actions.push(SplitAction::SetRatio(path.clone(), next_ratio));
                }
            }
            let focused = resp.has_focus();
            let active_div = resp.dragged() || resp.hovered() || focused;
            let stroke_color = if resp.dragged() {
                p.accent_bright
            } else if focused {
                p.border_focus
            } else if resp.hovered() {
                p.border_accent
            } else {
                p.border
            };
            let stroke_w = if resp.dragged() {
                2.0
            } else if active_div {
                1.5
            } else {
                1.0
            };
            if state.config.split_pane_gap > 0 || active_div {
                ui.painter().line_segment(line, Stroke::new(stroke_w, stroke_color));
            }

            if active_div {
                let mid = line[0].lerp(line[1], 0.5);
                let pill_size = match axis {
                    SplitAxis::Horizontal => Vec2::new(4.0, 28.0),
                    SplitAxis::Vertical => Vec2::new(28.0, 4.0),
                };
                let handle = Rect::from_center_size(mid, pill_size);
                let handle_color = if resp.dragged() {
                    p.accent_bright
                } else if focused {
                    p.border_focus
                } else {
                    p.foreground_muted
                };
                ui.painter()
                    .rect_filled(handle, CornerRadius::same(2), handle_color);
            }

            if resp.dragged()
                && let Some(pos) = resp.interact_pointer_pos()
            {
                let a = (shown_ratio * 100.0).round() as i32;
                let b = 100 - a;
                let label = format!("{a}% · {b}%");
                let layer = LayerId::new(Order::Tooltip, Id::unique("hexu_ui_split_ratio_badge"));
                let painter = ui.ctx().layer_painter(layer);
                let font = ui_font(Weight::Medium, 11.5);
                let text_color = if snapped { p.accent_text() } else { p.foreground };
                let galley = cached_no_wrap_galley(&painter, &label, font, text_color);
                let badge_size = galley.size() + Vec2::new(14.0, 8.0);
                let offset = match axis {
                    SplitAxis::Horizontal => Vec2::new(0.0, -24.0),
                    SplitAxis::Vertical => Vec2::new(0.0, -22.0),
                };
                let screen = ui.ctx().viewport_rect().shrink(6.0);
                let half = badge_size * 0.5;
                let min_c = screen.min + half;
                let max_c = (screen.max - half).max(min_c);
                let badge_rect = Rect::from_center_size((pos + offset).clamp(min_c, max_c), badge_size);
                let badge_radius = if p.win2k || p.macos9 || p.nextstep {
                    CornerRadius::ZERO
                } else {
                    CornerRadius::same(6)
                };
                let border = if snapped { p.accent_bright } else { p.border_accent };
                painter.add(ui.visuals().popup_shadow.as_shape(badge_rect, badge_radius));
                painter.rect(
                    badge_rect,
                    badge_radius,
                    p.surface2,
                    Stroke::new(1.0, border),
                    StrokeKind::Inside,
                );
                painter.galley(
                    (badge_rect.center() - galley.size() * 0.5).round(),
                    galley,
                    text_color,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_leaf(
    ui: &mut Ui,
    state: &mut AppState,
    opts: TimelineOpts,
    pane_id: u64,
    content: Option<&PaneContent>,
    is_active: bool,
    is_maximized: bool,
    rect: Rect,
    visible_browsers: &mut Vec<String>,
    actions: &mut Vec<SplitAction>,
) {
    let rect = Rect::from_min_max(rect.min.round(), rect.max.round());
    let header_h = ui_row(PANE_HEADER_H).round();
    if rect.width() < 20.0 || rect.height() < header_h + 10.0 {
        return;
    }
    let p = state.palette;
    let header_rect = Rect::from_min_max(rect.min, Pos2::new(rect.max.x, rect.min.y + header_h));
    let body_rect = Rect::from_min_max(Pos2::new(rect.min.x, header_rect.max.y), rect.max);

    // Register this pane as a drop target when dragging a tab or another pane.
    tab_drag::register_drop_zone(ui.ctx(), Some(pane_id), rect);

    // Clicking anywhere inside an inactive pane activates it without blocking inner widgets.
    if !is_active && !tab_drag::is_active(ui.ctx()) && !egui::Popup::is_any_open(ui.ctx()) {
        let clicked_inside = ui.input(|i| {
            i.pointer.primary_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|pos| rect.contains(pos))
        });
        if clicked_inside {
            actions.push(SplitAction::Focus(pane_id));
        }
    }

    ui.push_id(("split_pane", pane_id), |ui| {
        render_pane_header(
            ui,
            state,
            &p,
            pane_id,
            content,
            is_active,
            is_maximized,
            header_rect,
            actions,
        );

        let mut body_ui = ui.new_child(egui::UiBuilder::new().max_rect(body_rect));
        body_ui.set_clip_rect(body_rect.intersect(ui.clip_rect()));
        match content {
            Some(PaneContent::Agent { id }) if state.agents.contains_key(id) => {
                timeline::show_timeline_for(
                    &mut body_ui,
                    state,
                    opts,
                    id.clone(),
                    Some(pane_id),
                    is_active,
                );
            }
            Some(PaneContent::Terminal { id, .. }) => {
                crate::ui::terminal::show_in_pane(
                    &mut body_ui,
                    state,
                    pane_id,
                    id.as_deref(),
                    is_active,
                );
            }
            Some(PaneContent::Browser { id }) => {
                if let Some(bid) = crate::ui::browser::show_browser_in_pane(
                    &mut body_ui,
                    state,
                    pane_id,
                    id.as_deref(),
                    is_active,
                ) {
                    visible_browsers.push(bid);
                }
            }
            Some(PaneContent::Cua { .. }) => {
                crate::ui::cua::show_in_pane(&mut body_ui, state, &p, Some(pane_id));
            }
            _ => {
                render_empty_pane(&mut body_ui, state, &p, pane_id, actions);
            }
        }

        if tab_drag::dragged_pane(ui.ctx()) == Some(pane_id) {
            ui.painter().rect_filled(
                rect,
                CornerRadius::ZERO,
                p.surface0.gamma_multiply(0.35),
            );
        }
    });
}

fn pane_header_title(state: &AppState, content: Option<&PaneContent>) -> (String, bool) {
    match content {
        Some(PaneContent::Agent { id }) => match state.agents.get(id) {
            Some(entry) => (entry.snapshot.display_title().to_owned(), true),
            None => (NO_TAB.to_owned(), false),
        },
        Some(PaneContent::Terminal { id, .. }) => {
            (crate::ui::terminal::terminal_title(state, id.as_deref()), true)
        }
        Some(PaneContent::Browser { id }) => {
            let (title, _) = crate::ui::browser::browser_title(state, id.as_deref());
            (title, true)
        }
        Some(PaneContent::Cua { .. }) => (crate::ui::cua::cua_pane_title(state), true),
        Some(PaneContent::Unknown) | None => (NO_TAB.to_owned(), false),
    }
}

/// The panes of a split view, each with what it shows in quotes, for the menus.
fn pane_names(state: &AppState) -> Vec<(u64, String)> {
    const LONGEST: usize = 32;
    let Some(layout) = &state.split_layout else { return Vec::new() };
    let name = |id| {
        let (title, shown) = pane_header_title(state, layout.content_of_pane(id));
        if !shown {
            return "the empty pane".to_owned();
        }
        match title.char_indices().nth(LONGEST) {
            Some((end, _)) => format!("“{}…”", title[..end].trim_end()),
            None => format!("“{title}”"),
        }
    };
    layout.pane_ids().into_iter().map(|id| (id, name(id))).collect()
}

/// A menu row for each pane that can change places with `pane_id`. Returns the picked one.
fn swap_rows(ui: &mut Ui, state: &AppState, p: &Palette, pane_id: u64) -> Option<u64> {
    let mut picked = None;
    for (other, name) in pane_names(state) {
        let label = format!("Swap with {name}");
        let row = MenuRow { icon: Some(Icon::ArrowLeftRight), label: &label, ..Default::default() };
        if other != pane_id && menu_row(ui, p, row).clicked() {
            picked = Some(other);
        }
    }
    picked
}

/// A menu row for each pane that can show a tab in place of what it has now, except `own`, which
/// shows the tab already. Returns the picked one.
pub(super) fn replace_rows(ui: &mut Ui, state: &AppState, p: &Palette, own: Option<u64>) -> Option<u64> {
    let mut picked = None;
    if !state.is_split_visible() {
        return None;
    }
    for (pane_id, name) in pane_names(state) {
        let label = format!("Show in place of {name}");
        let row = MenuRow { icon: Some(Icon::LayoutGrid), label: &label, ..Default::default() };
        if Some(pane_id) != own && menu_row(ui, p, row).clicked() {
            picked = Some(pane_id);
        }
    }
    picked
}

#[allow(clippy::too_many_arguments)]
fn render_pane_header(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    pane_id: u64,
    content: Option<&PaneContent>,
    is_active: bool,
    is_maximized: bool,
    rect: Rect,
    actions: &mut Vec<SplitAction>,
) {
    let agent_id = content.and_then(PaneContent::agent_id);
    let group_color = agent_id
        .and_then(|aid| state.tab_groups.group_of(aid))
        .map(|g| g.color.color(p.dark));
    let fill = if is_active {
        p.surface1
    } else {
        p.surface0.blend(p.surface1.gamma_multiply(0.4))
    };
    ui.painter().rect_filled(rect, CornerRadius::ZERO, fill);
    if let Some(gc) = group_color {
        let pip = Rect::from_min_size(
            Pos2::new(rect.left() + 2.0, rect.center().y - 7.0),
            Vec2::new(3.0, 14.0),
        );
        ui.painter().rect_filled(pip, CornerRadius::same(2), gc);
    }
    paint_hairline(ui, p, rect.with_min_y(rect.bottom() - 1.0));
    if is_active {
        let accent = group_color.unwrap_or(p.accent_text());
        let line = rect.with_min_y(rect.bottom() - 2.0);
        ui.painter().rect_filled(line, CornerRadius::ZERO, accent);
    }

    let cy = rect.center().y;
    let id = ui.scope_id().with(("pane_hdr", pane_id));
    let header_hot = pointer_in(ui, rect);
    // The free part of the header focuses and drags the pane. The controls lie on top of it.
    // Not `Sense::click_and_drag`: the labeled picker and action buttons handle keyboard focus.
    let grip = ui.interact(rect, id.with("grip"), Sense::CLICK | Sense::DRAG);
    let grip = if !tab_drag::is_active(ui.ctx()) {
        grip.on_hover_cursor(CursorIcon::Grab)
    } else {
        grip
    };
    let mut right = rect.right() - 14.0;
    // The keys work on the active pane only.
    let key = |action: ShortcutAction| {
        if is_active {
            state.config.keybindings.display_for(action)
        } else {
            String::new()
        }
    };
    let close_key = key(ShortcutAction::CloseSplitPane);
    let close = IconButton::new(Icon::X, "Close pane")
        .tiny()
        .shortcut(&close_key);
    if close.show_at(ui, p, Pos2::new(right, cy), id.with("close")).clicked() {
        actions.push(SplitAction::ClosePane(pane_id));
    }
    let mut controls_left = right - 10.0;
    right -= 24.0;

    let max_key = key(ShortcutAction::ToggleMaximizePane);
    let (max_icon, max_tip) = if is_maximized {
        (Icon::Minimize2, "Restore split layout")
    } else {
        (Icon::Maximize2, "Maximize pane")
    };
    if right - 12.0 > rect.left() + 36.0 {
        let max_btn = IconButton::new(max_icon, max_tip)
            .tiny()
            .active(is_maximized)
            .shortcut(&max_key);
        if max_btn.show_at(ui, p, Pos2::new(right, cy), id.with("maximize")).clicked() {
            actions.push(SplitAction::ToggleMaximize(pane_id));
        }
        controls_left = right - 10.0;
        right -= 24.0;
    }

    // The button for the menu of split layouts.
    let layout_popup_id = id.with("layout_popup");
    let layout_open = egui::Popup::is_id_open(ui.ctx(), layout_popup_id);
    let layout_escape = layout_open && ui.input(|i| i.key_pressed(egui::Key::Escape));
    if right - 12.0 > rect.left() + 44.0 || layout_open {
        let layout_btn = IconButton::new(Icon::LayoutGrid, "Arrange panes")
            .tiny()
            .active(layout_open);
        let layout_resp = layout_btn.show_at(ui, p, Pos2::new(right, cy), id.with("layout_btn"));
        egui::Popup::menu(&layout_resp)
            .id(layout_popup_id)
            .gap(4.0)
            .align(egui::RectAlign::BOTTOM_END)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                let menu_w = ui_row(242.0).min((ui.ctx().viewport_rect().width() - 24.0).max(180.0));
                ui.set_width(menu_w);
                ui.spacing_mut().item_spacing.y = 0.0;
                menu_caption(ui, p, "Layout");
                if let Some(preset) = show_preset_strip(ui, p, ("pane_presets", pane_id)) {
                    actions.push(SplitAction::ApplyPreset(preset));
                    ui.close();
                }
                ui.add_space(6.0);
                menu_separator(ui, p);
                let row = |ui: &mut Ui, icon: Icon, label: &str, shortcut: &str| {
                    menu_row(
                        ui,
                        p,
                        MenuRow {
                            icon: Some(icon),
                            label,
                            shortcut,
                            ..Default::default()
                        },
                    )
                    .clicked()
                };
                let split_r_key = key(ShortcutAction::SplitRight);
                if row(ui, Icon::Columns2, "Split right", &split_r_key) {
                    actions.push(SplitAction::SplitPane(pane_id, SplitAxis::Horizontal));
                    ui.close();
                }
                let split_d_key = key(ShortcutAction::SplitDown);
                if row(ui, Icon::Rows2, "Split down", &split_d_key) {
                    actions.push(SplitAction::SplitPane(pane_id, SplitAxis::Vertical));
                    ui.close();
                }
                if row(ui, max_icon, max_tip, &max_key) {
                    actions.push(SplitAction::ToggleMaximize(pane_id));
                    ui.close();
                }
                if let Some(other) = swap_rows(ui, state, p, pane_id) {
                    actions.push(SplitAction::SwapPanes(pane_id, other));
                    ui.close();
                }
                if row(ui, Icon::SlidersHorizontal, "Make panes equal", "") {
                    actions.push(SplitAction::Equalize);
                    ui.close();
                }
                menu_separator(ui, p);
                let bc_key = state.config.keybindings.display_for(ShortcutAction::ToggleBroadcast);
                if state.split_has_agent_pane()
                    && row(ui, Icon::Users, "Multi-send to all panes", &bc_key)
                {
                    actions.push(SplitAction::BroadcastAllPanes);
                    ui.close();
                }
                let unsplit_key = key(ShortcutAction::UnsplitAll);
                if row(ui, Icon::SquareMinus, "Show only this pane", &unsplit_key) {
                    actions.push(SplitAction::UnsplitTo(content.cloned()));
                    ui.close();
                }
            });
        if layout_open && !egui::Popup::is_id_open(ui.ctx(), layout_popup_id) && layout_escape {
            layout_resp.request_focus();
        }
        controls_left = right - 10.0;
        right -= 24.0;
    }

    if let Some(aid) = agent_id
        && let Some(entry) = state.agents.get(aid)
    {
        if entry.snapshot.is_running() && right - 12.0 > rect.left() + 44.0 {
            let stop = IconButton::new(Icon::CircleStop, "Stop agent").tiny();
            if stop.show_at(ui, p, Pos2::new(right, cy), id.with("stop")).clicked() {
                actions.push(SplitAction::StopAgent(aid.to_owned()));
            }
            controls_left = right - 10.0;
            right -= 24.0;
        }
        let targeted = state.broadcast.is_targeted(aid);
        let bc_id = id.with("bc");
        let bc_focused = ui.memory(|m| m.has_focus(bc_id));
        if (targeted || header_hot || bc_focused) && right - 12.0 > rect.left() + 44.0 {
            let bc_tip = if targeted {
                "Remove from multi-send"
            } else {
                "Add to multi-send"
            };
            let bc = IconButton::new(Icon::Users, bc_tip).tiny().active(targeted);
            if bc.show_at(ui, p, Pos2::new(right, cy), bc_id).clicked() {
                actions.push(SplitAction::ToggleBroadcast(aid.to_owned()));
            }
            controls_left = right - 10.0;
        }

        // Compact live context usage micro-meter on wider panes
        if rect.width() >= 460.0
            && let Some(usage) = entry.snapshot.last_usage.as_ref()
            && let (Some(used), Some(most)) = (
                usage.context_window_used_tokens,
                usage.context_window_max_tokens.filter(|m| *m > 0),
            )
        {
            let used = used.min(most);
            let share = (used as f32 / most as f32).clamp(0.0, 1.0);
            let pct_text = format!("{:.0}%", share * 100.0);
            let pct_font = ui_font(Weight::Medium, 10.5);
            let pct_g = cached_no_wrap_galley(ui.painter(), &pct_text, pct_font, p.foreground_extra_muted);
            let meter_w = 24.0;
            let total_w = meter_w + 4.0 + pct_g.size().x;
            let meter_left = controls_left - total_w - 8.0;
            if meter_left > rect.left() + 140.0 {
                let full = compaction::fullness(&entry.snapshot).unwrap_or(share);
                let tone = crate::ui::composer::usage_tone(f64::from(full) * 100.0);
                let color = tone.map_or(p.meter(), |t| t.fill(p));
                let bar = Rect::from_min_size(Pos2::new(meter_left, cy - 1.5), Vec2::new(meter_w, 3.0));
                paint_meter(ui, p, bar, share, color);
                if let Some(at) = compaction::mark(&entry.snapshot) {
                    paint_meter_mark(ui.painter(), p, bar, at);
                }
                ui.painter().galley(
                    Pos2::new(meter_left + meter_w + 4.0, cy - pct_g.size().y * 0.5),
                    pct_g,
                    p.foreground_extra_muted,
                );
                let meter_hit = Rect::from_min_max(
                    Pos2::new(meter_left - 2.0, rect.top() + 3.0),
                    Pos2::new(meter_left + total_w + 2.0, rect.bottom() - 4.0),
                );
                let meter_resp = ui.interact(meter_hit, id.with("ctx_meter"), Sense::hover());
                if meter_resp.hovered() && !tab_drag::is_active(ui.ctx()) {
                    let tokens = |n: u64| {
                        crate::display::format_compact_count(usize::try_from(n).unwrap_or(usize::MAX))
                    };
                    let tip = format!("Context: {pct_text} · {} / {}", tokens(used), tokens(most));
                    tooltip(meter_resp, p, &tip, None);
                }
                controls_left = meter_left;
            }
        }
    }

    // Left side: clickable content selector trigger (also draggable to move/swap/re-split pane)
    let term_status = match content {
        Some(PaneContent::Terminal { id, .. }) => id
            .as_deref()
            .or(state.terminal_tabs.selected.as_deref())
            .map(|tid| state.terminal_command_status(tid))
            .unwrap_or_default(),
        _ => crate::terminal_osc::TerminalCommandStatus::Idle,
    };
    if term_status.failed_badge_text().is_some() && controls_left - rect.left() >= 180.0 {
        let used = super::workspace_tab::paint_failed_exit_badge(
            ui,
            p,
            term_status,
            controls_left - 6.0,
            cy,
            fill,
        );
        controls_left -= used + 6.0;
    }
    let left_pad = if group_color.is_some() { 8.0 } else { 6.0 };
    let (title_text, has_content) = pane_header_title(state, content);
    let weight = if is_active && has_content { Weight::Medium } else { Weight::Regular };
    let title_galley = cached_no_wrap_galley(ui.painter(), &title_text, ui_font(weight, 13.0), p.foreground);
    let picker_left = rect.left() + left_pad;
    let room = (controls_left - 6.0 - picker_left).max(0.0);
    let title_w = (title_galley.size().x.ceil() + 1.0).min(room - 24.0 - 20.0).max(0.0);
    let picker_rect = Rect::from_min_max(
        Pos2::new(picker_left, rect.top() + 3.0),
        Pos2::new(picker_left + (24.0 + title_w + 20.0).min(room), rect.bottom() - 4.0),
    );
    let picker_resp = ui.interact(picker_rect, id.with("picker"), Sense::click_and_drag());
    picker_resp.widget_info(|| {
        let spoken = match term_status.spoken_label() {
            Some(st) => format!("{title_text}, {st}"),
            None => title_text.clone(),
        };
        WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), spoken)
    });
    let popup_id = id.with("picker_popup");
    let grip_hit = |pos: Pos2| grip.is_pointer_button_down_on() && pos.x <= controls_left;
    if ui.input(|i| i.pointer.primary_pressed())
        && let Some(pos) = ui.input(|i| i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()))
        && (picker_resp.is_pointer_button_down_on() || grip_hit(pos))
    {
        tab_drag::begin_pane_press(
            ui.ctx(),
            state,
            pane_id,
            content.cloned(),
            pos,
            (pos.x - picker_rect.left()).clamp(0.0, picker_rect.width()),
        );
    } else if (picker_resp.drag_started_by(egui::PointerButton::Primary)
        || grip.drag_started_by(egui::PointerButton::Primary))
        && !tab_drag::is_tracking(ui.ctx())
        && let Some(origin) = ui.input(|i| {
            i.pointer
                .press_origin()
                .or_else(|| i.pointer.interact_pos())
        })
        && (picker_rect.contains(origin) || origin.x <= controls_left)
    {
        tab_drag::begin_pane_press(
            ui.ctx(),
            state,
            pane_id,
            content.cloned(),
            origin,
            (origin.x - picker_rect.left()).clamp(0.0, picker_rect.width()),
        );
    }
    if tab_drag::dragged_pane(ui.ctx()) == Some(pane_id) {
        egui::Popup::close_id(ui.ctx(), popup_id);
    }
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let picker_escape = open && ui.input(|i| i.key_pressed(egui::Key::Escape));
    if picker_resp.hovered() || open {
        let picker_radius = if p.win2k || p.macos9 || p.nextstep {
            CornerRadius::ZERO
        } else {
            CornerRadius::same(5)
        };
        ui.painter()
            .rect_filled(picker_rect, picker_radius, hover_fill(p));
    }
    paint_focus_ring(ui, p, picker_rect, &picker_resp);

    let mut x = picker_rect.left() + 10.0;
    let text_color = if is_active && has_content {
        p.foreground
    } else {
        p.foreground_muted
    };
    let icon_color = if is_active && has_content {
        p.foreground
    } else {
        p.foreground_muted
    };
    if picker_rect.width() >= 20.0 {
        match content {
            Some(PaneContent::Agent { id }) if state.agents.contains_key(id) => {
                let entry = &state.agents[id];
                let status = entry.snapshot.agent_status();
                if status != AgentStatus::Idle {
                    paint_status_indicator(ui.painter(), Pos2::new(x, cy), status, p, state.anim_time());
                } else {
                    let icon = if state.subagents.owner(id).is_some() {
                        Icon::Bot
                    } else {
                        Icon::for_provider(&entry.snapshot.provider)
                    };
                    paint_icon(ui, icon, Pos2::new(x, cy), 14.0, icon_color);
                }
            }
            Some(PaneContent::Terminal { .. }) => {
                super::workspace_tab::paint_terminal_status_mark(
                    ui,
                    p,
                    Pos2::new(x, cy),
                    term_status,
                    Icon::SquareTerminal,
                    icon_color,
                );
            }
            Some(PaneContent::Browser { id }) => {
                let (_, loading) = crate::ui::browser::browser_title(state, id.as_deref());
                if loading {
                    if crate::motion::is_on() {
                        paint_spinner(ui.painter(), Pos2::new(x, cy), 6.0, icon_color, ui.input(|i| i.time));
                    } else {
                        paint_waiting_ring(ui.painter(), Pos2::new(x, cy), 6.0, icon_color);
                    }
                } else {
                    paint_icon(ui, Icon::Globe, Pos2::new(x, cy), 14.0, icon_color);
                }
            }
            Some(PaneContent::Cua { .. }) => {
                paint_icon(ui, Icon::Monitor, Pos2::new(x, cy), 14.0, icon_color);
            }
            _ => {
                paint_icon(ui, Icon::Plus, Pos2::new(x, cy), 13.0, p.foreground_muted);
            }
        }
    }
    x += 14.0;
    if title_w > 0.0 {
        paint_truncated_text(
            ui.painter(),
            x,
            cy,
            title_w,
            &title_text,
            ui_font(weight, 13.0),
            text_color,
        );
    }
    if picker_rect.width() >= 36.0 {
        paint_icon(
            ui,
            Icon::ChevronDown,
            Pos2::new(picker_rect.right() - 10.0, cy),
            12.0,
            p.foreground_muted,
        );
    }

    if (picker_resp.clicked() || grip.clicked()) && !is_active && !tab_drag::is_active(ui.ctx()) {
        actions.push(SplitAction::Focus(pane_id));
    }

    let mut pane_menu = |ui: &mut Ui| {
        let row = |ui: &mut Ui, icon: Icon, label: &str, shortcut: &str| {
            menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(icon),
                    label,
                    shortcut,
                    ..Default::default()
                },
            )
            .clicked()
        };
        let split_r_key = key(ShortcutAction::SplitRight);
        if row(ui, Icon::Columns2, "Split right", &split_r_key) {
            actions.push(SplitAction::SplitPane(pane_id, SplitAxis::Horizontal));
        }
        let split_d_key = key(ShortcutAction::SplitDown);
        if row(ui, Icon::Rows2, "Split down", &split_d_key) {
            actions.push(SplitAction::SplitPane(pane_id, SplitAxis::Vertical));
        }
        if row(ui, max_icon, max_tip, &max_key) {
            actions.push(SplitAction::ToggleMaximize(pane_id));
        }
        if let Some(other) = swap_rows(ui, state, p, pane_id) {
            actions.push(SplitAction::SwapPanes(pane_id, other));
        }
        if row(ui, Icon::SlidersHorizontal, "Make panes equal", "") {
            actions.push(SplitAction::Equalize);
        }
        menu_separator(ui, p);
        let unsplit_key = key(ShortcutAction::UnsplitAll);
        if row(ui, Icon::SquareMinus, "Show only this pane", &unsplit_key) {
            actions.push(SplitAction::UnsplitTo(content.cloned()));
        }
        if row(ui, Icon::X, "Close pane", &close_key) {
            actions.push(SplitAction::ClosePane(pane_id));
        }
    };
    context_menu(&picker_resp, &mut pane_menu);
    context_menu(&grip, pane_menu);

    egui::Popup::menu(&picker_resp)
        .id(popup_id)
        .gap(4.0)
        .align(egui::RectAlign::BOTTOM_START)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let picker_w = ui_row(PICKER_WIDTH).min((ui.ctx().viewport_rect().width() - 24.0).max(180.0));
            ui.set_width(picker_w);
            ui.spacing_mut().item_spacing.y = 0.0;
            show_pane_content_picker(ui, state, p, pane_id, content, actions);
        });
    if open && !egui::Popup::is_id_open(ui.ctx(), popup_id) && picker_escape {
        picker_resp.request_focus();
    }
    let term_spoken = term_status.spoken_label();
    if has_content
        && (title_galley.size().x > title_w || term_spoken.is_some())
        && !open
        && !tab_drag::is_active(ui.ctx())
    {
        let tip = match term_spoken {
            Some(st) => format!("{title_text} · {st}"),
            None => title_text,
        };
        tooltip(picker_resp, p, &tip, None);
    }
}

fn show_pane_content_picker(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    pane_id: u64,
    current: Option<&PaneContent>,
    actions: &mut Vec<SplitAction>,
) {
    let workspace_tabs = state.visual_workspace_tabs();
    let open = (workspace_tabs.len() > 16).then(|| workspace_tabs.iter().collect::<std::collections::HashSet<_>>());
    let other_agents: Vec<String> = state
        .listed_agent_ids
        .iter()
        .filter(|&id| {
            let in_workspace = open.as_ref().map_or_else(|| workspace_tabs.contains(id), |ids| ids.contains(id));
            !in_workspace && state.agents.contains_key(id)
        })
        .take(30)
        .cloned()
        .collect();
    let terminals: Vec<(String, String)> = if cfg!(hexu_ui_ghostty) && state.selected_directory().is_some() {
        state
            .tab_terminals()
            .map(|t| (t.id.clone(), crate::ui::terminal::terminal_title(state, Some(&t.id))))
            .collect()
    } else {
        Vec::new()
    };
    let can_new_terminal = cfg!(hexu_ui_ghostty)
        && matches!(state.connection, ConnectionState::Connected(_))
        && state.selected_directory().is_some()
        && !state.terminal_tabs.creating;
    let tailremote_id = state.cua.tailremote_tab_id.as_deref();
    let browsers: Vec<(String, String)> = state
        .browser
        .tabs
        .iter()
        .filter(|t| Some(t.browser_id.as_str()) != tailremote_id)
        .map(|t| {
            let (title, _) = crate::ui::browser::browser_title(state, Some(&t.browser_id));
            (t.browser_id.clone(), title)
        })
        .collect();
    let can_new_browser = state.browser.handle.is_some();
    let show_cua = state.cua_available();
    let current_agent = current.and_then(PaneContent::agent_id);
    let current_terminal = current.and_then(PaneContent::terminal_id);
    let current_browser = current.and_then(PaneContent::browser_id);
    let current_is_cua = current.is_some_and(PaneContent::is_cua);

    let max_h = 400.0_f32.min((ui.ctx().viewport_rect().height() - 80.0).max(120.0));
    menu_scroll(ui, p, max_h, |ui| {
        let mut has_any = false;
        if !workspace_tabs.is_empty() || !other_agents.is_empty() {
            menu_caption(ui, p, "Agents");
            for id in &workspace_tabs {
                if let Some(entry) = state.agents.get(id) {
                    has_any = true;
                    if picker_agent_row(
                        ui,
                        state,
                        p,
                        id,
                        entry.snapshot.display_title(),
                        current_agent == Some(id.as_str()),
                    ) {
                        actions.push(SplitAction::AssignContent(pane_id, PaneContent::agent(id.clone())));
                        ui.close();
                    }
                }
            }
            if !other_agents.is_empty() {
                if !workspace_tabs.is_empty() {
                    menu_separator(ui, p);
                }
                for id in &other_agents {
                    if let Some(entry) = state.agents.get(id) {
                        has_any = true;
                        if picker_agent_row(
                            ui,
                            state,
                            p,
                            id,
                            entry.snapshot.display_title(),
                            current_agent == Some(id.as_str()),
                        ) {
                            actions.push(SplitAction::AssignContent(pane_id, PaneContent::agent(id.clone())));
                            ui.close();
                        }
                    }
                }
            }
        }

        if !terminals.is_empty() || can_new_terminal {
            if has_any {
                menu_separator(ui, p);
            }
            has_any = true;
            menu_caption(ui, p, "Terminals");
            let ws = state.terminal_tabs.workspace.clone();
            for (tid, title) in &terminals {
                let failed = state.terminal_command_status(tid).failed_badge_text();
                let row = MenuRow {
                    icon: Some(Icon::SquareTerminal),
                    label: title,
                    detail: failed.as_deref().unwrap_or(""),
                    selected: current_terminal == Some(tid.as_str()),
                    ..Default::default()
                };
                if menu_row(ui, p, row).clicked() {
                    actions.push(SplitAction::AssignContent(
                        pane_id,
                        PaneContent::terminal(Some(tid.clone()), ws.clone()),
                    ));
                    ui.close();
                }
            }
            if can_new_terminal {
                let row = MenuRow {
                    icon: Some(Icon::Plus),
                    label: "New terminal",
                    ..Default::default()
                };
                if menu_row(ui, p, row).clicked() {
                    actions.push(SplitAction::NewTerminal(pane_id));
                    ui.close();
                }
            }
        }

        if !browsers.is_empty() || can_new_browser {
            if has_any {
                menu_separator(ui, p);
            }
            has_any = true;
            menu_caption(ui, p, "Browser");
            for (bid, title) in &browsers {
                let row = MenuRow {
                    icon: Some(Icon::Globe),
                    label: title,
                    selected: current_browser == Some(bid.as_str()),
                    ..Default::default()
                };
                if menu_row(ui, p, row).clicked() {
                    actions.push(SplitAction::AssignContent(
                        pane_id,
                        PaneContent::browser(Some(bid.clone())),
                    ));
                    ui.close();
                }
            }
            if can_new_browser {
                let row = MenuRow {
                    icon: Some(Icon::Plus),
                    label: "New browser tab",
                    ..Default::default()
                };
                if menu_row(ui, p, row).clicked() {
                    actions.push(SplitAction::NewBrowser(pane_id));
                    ui.close();
                }
            }
        }

        if show_cua {
            if has_any {
                menu_separator(ui, p);
            }
            has_any = true;
            menu_caption(ui, p, "Tools");
            let label = crate::ui::cua::cua_pane_title(state);
            let row = MenuRow {
                icon: Some(Icon::Monitor),
                label: &label,
                selected: current_is_cua,
                ..Default::default()
            };
            if menu_row(ui, p, row).clicked() {
                actions.push(SplitAction::AssignContent(
                    pane_id,
                    PaneContent::cua(state.selected_workspace_id.clone()),
                ));
                ui.close();
            }
        }

        if !has_any {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.label(muted(p, "No tabs available"));
            });
            ui.add_space(6.0);
        }
    });
}

fn picker_agent_row(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    id: &str,
    title: &str,
    selected: bool,
) -> bool {
    let Some(entry) = state.agents.get(id) else { return false };
    let status = entry.snapshot.agent_status();
    let icon = if state.subagents.owner(id).is_some() {
        Icon::Bot
    } else {
        Icon::for_provider(&entry.snapshot.provider)
    };
    let row = MenuRow {
        icon: Some(icon),
        status: (status != AgentStatus::Idle).then(|| (status, state.anim_time())),
        dot: state.tab_groups.group_of(id).map(|group| group.color.color(p.dark)),
        label: title,
        selected,
        ..Default::default()
    };
    menu_row(ui, p, row).clicked()
}

fn pane_candidates<'a>(
    ids: impl Iterator<Item = &'a String>,
    eligible: impl Fn(&String) -> bool,
) -> Vec<&'a String> {
    // The picker displays only the first 20 distinct eligible tabs, in encounter order.
    let mut candidates = Vec::new();
    for id in ids {
        if eligible(id) && !candidates.contains(&id) {
            candidates.push(id);
            if candidates.len() == 20 {
                break;
            }
        }
    }
    candidates
}

fn render_empty_pane(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    pane_id: u64,
    actions: &mut Vec<SplitAction>,
) {
    let avail = ui.available_rect_before_wrap();
    let box_w = (avail.width() - 32.0)
        .clamp(80.0, 460.0)
        .min((avail.width() - 12.0).max(80.0));
    let shown = state.split_visible_agents();
    let tabs = state.visual_workspace_tabs();
    let candidates = pane_candidates(tabs.iter().chain(&state.listed_agent_ids), |id| {
        state.agents.contains_key(id) && !shown.contains(id)
    });
    let terminals: Vec<(String, String)> = if cfg!(hexu_ui_ghostty) && state.selected_directory().is_some() {
        state
            .tab_terminals()
            .map(|t| (t.id.clone(), crate::ui::terminal::terminal_title(state, Some(&t.id))))
            .collect()
    } else {
        Vec::new()
    };
    let tailremote_id = state.cua.tailremote_tab_id.as_deref();
    let browsers: Vec<(String, String)> = state
        .browser
        .tabs
        .iter()
        .filter(|t| Some(t.browser_id.as_str()) != tailremote_id)
        .map(|t| {
            let (title, _) = crate::ui::browser::browser_title(state, Some(&t.browser_id));
            (t.browser_id.clone(), title)
        })
        .collect();
    let show_cua = state.cua_available();
    let total_items =
        candidates.len() + terminals.len() + browsers.len() + usize::from(show_cua);
    // The list ends in the middle of a row where there are more.
    let row = ui_row(MENU_ROW_HEIGHT);
    let room = avail.height() - 32.0 - ui_row(72.0) - 28.0;
    let fit = if room < row * 1.5 {
        (room / row).max(0.0)
    } else {
        ((room / row - 0.5).floor() + 0.5).clamp(1.5, 6.5)
    };
    let list = row * (total_items as f32).min(fit);
    let show_list = total_items > 0 && list >= row * 0.75;
    let block = ui_row(44.0) + if !show_list { 0.0 } else { list + 20.0 } + ui_row(28.0);
    let top = avail.top() + ((avail.height() - block) * 0.42).max(8.0);
    let area = Rect::from_min_size(
        Pos2::new((avail.center().x - box_w * 0.5).round(), top.round()),
        Vec2::new(box_w, (avail.bottom() - top - 8.0).max(0.0)),
    );
    let can_new_terminal = cfg!(hexu_ui_ghostty)
        && matches!(state.connection, ConnectionState::Connected(_))
        && state.selected_directory().is_some()
        && !state.terminal_tabs.creating;
    let can_new_browser = state.browser.handle.is_some();
    let ws = state.terminal_tabs.workspace.clone();
    ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
        ui.vertical(|ui| {
            ui.label(
                egui::RichText::new("Pick a tab for this pane")
                    .font(ui_font(Weight::Medium, 14.0))
                    .color(p.foreground),
            );
            ui.add_space(4.0);
            let subtitle = if show_list {
                "Choose one that is open, or start a new one."
            } else {
                "Start a new tab in this pane."
            };
            ui.label(muted(p, subtitle));
            ui.add_space(10.0);

            if show_list {
                let frame_radius = if p.win2k || p.macos9 || p.nextstep {
                    CornerRadius::ZERO
                } else {
                    CornerRadius::same(8)
                };
                egui::Frame::new()
                    .fill(p.surface1)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(frame_radius)
                    .inner_margin(egui::Margin::same(4))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical().max_height(list).show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for id in &candidates {
                                if let Some(entry) = state.agents.get(*id)
                                    && picker_agent_row(
                                        ui,
                                        state,
                                        p,
                                        id,
                                        entry.snapshot.display_title(),
                                        false,
                                    )
                                {
                                    actions.push(SplitAction::AssignContent(
                                        pane_id,
                                        PaneContent::agent((*id).clone()),
                                    ));
                                }
                            }
                            for (tid, title) in &terminals {
                                let failed = state.terminal_command_status(tid).failed_badge_text();
                                let r = MenuRow {
                                    icon: Some(Icon::SquareTerminal),
                                    label: title,
                                    detail: failed.as_deref().unwrap_or(""),
                                    ..Default::default()
                                };
                                if menu_row(ui, p, r).clicked() {
                                    actions.push(SplitAction::AssignContent(
                                        pane_id,
                                        PaneContent::terminal(Some(tid.clone()), ws.clone()),
                                    ));
                                }
                            }
                            for (bid, title) in &browsers {
                                let r = MenuRow {
                                    icon: Some(Icon::Globe),
                                    label: title,
                                    ..Default::default()
                                };
                                if menu_row(ui, p, r).clicked() {
                                    actions.push(SplitAction::AssignContent(
                                        pane_id,
                                        PaneContent::browser(Some(bid.clone())),
                                    ));
                                }
                            }
                            if show_cua {
                                let label = crate::ui::cua::cua_pane_title(state);
                                let r = MenuRow {
                                    icon: Some(Icon::Monitor),
                                    label: &label,
                                    ..Default::default()
                                };
                                if menu_row(ui, p, r).clicked() {
                                    actions.push(SplitAction::AssignContent(
                                        pane_id,
                                        PaneContent::cua(state.selected_workspace_id.clone()),
                                    ));
                                }
                            }
                        });
                    });
                ui.add_space(10.0);
            }

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(8.0);
                let (new_icon, new_label) = if state.selected_workspace_id.is_some() {
                    (Icon::Plus, "New agent")
                } else {
                    (Icon::FolderPlus, "New workspace")
                };
                if TextButton::new(ButtonKind::Primary, new_label)
                    .icon(new_icon)
                    .show(ui, p)
                    .clicked()
                {
                    actions.push(SplitAction::NewAgent(pane_id));
                }
                if can_new_terminal
                    && TextButton::new(ButtonKind::Secondary, "New terminal")
                        .icon(Icon::SquareTerminal)
                        .show(ui, p)
                        .clicked()
                {
                    actions.push(SplitAction::NewTerminal(pane_id));
                }
                if can_new_browser
                    && TextButton::new(ButtonKind::Secondary, "New browser tab")
                        .icon(Icon::Globe)
                        .show(ui, p)
                        .clicked()
                {
                    actions.push(SplitAction::NewBrowser(pane_id));
                }
                if TextButton::new(ButtonKind::Secondary, "Close pane")
                    .show(ui, p)
                    .clicked()
                {
                    actions.push(SplitAction::ClosePane(pane_id));
                }
            });
        });
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn narrow_preset_strip_exposes_every_layout_and_allows_keyboard_selection() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(135.0, 200.0));
        let frame = |events| {
            let mut chosen = None;
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                chosen = show_preset_strip(ui, &state.palette, "test_presets");
            });
            let nodes = out.platform_output.accesskit_update.take().unwrap().nodes;
            out.textures_delta.clear();
            (chosen, nodes)
        };
        let (_, nodes) = frame(vec![]);
        for preset in SplitPreset::ALL {
            let node = nodes.iter().find(|(_, node)| node.label() == Some(preset.label()))
                .expect(preset.label()).1.clone();
            assert_eq!(node.role(), egui::accesskit::Role::Button);
            let bounds = node.bounds().unwrap();
            assert!(bounds.x0 >= 0.0 && bounds.x1 <= f64::from(screen.right()), "{bounds:?}");
        }
        frame(crate::ui::tests::key_press(egui::Key::Tab));
        assert_eq!(frame(crate::ui::tests::key_press(egui::Key::Enter)).0, Some(SplitPreset::SideBySide));
    }

    #[test]
    fn split_pane_gap_keeps_whole_pixel_rects_and_centered_resize_targets() {
        use super::{Pos2, Rect, SplitAxis, split_geometry};

        let bounds = Rect::from_min_max(Pos2::new(5.0, 9.0), Pos2::new(406.0, 310.0));
        for axis in [SplitAxis::Horizontal, SplitAxis::Vertical] {
            for gap in [0, crate::config::DEFAULT_SPLIT_PANE_GAP, 7, 12] {
                let layout = split_geometry(bounds, axis, 0.47, gap);
                for pane in [layout.first_rect, layout.second_rect] {
                    assert_eq!(pane.min, pane.min.round());
                    assert_eq!(pane.max, pane.max.round());
                    assert!(bounds.contains_rect(pane));
                }
                let (end, start, hit_center, hit_size, line) = match axis {
                    SplitAxis::Horizontal => (
                        layout.first_rect.right(), layout.second_rect.left(),
                        layout.divider_hit.center().x, layout.divider_hit.width(), layout.line[0].x,
                    ),
                    SplitAxis::Vertical => (
                        layout.first_rect.bottom(), layout.second_rect.top(),
                        layout.divider_hit.center().y, layout.divider_hit.height(), layout.line[0].y,
                    ),
                };
                assert_eq!(start - end, f32::from(gap));
                assert_eq!(hit_center, (start + end) * 0.5);
                assert_eq!(line, hit_center);
                assert_eq!(hit_size, 8.0_f32.max(f32::from(gap)));
            }
        }
    }

    #[test]
    fn split_pane_gap_fits_a_small_nested_rect() {
        use super::{Pos2, Rect, SplitAxis, Vec2, split_geometry};

        let bounds = Rect::from_min_size(Pos2::new(30.0, 10.0), Vec2::new(6.0, 100.0));
        let layout = split_geometry(bounds, SplitAxis::Horizontal, 0.5, 12);
        assert_eq!(layout.first_rect.width(), 1.0);
        assert_eq!(layout.second_rect.width(), 1.0);
    }

    use super::*;
    use crate::config::AppConfig;
    use crate::protocol::{AgentSnapshot, AgentUsage};
    use crate::state::AgentEntry;
    use crate::theme::ThemeKind;
    use crate::ui::render_app;

    fn run_frame(ctx: &egui::Context, state: &mut AppState, events: Vec<egui::Event>) {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| render_app(ui, state));
        out.textures_delta.clear();
    }

    #[test]
    fn pane_picker_stops_after_twenty_distinct_eligible_agents() {
        let ids: Vec<_> = (0..24).map(|i| i.to_string()).collect();
        let tabs = [&ids[3], &ids[1], &ids[3], &ids[0]];
        let listed = ids[..21].iter().chain(std::iter::once_with(|| panic!("read past visible choices")));
        let choices = pane_candidates(tabs.into_iter().chain(listed), |id| id != "0");
        let expected: Vec<_> = [3, 1, 2].into_iter().chain(4..=20).map(|i| &ids[i]).collect();
        assert_eq!(choices, expected);
        assert!(pane_candidates(ids.iter(), |_| false).is_empty());
    }

    #[test]
    fn split_presets_collapsed_group_glance_and_broadcast_bar_render_cleanly() {
        let ctx = egui::Context::default();
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            ThemeKind::PaseoDark,
            fastframe_text::detect(),
            None,
            AppConfig::default(),
        );
        let statuses = ["running", "running", "idle", "failed"];
        for (i, status) in statuses.into_iter().enumerate() {
            let id = format!("ag-{i}");
            let snap = AgentSnapshot {
                id: id.clone(),
                provider: "claude".into(),
                status: status.into(),
                title: Some(format!("Worker {i}")),
                last_usage: Some(AgentUsage {
                    context_window_used_tokens: Some(40_000),
                    context_window_max_tokens: Some(200_000),
                    ..Default::default()
                }),
                ..Default::default()
            };
            state.agents.insert(id.clone(), AgentEntry::from_snapshot(snap, None));
            state.select_agent(id);
        }
        state.rebuild_sorted_agents();

        // Group 3 tabs and collapse the group, then hover over the top bar to render the glance card.
        let gid = state.create_tab_group(Some("ag-0".into()), Some("Cluster".into()));
        state.add_tab_to_group("ag-1", &gid);
        state.add_tab_to_group("ag-3", &gid);
        state.toggle_tab_group_collapsed(&gid);
        state.select_agent("ag-2".into());

        // Apply 2x2 grid preset and activate multi-send across all 4 tabs (2 running).
        let ids: Vec<String> = (0..4).map(|i| format!("ag-{i}")).collect();
        state.apply_split_preset(ids.clone(), SplitPreset::Grid2x2);
        assert_eq!(state.split_visible_agents().len(), 4);
        state.set_broadcast_targets(ids);
        run_frame(&ctx, &mut state, vec![egui::Event::PointerMoved(Pos2::new(320.0, 20.0))]);

        // Switch to FocusLeft preset and equalize.
        state.apply_split_preset(state.split_visible_agents(), SplitPreset::FocusLeft);
        state.equalize_splits();
        run_frame(&ctx, &mut state, Vec::new());
        assert!(state.is_split());
    }

    #[test]
    fn mixed_agent_terminal_browser_and_cua_split_renders_without_id_clashes() {
        use crate::browser::{BrowserCommand, BrowserHandle, BrowserTabSummary};
        use crate::plugins::PluginListItem;
        use crate::protocol::TerminalInfo;
        use crate::state::{ActiveView, ExplorerTab};
        use crate::tabs_layout::SplitDropZone;

        let ctx = egui::Context::default();
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            ThemeKind::PaseoDark,
            fastframe_text::detect(),
            None,
            AppConfig::default(),
        );
        state.connection = ConnectionState::Connected(Default::default());
        state.selected_workspace_id = Some("ws-1".into());
        state.plugins.push(PluginListItem {
            id: crate::cua::PLUGIN.into(),
            name: Some("Computer Use".into()),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
        let snap = AgentSnapshot {
            id: "ag-0".into(),
            provider: "claude".into(),
            status: "idle".into(),
            workspace_id: Some("ws-1".into()),
            title: Some("Main Agent".into()),
            ..Default::default()
        };
        state.agents.insert("ag-0".into(), AgentEntry::from_snapshot(snap, None));
        state.select_agent("ag-0".into());
        state.rebuild_sorted_agents();

        state.terminal_tabs.workspace = Some("ws-1".into());
        state.terminal_tabs.cwd = Some("/tmp/ws".into());
        state.terminal_tabs.listed = true;
        state.terminal_tabs.entries = vec![
            TerminalInfo {
                id: "term-1".into(),
                name: "Terminal 1".into(),
                title: Some("dev@host:~/code/app".into()),
                cwd: "/tmp/ws".into(),
                is_script: Some(false),
                handoff: None,
            },
            TerminalInfo {
                id: "term-2".into(),
                name: "Terminal 2".into(),
                title: Some("tests".into()),
                cwd: "/tmp/ws".into(),
                is_script: Some(false),
                handoff: None,
            },
        ];
        state.terminal_tabs.selected = Some("term-1".into());

        let (handle, mut browser_cmds) = BrowserHandle::for_tests();
        state.browser.handle = Some(handle);
        state.browser.tabs = vec![
            BrowserTabSummary {
                browser_id: "br-1".into(),
                workspace_id: "ws-1".into(),
                url: "http://localhost:3000/".into(),
                title: "Frontend".into(),
                ..BrowserTabSummary::default()
            },
            BrowserTabSummary {
                browser_id: "br-2".into(),
                workspace_id: "ws-1".into(),
                url: "http://localhost:8080/docs".into(),
                title: "API Docs".into(),
                ..BrowserTabSummary::default()
            },
        ];
        state.browser.selected_tab_id = Some("br-1".into());

        // 1. Build a 2x2 split containing Agent, Terminal, Browser, and CUA.
        state.apply_split_preset_contents(
            vec![
                PaneContent::agent("ag-0"),
                PaneContent::terminal(Some("term-1".into()), Some("ws-1".into())),
                PaneContent::browser(Some("br-1".into())),
                PaneContent::cua(Some("ws-1".into())),
            ],
            SplitPreset::Grid2x2,
        );
        assert!(state.is_split());
        assert!(state.split_has_agent_pane());
        assert!(state.is_split_showing_terminal());
        assert!(state.is_split_showing_browser());
        assert!(state.is_split_showing_cua());
        let mut names: Vec<String> = pane_names(&state).into_iter().map(|(_, name)| name).collect();
        names.remove(1);
        assert_eq!(names, ["“Main Agent”", "“Frontend”", "“Computer Use”"], "the menus name the panes by what they show");

        for (pane, tab) in [(0, Some("ag-0")), (1, None)] {
            let id = state.split_layout.as_ref().unwrap().pane_ids()[pane];
            state.focus_split_pane(id);
            assert_eq!(state.selected_agent_tab(), tab, "one tab looks selected, the one of the active pane");
        }

        // With Explorer also on CUA, rendering shows the placeholder in Explorer and avoids double-rendering.
        state.show_right_explorer = true;
        state.explorer.active_tab = ExplorerTab::Cua;
        run_frame(&ctx, &mut state, Vec::new());

        // Cycle focus through all 4 pane types uniformly.
        let mut seen = Vec::new();
        for _ in 0..4 {
            let cur = state.split_layout.as_ref().unwrap().active_pane;
            seen.push(cur);
            state.focus_next_split_pane(1);
        }
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 4);

        // 2. Two browser tabs side-by-side stream screencasts for both tabs simultaneously.
        state.apply_split_preset_contents(
            vec![
                PaneContent::browser(Some("br-1".into())),
                PaneContent::browser(Some("br-2".into())),
            ],
            SplitPreset::SideBySide,
        );
        assert!(!state.split_has_agent_pane());
        run_frame(&ctx, &mut state, Vec::new());
        let mut latest_screencasts: Option<Vec<String>> = None;
        while let Ok(cmd) = browser_cmds.try_recv() {
            if let BrowserCommand::SetScreencasts { browser_ids } = cmd {
                latest_screencasts = Some(browser_ids);
            }
        }
        assert_eq!(
            latest_screencasts,
            Some(vec!["br-1".to_owned(), "br-2".to_owned()])
        );

        // 3. Two terminals side-by-side render cleanly without an agent composer.
        state.apply_split_preset_contents(
            vec![
                PaneContent::terminal(Some("term-1".into()), Some("ws-1".into())),
                PaneContent::terminal(Some("term-2".into()), Some("ws-1".into())),
            ],
            SplitPreset::SideBySide,
        );
        assert!(!state.split_has_agent_pane());
        run_frame(&ctx, &mut state, Vec::new());

        // 4. Drag-to-split from standalone Browser view onto Right edge with Terminal, then close pane.
        state.unsplit_to_content(Some(PaneContent::browser(Some("br-1".into()))));
        assert_eq!(state.active_view, ActiveView::Browser);
        assert!(!state.is_split());
        state.drop_content_into_split(
            PaneContent::terminal(Some("term-1".into()), Some("ws-1".into())),
            None,
            SplitDropZone::Right,
        );
        assert_eq!(state.active_view, ActiveView::Conversation);
        assert!(state.is_split());
        let term_pane = state
            .split_layout
            .as_ref()
            .unwrap()
            .pane_for_terminal("term-1")
            .unwrap();
        let browser_pane = state
            .split_layout
            .as_ref()
            .unwrap()
            .pane_for_browser("br-1")
            .unwrap();
        // Closing the browser pane exits split mode into the remaining terminal view.
        state.close_split_pane(browser_pane);
        assert!(!state.is_split());
        assert_eq!(state.active_view, ActiveView::Terminal);
        assert_eq!(state.terminal_tabs.selected.as_deref(), Some("term-1"));
        let _ = term_pane;
    }

    fn unified_split_fixture() -> (
        egui::Context,
        AppState,
        tokio::sync::mpsc::UnboundedReceiver<crate::client::UiCommand>,
        tokio::sync::mpsc::UnboundedReceiver<crate::browser::BrowserCommand>,
    ) {
        use crate::browser::{BrowserHandle, BrowserTabSummary};
        use crate::client::DaemonClientHandle;
        use crate::plugins::PluginListItem;
        use crate::protocol::{TerminalInfo, WorkspaceDescriptor};

        let ctx = egui::Context::default();
        crate::ui::accept_slow_clicks(&ctx);
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            ThemeKind::PaseoDark,
            fastframe_text::detect(),
            None,
            AppConfig::default(),
        );
        state.config.animate_interface = false;
        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (_, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
        state.connection = ConnectionState::Connected(Default::default());
        state.workspaces.insert(
            "ws-1".into(),
            WorkspaceDescriptor {
                id: "ws-1".into(),
                name: "main".into(),
                workspace_directory: Some("/tmp/ws".into()),
                ..Default::default()
            },
        );
        state.selected_workspace_id = Some("ws-1".into());
        state.plugins.push(PluginListItem {
            id: crate::cua::PLUGIN.into(),
            name: Some("CUA Driver".into()),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
        for (id, title) in [("ag-0", "Main Agent"), ("ag-1", "Helper Agent")] {
            let snap = AgentSnapshot {
                id: id.into(),
                provider: "claude".into(),
                cwd: "/tmp/ws".into(),
                status: "idle".into(),
                workspace_id: Some("ws-1".into()),
                title: Some(title.into()),
                ..Default::default()
            };
            state.agents.insert(id.into(), AgentEntry::from_snapshot(snap, None));
            state.open_tabs.push(id.into());
        }
        state.rebuild_sorted_agents();
        state.rebuild_sorted_workspaces();
        state.select_agent("ag-0".into());

        state.terminal_tabs.workspace = Some("ws-1".into());
        state.terminal_tabs.cwd = Some("/tmp/ws".into());
        state.terminal_tabs.listed = true;
        state.terminal_tabs.entries = vec![
            TerminalInfo {
                id: "term-1".into(),
                name: "ShellOne".into(),
                title: Some("ShellOne".into()),
                cwd: "/tmp/ws".into(),
                is_script: Some(false),
                handoff: None,
            },
            TerminalInfo {
                id: "term-2".into(),
                name: "ShellTwo".into(),
                title: Some("ShellTwo".into()),
                cwd: "/tmp/ws".into(),
                is_script: Some(false),
                handoff: None,
            },
        ];
        state.terminal_tabs.selected = Some("term-1".into());

        let (handle, browser_cmds) = BrowserHandle::for_tests();
        state.browser.handle = Some(handle);
        state.browser.tabs = vec![
            BrowserTabSummary {
                browser_id: "br-1".into(),
                workspace_id: "ws-1".into(),
                url: "http://localhost:3000/".into(),
                title: "WebApp".into(),
                ..BrowserTabSummary::default()
            },
            BrowserTabSummary {
                browser_id: "br-2".into(),
                workspace_id: "ws-1".into(),
                url: "http://localhost:8080/docs".into(),
                title: "DocsPage".into(),
                ..BrowserTabSummary::default()
            },
        ];
        state.browser.selected_tab_id = Some("br-1".into());
        (ctx, state, cmd_rx, browser_cmds)
    }

    fn run_frame_shapes(
        ctx: &egui::Context,
        state: &mut AppState,
        events: Vec<egui::Event>,
    ) -> Vec<egui::epaint::ClippedShape> {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 820.0))),
            time: Some(ctx.input(|i| i.time) + 1.0 / 60.0),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| render_app(ui, state));
        out.textures_delta.clear();
        out.shapes
    }

    fn find_tab_text_center(
        state: &AppState,
        shapes: &[egui::epaint::ClippedShape],
        needle: &str,
    ) -> Pos2 {
        let min_y = crate::ui::titlebar::top_offset(state);
        let max_y = min_y + crate::ui::sidebar::BAR_HEIGHT;
        shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t)
                    if t.galley.text() == needle && t.pos.y >= min_y && t.pos.y <= max_y =>
                {
                    let visible = t.visual_bounding_rect().intersect(s.clip_rect);
                    (visible.width() > 2.0 && visible.height() > 2.0).then(|| visible.center())
                }
                _ => None,
            })
            .unwrap_or_else(|| {
                panic!("expected visible tab label {needle:?} in y=[{min_y}, {max_y}]")
            })
    }

    fn simulate_drag(ctx: &egui::Context, state: &mut AppState, from: Pos2, to: Pos2) {
        let mods = egui::Modifiers::NONE;
        run_frame_shapes(ctx, state, vec![egui::Event::PointerMoved(from)]);
        run_frame_shapes(
            ctx,
            state,
            vec![egui::Event::PointerButton {
                pos: from,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: mods,
            }],
        );
        let mid = from.lerp(to, 0.35);
        run_frame_shapes(ctx, state, vec![egui::Event::PointerMoved(mid)]);
        run_frame_shapes(ctx, state, vec![egui::Event::PointerMoved(to)]);
        assert!(
            crate::ui::tab_drag::is_active(ctx),
            "drag from {from:?} to {to:?} should be active before release"
        );
        run_frame_shapes(
            ctx,
            state,
            vec![egui::Event::PointerButton {
                pos: to,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: mods,
            }],
        );
        run_frame_shapes(ctx, state, Vec::new());
    }

    #[test]
    fn pointer_drag_to_split_works_for_all_tab_types_and_pairwise_combinations() {
        use crate::state::{ActiveView, ExplorerTab};

        let (ctx, mut state, _cmd_rx, _br_rx) = unified_split_fixture();
        state.show_left_sidebar = false;
        state.show_right_explorer = true;
        // Wide enough for the names of the tabs.
        state.right_explorer_width = 480.0;
        state.explorer.active_tab = ExplorerTab::Cua;
        let right_edge = Pos2::new(820.0, 400.0);

        // 1-3 & 5 test dragging terminal tabs from the top tab bar (shown when libghostty-vt is built).
        #[cfg(hexu_ui_ghostty)]
        {
            // 1. Drag Terminal tab ("ShellOne") onto Agent conversation right edge -> Agent + Terminal.
            let shapes = run_frame_shapes(&ctx, &mut state, Vec::new());
            let shell1_pos = find_tab_text_center(&state, &shapes, "ShellOne");
            simulate_drag(&ctx, &mut state, shell1_pos, right_edge);
            assert!(state.is_split_visible());
            assert!(state.split_layout.as_ref().unwrap().pane_for_agent("ag-0").is_some());
            assert!(state.split_layout.as_ref().unwrap().pane_for_terminal("term-1").is_some());

            // 2. From single Terminal view ("ShellOne"), drag Terminal tab ("ShellTwo") onto right edge -> Terminal + Terminal.
            state.unsplit_to_content(Some(PaneContent::terminal(Some("term-1".into()), Some("ws-1".into()))));
            assert_eq!(state.active_view, ActiveView::Terminal);
            let shapes = run_frame_shapes(&ctx, &mut state, Vec::new());
            let shell2_pos = find_tab_text_center(&state, &shapes, "ShellTwo");
            simulate_drag(&ctx, &mut state, shell2_pos, right_edge);
            assert!(state.is_split_visible());
            assert!(state.split_layout.as_ref().unwrap().pane_for_terminal("term-1").is_some());
            assert!(state.split_layout.as_ref().unwrap().pane_for_terminal("term-2").is_some());

            // 3. From single Terminal view ("ShellOne"), drag Browser tab ("WebApp") onto right edge -> Terminal + Browser.
            state.unsplit_to_content(Some(PaneContent::terminal(Some("term-1".into()), Some("ws-1".into()))));
            let shapes = run_frame_shapes(&ctx, &mut state, Vec::new());
            let webapp_pos = find_tab_text_center(&state, &shapes, "WebApp");
            simulate_drag(&ctx, &mut state, webapp_pos, right_edge);
            assert!(state.is_split_visible());
            assert!(state.split_layout.as_ref().unwrap().pane_for_terminal("term-1").is_some());
            assert!(state.split_layout.as_ref().unwrap().pane_for_browser("br-1").is_some());
        }

        // 4. From single Browser view ("WebApp"), drag CUA tab from Right Explorer onto right edge -> Browser + CUA.
        state.unsplit_to_content(Some(PaneContent::browser(Some("br-1".into()))));
        assert_eq!(state.active_view, ActiveView::Browser);
        let shapes = run_frame_shapes(&ctx, &mut state, Vec::new());
        let cua_pos = find_tab_text_center(&state, &shapes, "Computer Use");
        simulate_drag(&ctx, &mut state, cua_pos, right_edge);
        assert!(state.is_split_visible());
        assert!(state.split_layout.as_ref().unwrap().pane_for_browser("br-1").is_some());
        assert!(state.split_layout.as_ref().unwrap().pane_for_cua().is_some());

        // 5. From single Terminal view ("ShellOne"), drag Agent tab ("Main Agent") onto right edge -> Terminal + Agent.
        // Verifies DragSnapshot preserves ActiveView::Terminal across press-selection and discard passes.
        state.unsplit_to_content(Some(PaneContent::terminal(Some("term-1".into()), Some("ws-1".into()))));
        assert_eq!(state.active_view, ActiveView::Terminal);
        let shapes = run_frame_shapes(&ctx, &mut state, Vec::new());
        let agent_pos = find_tab_text_center(&state, &shapes, "Main Agent");
        simulate_drag(&ctx, &mut state, agent_pos, right_edge);
        assert!(state.is_split_visible());
        assert!(
            state.split_layout.as_ref().unwrap().pane_for_terminal("term-1").is_some(),
            "terminal view must stay on the left when dragging an agent tab onto it"
        );
        assert!(state.split_layout.as_ref().unwrap().pane_for_agent("ag-0").is_some());

        // 6. From single Agent view ("Main Agent"), drag CUA tab onto right edge -> CUA + Agent.
        state.unsplit_all(Some("ag-0".into()));
        let shapes = run_frame_shapes(&ctx, &mut state, Vec::new());
        let cua_pos = find_tab_text_center(&state, &shapes, "Computer Use");
        simulate_drag(&ctx, &mut state, cua_pos, right_edge);
        assert!(state.is_split_visible());
        assert!(state.split_layout.as_ref().unwrap().pane_for_agent("ag-0").is_some());
        assert!(state.split_layout.as_ref().unwrap().pane_for_cua().is_some());

        // 7. From single Agent view ("Main Agent"), drag Browser tab ("WebApp") onto right edge -> Agent + Browser.
        state.unsplit_all(Some("ag-0".into()));
        let shapes = run_frame_shapes(&ctx, &mut state, Vec::new());
        let webapp_pos = find_tab_text_center(&state, &shapes, "WebApp");
        simulate_drag(&ctx, &mut state, webapp_pos, right_edge);
        assert!(state.is_split_visible());
        assert!(state.split_layout.as_ref().unwrap().pane_for_agent("ag-0").is_some());
        assert!(state.split_layout.as_ref().unwrap().pane_for_browser("br-1").is_some());
    }

    #[test]
    fn split_actions_shortcuts_and_no_agent_splits_work_uniformly() {
        use crate::state::ActiveView;

        let (ctx, mut state, _cmd_rx, _br_rx) = unified_split_fixture();

        // 1. Right-clicking "Split right" on a Terminal tab already in a split actually splits that pane.
        state.apply_split_preset_contents(
            vec![
                PaneContent::agent("ag-0"),
                PaneContent::terminal(Some("term-1".into()), Some("ws-1".into())),
            ],
            SplitPreset::SideBySide,
        );
        assert_eq!(state.split_layout.as_ref().unwrap().pane_ids().len(), 2);
        state.split_content_tab(
            PaneContent::terminal(Some("term-1".into()), Some("ws-1".into())),
            SplitAxis::Vertical,
        );
        assert_eq!(
            state.split_layout.as_ref().unwrap().pane_ids().len(),
            3,
            "splitting a terminal tab already in a split pane must add a 3rd pane"
        );

        // 2. While viewing standalone Terminal with a hidden background Conversation split,
        // Ctrl+\ splits the visible Terminal rather than hijacking the hidden split.
        state.active_view = ActiveView::Terminal;
        state.terminal_tabs.selected = Some("term-1".into());
        run_frame_shapes(&ctx, &mut state, Vec::new());
        #[cfg(hexu_ui_ghostty)]
        assert!(
            state.terminal_has_focus(&ctx),
            "standalone terminal should have keyboard focus"
        );
        run_frame_shapes(
            &ctx,
            &mut state,
            vec![egui::Event::Key {
                key: egui::Key::Backslash,
                physical_key: Some(egui::Key::Backslash),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
        );
        assert!(state.is_split_visible());
        assert_eq!(state.split_layout.as_ref().unwrap().pane_ids().len(), 2);
        assert!(
            state.split_layout.as_ref().unwrap().pane_for_terminal("term-1").is_some(),
            "Ctrl+\\ while viewing Terminal must split that Terminal"
        );

        // 3. Closing the Agent tab in [Agent | Terminal] collapses cleanly to ActiveView::Terminal.
        state.apply_split_preset_contents(
            vec![
                PaneContent::agent("ag-0"),
                PaneContent::terminal(Some("term-1".into()), Some("ws-1".into())),
            ],
            SplitPreset::SideBySide,
        );
        state.close_tab("ag-0");
        assert!(!state.is_split());
        assert_eq!(state.active_view, ActiveView::Terminal);
        assert_eq!(state.terminal_tabs.selected.as_deref(), Some("term-1"));

        // 4. Right-clicking an Agent tab while viewing Terminal splits [Terminal | Agent].
        state.select_agent("ag-1".into());
        state.active_view = ActiveView::Terminal;
        state.terminal_tabs.selected = Some("term-1".into());
        state.split_content_tab(PaneContent::agent("ag-1"), SplitAxis::Horizontal);
        assert!(state.is_split_visible());
        assert!(state.split_layout.as_ref().unwrap().pane_for_terminal("term-1").is_some());
        assert!(state.split_layout.as_ref().unwrap().pane_for_agent("ag-1").is_some());

        // 5. Splits work cleanly even with zero agents (Terminal + Browser, Terminal + Terminal, Browser + CUA).
        state.agents.clear();
        state.open_tabs.clear();
        state.selected_agent_id = None;
        state.unsplit_to_content(Some(PaneContent::terminal(Some("term-1".into()), Some("ws-1".into()))));
        state.split_active(SplitAxis::Horizontal, None);
        assert!(state.is_split_visible());
        assert!(state.split_layout.as_ref().unwrap().pane_for_terminal("term-1").is_some());
        #[cfg(hexu_ui_ghostty)]
        assert!(
            state.split_layout.as_ref().unwrap().pane_for_terminal("term-2").is_some(),
            "with no agents, splitting Terminal 1 should pair it with unshown Terminal 2"
        );
        #[cfg(not(hexu_ui_ghostty))]
        assert!(
            state.split_layout.as_ref().unwrap().pane_for_browser("br-1").is_some(),
            "without ghostty terminal tabs, splitting pairs with unshown Browser 1"
        );
        run_frame_shapes(&ctx, &mut state, Vec::new());

        state.apply_split_preset_contents(
            vec![
                PaneContent::browser(Some("br-1".into())),
                PaneContent::cua(Some("ws-1".into())),
            ],
            SplitPreset::SideBySide,
        );
        assert!(state.is_split_visible());
        assert!(!state.split_has_agent_pane());
        run_frame_shapes(&ctx, &mut state, Vec::new());
    }

    #[cfg(hexu_ui_ghostty)]
    #[test]
    fn split_terminal_focus_routes_to_active_pane_and_surrenders_on_blur() {
        let (ctx, mut state, _cmd_rx, _br_rx) = unified_split_fixture();
        state.apply_split_preset_contents(
            vec![
                PaneContent::terminal(Some("term-1".into()), Some("ws-1".into())),
                PaneContent::terminal(Some("term-2".into()), Some("ws-1".into())),
            ],
            SplitPreset::SideBySide,
        );
        let p1 = state.split_layout.as_ref().unwrap().pane_for_terminal("term-1").unwrap();
        let p2 = state.split_layout.as_ref().unwrap().pane_for_terminal("term-2").unwrap();
        state.focus_split_pane(p1);
        run_frame_shapes(&ctx, &mut state, Vec::new());
        run_frame_shapes(&ctx, &mut state, Vec::new());

        let focus1 = state.split_terminal_docks.get(&p1).and_then(|d| d.focus).unwrap();
        let focus2 = state.split_terminal_docks.get(&p2).and_then(|d| d.focus).unwrap();
        assert!(ctx.memory(|m| m.has_focus(focus1)), "pane 1 terminal must have focus");
        assert!(!ctx.memory(|m| m.has_focus(focus2)), "inactive pane 2 terminal must not have focus");

        // Switching focus to pane 2 routes keyboard focus to pane 2 and surrenders pane 1.
        state.focus_split_pane(p2);
        run_frame_shapes(&ctx, &mut state, Vec::new());
        run_frame_shapes(&ctx, &mut state, Vec::new());
        assert!(ctx.memory(|m| m.has_focus(focus2)), "pane 2 terminal must gain focus on switch");
        assert!(!ctx.memory(|m| m.has_focus(focus1)), "pane 1 terminal must surrender focus");

        // Ctrl+Shift+\ while pane 2 terminal is focused splits vertically into 3 panes,
        // Ctrl+Shift+W closes the active pane, and Ctrl+Alt+\ unsplits.
        run_frame_shapes(
            &ctx,
            &mut state,
            vec![egui::Event::Key {
                key: egui::Key::Backslash,
                physical_key: Some(egui::Key::Backslash),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            }],
        );
        assert_eq!(state.split_layout.as_ref().unwrap().pane_ids().len(), 3);

        // Focus back to terminal pane 2 and close it via Ctrl+Shift+W.
        state.focus_split_pane(p2);
        run_frame_shapes(&ctx, &mut state, Vec::new());
        assert!(state.terminal_has_focus(&ctx));
        run_frame_shapes(
            &ctx,
            &mut state,
            vec![egui::Event::Key {
                key: egui::Key::W,
                physical_key: Some(egui::Key::W),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            }],
        );
        assert_eq!(state.split_layout.as_ref().unwrap().pane_ids().len(), 2);

        // Focus terminal pane 1 and unsplit via Ctrl+Alt+\.
        state.focus_split_pane(p1);
        run_frame_shapes(&ctx, &mut state, Vec::new());
        assert!(state.terminal_has_focus(&ctx));
        run_frame_shapes(
            &ctx,
            &mut state,
            vec![egui::Event::Key {
                key: egui::Key::Backslash,
                physical_key: Some(egui::Key::Backslash),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND | egui::Modifiers::ALT,
            }],
        );
        assert!(!state.is_split());
        assert_eq!(state.active_view, crate::state::ActiveView::Terminal);
    }

    fn find_pane_header_text_center(
        state: &AppState,
        shapes: &[egui::epaint::ClippedShape],
        needle: &str,
        min_x: f32,
    ) -> Pos2 {
        // Split pane headers sit below the custom titlebar and top tab bar.
        let min_y = crate::ui::titlebar::top_offset(state) + crate::ui::sidebar::BAR_HEIGHT;
        shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t)
                    if t.galley.text() == needle && t.pos.y >= min_y && t.pos.x >= min_x =>
                {
                    let visible = t.visual_bounding_rect().intersect(s.clip_rect);
                    (visible.width() > 2.0 && visible.height() > 2.0).then(|| visible.center())
                }
                _ => None,
            })
            .unwrap_or_else(|| {
                panic!("expected pane header label {needle:?} at x >= {min_x}, y >= {min_y}")
            })
    }

    fn has_text(shapes: &[egui::epaint::ClippedShape], needle: &str) -> bool {
        shapes.iter().any(|s| match &s.shape {
            egui::Shape::Text(t) => t.galley.text() == needle,
            _ => false,
        })
    }

    #[test]
    fn dragging_split_pane_headers_swaps_and_repositions_all_pane_types_cleanly() {
        let (ctx, mut state, _cmd_rx, _br_rx) = unified_split_fixture();
        state.show_left_sidebar = false;
        state.show_right_explorer = false;

        // Build a 2x2 grid with all 4 content types:
        // Top row: [Agent("ag-0") | Terminal("term-1")]
        // Bottom row: [Browser("br-1") | CUA]
        state.apply_split_preset_contents(
            vec![
                PaneContent::agent("ag-0"),
                PaneContent::terminal(Some("term-1".into()), Some("ws-1".into())),
                PaneContent::browser(Some("br-1".into())),
                PaneContent::cua(Some("ws-1".into())),
            ],
            SplitPreset::Grid2x2,
        );
        let shapes = run_frame_shapes(&ctx, &mut state, Vec::new());

        // 1. Drag Terminal pane header onto Browser pane Center -> swaps Terminal and Browser!
        let term_hdr = find_pane_header_text_center(&state, &shapes, "ShellOne", 600.0);
        let browser_hdr = find_pane_header_text_center(&state, &shapes, "WebApp", 0.0);
        let browser_center = Pos2::new(browser_hdr.x + 260.0, browser_hdr.y + 150.0);
        let term_pane_before = state.split_layout.as_ref().unwrap().pane_for_terminal("term-1").unwrap();
        let browser_pane_before = state.split_layout.as_ref().unwrap().pane_for_browser("br-1").unwrap();

        // Mid-drag check: verifies drag ghost and "Swap panes" overlay render visibly.
        let mods = egui::Modifiers::NONE;
        run_frame_shapes(&ctx, &mut state, vec![egui::Event::PointerMoved(term_hdr)]);
        run_frame_shapes(
            &ctx,
            &mut state,
            vec![egui::Event::PointerButton {
                pos: term_hdr,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: mods,
            }],
        );
        run_frame_shapes(&ctx, &mut state, vec![egui::Event::PointerMoved(term_hdr.lerp(browser_center, 0.3))]);
        let hover_shapes = run_frame_shapes(&ctx, &mut state, vec![egui::Event::PointerMoved(browser_center)]);
        assert_eq!(crate::ui::tab_drag::dragged_pane(&ctx), Some(term_pane_before));
        assert!(has_text(&hover_shapes, "Swap panes"), "center hover should display Swap panes preview");
        run_frame_shapes(
            &ctx,
            &mut state,
            vec![egui::Event::PointerButton {
                pos: browser_center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: mods,
            }],
        );
        run_frame_shapes(&ctx, &mut state, Vec::new());

        let layout = state.split_layout.as_ref().unwrap();
        assert_eq!(layout.pane_ids().len(), 4, "swap must not duplicate panes");
        assert_eq!(layout.pane_for_terminal("term-1"), Some(browser_pane_before));
        assert_eq!(layout.pane_for_browser("br-1"), Some(term_pane_before));
        assert_eq!(layout.active_pane, browser_pane_before);

        // 2. Drag CUA pane header onto itself -> clean no-op with no drop preview.
        let shapes = run_frame_shapes(&ctx, &mut state, Vec::new());
        let cua_pane_before = state.split_layout.as_ref().unwrap().pane_for_cua().unwrap();
        let cua_hdr = find_pane_header_text_center(&state, &shapes, "Computer Use", 600.0);
        let cua_self = Pos2::new(cua_hdr.x + 80.0, cua_hdr.y + 120.0);
        let snapshot_before_self_drag = state.split_layout.clone();
        run_frame_shapes(&ctx, &mut state, vec![egui::Event::PointerMoved(cua_hdr)]);
        run_frame_shapes(
            &ctx,
            &mut state,
            vec![egui::Event::PointerButton {
                pos: cua_hdr,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: mods,
            }],
        );
        let self_hover_shapes = run_frame_shapes(&ctx, &mut state, vec![egui::Event::PointerMoved(cua_self)]);
        assert_eq!(crate::ui::tab_drag::dragged_pane(&ctx), Some(cua_pane_before));
        assert!(!has_text(&self_hover_shapes, "Swap panes"));
        assert!(!has_text(&self_hover_shapes, "Move left"));
        run_frame_shapes(
            &ctx,
            &mut state,
            vec![egui::Event::PointerButton {
                pos: cua_self,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: mods,
            }],
        );
        run_frame_shapes(&ctx, &mut state, Vec::new());
        assert_eq!(
            state.split_layout.as_ref().unwrap().root,
            snapshot_before_self_drag.as_ref().unwrap().root,
            "dropping a pane onto itself must be a no-op"
        );

        // 3. Drag CUA pane header onto Agent pane's Left edge -> moves CUA left of Agent,
        // collapses CUA's old bottom-row parent split cleanly, and never duplicates panes.
        let shapes = run_frame_shapes(&ctx, &mut state, Vec::new());
        let cua_hdr = find_pane_header_text_center(&state, &shapes, "Computer Use", 600.0);
        let agent_hdr = find_pane_header_text_center(&state, &shapes, "Main Agent", 0.0);
        let agent_left_edge = Pos2::new(36.0, agent_hdr.y + 120.0);
        run_frame_shapes(&ctx, &mut state, vec![egui::Event::PointerMoved(cua_hdr)]);
        run_frame_shapes(
            &ctx,
            &mut state,
            vec![egui::Event::PointerButton {
                pos: cua_hdr,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: mods,
            }],
        );
        run_frame_shapes(&ctx, &mut state, vec![egui::Event::PointerMoved(cua_hdr.lerp(agent_left_edge, 0.4))]);
        let edge_shapes = run_frame_shapes(&ctx, &mut state, vec![egui::Event::PointerMoved(agent_left_edge)]);
        assert_eq!(crate::ui::tab_drag::dragged_pane(&ctx), Some(cua_pane_before));
        assert!(has_text(&edge_shapes, "Move left"), "left-edge hover should display Move left preview");
        run_frame_shapes(
            &ctx,
            &mut state,
            vec![egui::Event::PointerButton {
                pos: agent_left_edge,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: mods,
            }],
        );
        run_frame_shapes(&ctx, &mut state, Vec::new());

        let layout = state.split_layout.as_ref().unwrap();
        assert_eq!(layout.pane_ids().len(), 4, "repositioning must keep exactly 4 panes");
        let cua_pane = layout.pane_for_cua().unwrap();
        let agent_pane = layout.pane_for_agent("ag-0").unwrap();
        let ids = layout.pane_ids();
        assert_eq!(ids[0], cua_pane, "CUA should now be the leftmost pane before Agent");
        assert_eq!(ids[1], agent_pane, "Agent should immediately follow CUA");
        assert_eq!(layout.active_pane, cua_pane);

        // 4. Verify Right, Top, and Bottom pane-to-pane repositioning on a 2-pane [Agent | Terminal] split.
        state.apply_split_preset_contents(
            vec![
                PaneContent::agent("ag-0"),
                PaneContent::terminal(Some("term-1".into()), Some("ws-1".into())),
            ],
            SplitPreset::SideBySide,
        );
        let p_ag = state.split_layout.as_ref().unwrap().pane_for_agent("ag-0").unwrap();
        let p_term = state.split_layout.as_ref().unwrap().pane_for_terminal("term-1").unwrap();

        // Move Agent to Right of Terminal -> [Terminal | Agent]
        state.drop_pane_into_split(p_ag, p_term, crate::tabs_layout::SplitDropZone::Right);
        let layout = state.split_layout.as_ref().unwrap();
        assert_eq!(layout.pane_ids(), vec![p_term, p_ag]);
        assert!(matches!(layout.root, SplitNode::Split { axis: SplitAxis::Horizontal, .. }));

        // Move Terminal to Bottom of Agent -> [Agent / Terminal]
        state.drop_pane_into_split(p_term, p_ag, crate::tabs_layout::SplitDropZone::Bottom);
        let layout = state.split_layout.as_ref().unwrap();
        assert_eq!(layout.pane_ids(), vec![p_ag, p_term]);
        assert!(matches!(layout.root, SplitNode::Split { axis: SplitAxis::Vertical, .. }));

        // Move Terminal to Top of Agent -> [Terminal / Agent]
        state.drop_pane_into_split(p_term, p_ag, crate::tabs_layout::SplitDropZone::Top);
        let layout = state.split_layout.as_ref().unwrap();
        assert_eq!(layout.pane_ids(), vec![p_term, p_ag]);
        assert!(matches!(layout.root, SplitNode::Split { axis: SplitAxis::Vertical, .. }));
    }
}
