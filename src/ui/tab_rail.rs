use crate::flow;
use crate::icons::Icon;
use crate::keybindings::ShortcutAction;
use crate::motion::{self, ZenControl};
use crate::pane::{self, Pane};
use crate::state::{ActiveView, AppState, CommandScope, ConnectionState};
use crate::theme::{Palette, ui_row};
use crate::ui::sidebar::{BAR_HEIGHT, ICON_COLUMN_X, bar_center};
use crate::ui::widgets::{ButtonKind, IconButton, TextButton, pulse_phase, tooltip};
use crate::ui::{
    CARD_MARGIN, across, arena, browser, cua, overview, palette_keys, spydr, tabs, terminal, vibe,
    widgets,
};
use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};

/// Paints a fade over `rect`, from `left` to `right`.
pub(super) fn paint_fade(ui: &Ui, rect: Rect, left: Color32, right: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), left);
    mesh.colored_vertex(rect.right_top(), right);
    mesh.colored_vertex(rect.left_bottom(), left);
    mesh.colored_vertex(rect.right_bottom(), right);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    ui.painter().add(egui::Shape::mesh(mesh));
}

/// Computes a retention key for [`Pane::Chrome`] covering every state read by `show_tab_rail`.
pub(super) fn chrome_rail_key(
    state: &AppState,
    tabs_on_left: bool,
    width: f32,
    chrome: f32,
    shell_right: f32,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = widgets::FxHasher::default();
    std::mem::discriminant(&state.active_view).hash(&mut h);
    state.selected_agent_id.hash(&mut h);
    state.selected_workspace_id.hash(&mut h);
    state.show_left_sidebar.hash(&mut h);
    state.show_right_explorer.hash(&mut h);
    state.focus_mode.hash(&mut h);
    tabs_on_left.hash(&mut h);
    state.is_split().hash(&mut h);
    state.block_details.is_some().hash(&mut h);
    overview::is_open(state).hash(&mut h);
    state.update_ready.hash(&mut h);
    state.yolo_mode.hash(&mut h);
    state.vibe.is_running().hash(&mut h);
    state.config.zen_mode.hash(&mut h);
    state.command_center.open.hash(&mut h);
    state.browser.handle.is_some().hash(&mut h);
    state.browser.active_isolated_profile.is_some().hash(&mut h);
    state.browser.tabs.len().hash(&mut h);
    state.browser.selected_tab_id.hash(&mut h);
    for tab in &state.browser.tabs {
        tab.browser_id.hash(&mut h);
        tab.title.hash(&mut h);
        tab.url.hash(&mut h);
    }
    state.terminal_tabs.entries.len().hash(&mut h);
    state.terminal_tabs.selected.hash(&mut h);
    state.terminal_tabs.creating.hash(&mut h);
    for entry in &state.terminal_tabs.entries {
        entry.id.hash(&mut h);
        entry.name.hash(&mut h);
    }
    state.config.builtin_plugin_uis.use_agent_arena().hash(&mut h);
    state
        .arena
        .is_pinned_for_active(state.selected_workspace_id.as_deref())
        .hash(&mut h);
    state.has_spydr_tab().hash(&mut h);
    state.has_cua_tab().hash(&mut h);
    state.cua_available().hash(&mut h);
    state.cua.tab_open.hash(&mut h);
    state.cua.tab_dismissed.hash(&mut h);
    state.cua_tab_title().hash(&mut h);
    state.daemon_url.hash(&mut h);
    matches!(state.connection, ConnectionState::Connected(_)).hash(&mut h);
    state.selected_directory().hash(&mut h);
    state.open_tabs.len().hash(&mut h);
    width.to_bits().hash(&mut h);
    chrome.to_bits().hash(&mut h);
    shell_right.to_bits().hash(&mut h);
    h.finish()
}

/// Paint-order index where tabs start (after buttons).
pub(super) fn show_tab_rail(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    tabs_on_left: bool,
    shell_right: f32,
    id: egui::Id,
) -> egui::layers::ShapeIdx {
    let chrome = state.zen_panels.tabs();
    let flying = state.zen_panels.flying();
    let in_zen = state.zen_panels.in_zen();
    let size = Vec2::new(ui.available_width(), BAR_HEIGHT);
    let (bar, _) = ui.allocate_exact_size(size, Sense::hover());
    let cy = bar_center(ui, bar);
    let mut left = bar.left() + 8.0;
    let panel_controls = (chrome < 1.0).then(|| motion::mark(ui));
    let sidebar_hidden = !state.show_left_sidebar || state.focus_mode || in_zen;
    if sidebar_hidden && chrome > 0.0 {
        let sidebar_key = state.config.keybindings.display_for(ShortcutAction::ToggleSidebar);
        let show = IconButton::new(Icon::PanelLeft, "Show sidebar").shortcut(&sidebar_key);
        let center = Pos2::new(bar.left() + ICON_COLUMN_X, cy);
        if show
            .show_at(ui, p, center, id.with("show_sidebar"))
            .clicked()
        {
            state.focus_mode = false;
            state.show_left_sidebar = true;
        }
        left += 36.0;
    }
    if !state.show_left_sidebar && !state.focus_mode && chrome > 0.0 {
        let (icon, label) = if tabs_on_left {
            (Icon::Rows2, "Move tabs to top")
        } else {
            (Icon::Columns2, "Move tabs to left sidebar")
        };
        if IconButton::new(icon, label)
            .active(tabs_on_left)
            .show_at(ui, p, Pos2::new(left + 14.0, cy), id.with("tab_placement"))
            .clicked()
        {
            state.config.tabs_on_left = !tabs_on_left;
            state.config.save();
            ui.ctx().request_discard("tab placement changed");
        }
        left += 30.0;
    }

    let mut right = bar.right() - 8.0 - 14.0;
    let explorer_open = state.show_right_explorer && !state.focus_mode;
    let explorer_tip = if explorer_open {
        "Hide explorer"
    } else {
        "Show explorer"
    };
    let explorer_key = state.config.keybindings.display_for(ShortcutAction::ToggleExplorer);
    let explorer = IconButton::new(Icon::PanelRight, explorer_tip)
        .shortcut(&explorer_key)
        .active(explorer_open);
    if chrome > 0.0
        && explorer
        .show_at(ui, p, Pos2::new(right, cy), id.with("explorer"))
        .clicked()
    {
        state.focus_mode = false;
        state.show_right_explorer = !explorer_open;
        if state.show_right_explorer {
            state.sync_explorer_for_selected();
        }
    }
    if let Some(from) = panel_controls {
        flow::fade_since(ui, from, chrome);
    }
    right -= 30.0;
    let zen_right = shell_right - 8.0 - 14.0 - 30.0;
    let zen_bar = Rect::from_center_size(
        Pos2::new(zen_right - 45.0, cy),
        Vec2::new(120.0, 28.0),
    );
    if flying || in_zen {
        ui.painter().rect_filled(zen_bar, 8.0, p.surface1.gamma_multiply(state.zen_panels.bar()));
    }
    if !flying && !in_zen && sidebar_hidden {
        state.zen_panels.record_home(ZenControl::Vibe, Pos2::new(right - 30.0, cy));
        state.zen_panels.record_home(ZenControl::Zen, Pos2::new(right - 60.0, cy));
        state.zen_panels.record_home(ZenControl::Search, Pos2::new(right - 90.0, cy));
    }
    if in_zen {
        right = zen_right;
    }
    let focus = if state.focus_mode {
        IconButton::new(Icon::Minimize2, "Leave focus mode").active(true)
    } else {
        IconButton::new(Icon::Maximize2, "Focus mode")
    };
    let focus_key = state.config.keybindings.display_for(ShortcutAction::FocusMode);
    if focus
        .shortcut(&focus_key)
        .show_at(ui, p, Pos2::new(right, cy), id.with("focus"))
        .clicked()
    {
        state.focus_mode = !state.focus_mode;
    }
    if !flying && sidebar_hidden {
        right -= 30.0;
        if state.vibe.shows_dock_orb() {
            vibe::show_dock_orb(ui, state, p, Pos2::new(right, cy), id.with("vibe"));
        } else {
            let vibe_key = state.config.keybindings.display_for(ShortcutAction::VibeMode);
            let vibe_resp = IconButton::new(Icon::Disc3, "Vibe Mode. Play music.")
                .shortcut(&vibe_key)
                .active(state.vibe.is_running())
                .show_at(ui, p, Pos2::new(right, cy), id.with("vibe"));
            state.vibe.set_dock_rect(vibe_resp.rect);
            vibe::icon_menu(&vibe_resp, state);
            if vibe_resp.clicked() {
                let ctx = ui.ctx().clone();
                state.toggle_vibe_mode(&ctx);
            }
        }
        right -= 30.0;
        let zen = if state.config.zen_mode {
            IconButton::new(Icon::Leaf, "Leave Zen Mode").active(true)
        } else {
            IconButton::new(Icon::Leaf, "Zen Mode. Ink on paper and gentle transitions.")
        };
        let zen_key = state.config.keybindings.display_for(ShortcutAction::ZenMode);
        if zen
            .shortcut(&zen_key)
            .show_at(ui, p, Pos2::new(right, cy), id.with("zen"))
            .clicked()
        {
            let ctx = ui.ctx().clone();
            state.toggle_zen_mode(&ctx);
        }
        right -= 30.0;
        let pal_key = palette_keys(state);
        let palette_btn = IconButton::new(Icon::Search, "Command palette")
            .shortcut(&pal_key)
            .active(state.command_center.open);
        if palette_btn
            .show_at(ui, p, Pos2::new(right, cy), id.with("palette"))
            .clicked()
        {
            state.command_center.open_with_scope(CommandScope::All);
        }
    }

    if flying {
        let layer = egui::LayerId::new(egui::Order::Middle, egui::Id::unique("zen_control_flight"));
        let painter = ui.ctx().layer_painter(layer);
        let normal_focus = if state.show_right_explorer && !state.focus_mode {
            zen_right - state.right_explorer_width
        } else {
            zen_right
        };
        for (index, (control, icon)) in [
            (ZenControl::Vibe, Icon::Disc3),
            (ZenControl::Zen, Icon::Leaf),
            (ZenControl::Search, Icon::Search),
        ].into_iter().enumerate() {
            let beside_focus = (index + 1) as f32 * 30.0;
            let slot = Pos2::new(zen_right - beside_focus, cy);
            let fallback = Pos2::new(normal_focus - beside_focus, cy);
            let home = state.zen_panels.home(control, fallback);
            let flight = state.zen_panels.flight(control);
            let center = motion::zen_control_position(home, slot, flight);
            let mut painter = painter.clone();
            painter.set_opacity(motion::zen_control_opacity(home, slot, flight));
            let small_home = matches!(control, ZenControl::Vibe | ZenControl::Zen)
                && state.show_left_sidebar && !state.focus_mode;
            let size = if small_home { 16.0 - 2.0 * flight } else { 16.0 };
            if matches!(control, ZenControl::Vibe) && state.vibe.is_minimized() {
                vibe::paint_dock_orb_in_zen_flight(&painter, state, p, center);
            } else {
                let tint = match control {
                    ZenControl::Search if state.command_center.open => p.foreground,
                    ZenControl::Zen => p.foreground.lerp_to_gamma(p.foreground_muted, flight),
                    _ => p.foreground_muted,
                };
                if matches!(control, ZenControl::Zen) && !p.win2k && !p.winxp {
                    let mut ground = painter.clone();
                    ground.multiply_opacity(state.zen_panels.bar());
                    let rect = Rect::from_center_size(center, Vec2::splat(28.0));
                    widgets::paint_latched(&ground, p, rect, 6, widgets::selected_fill(p));
                }
                widgets::paint_icon_at(ui.ctx(), &painter, icon, center, size, tint);
            }
        }
    }
    if flying && sidebar_hidden {
        right -= 90.0;
    }
    // Without a sidebar the room for three controls is there already.
    let aside = if flying && !sidebar_hidden { 90.0 * state.zen_panels.room() } else { 0.0 };
    right -= aside;

    let in_conversation =
        state.active_view == ActiveView::Conversation && state.selected_agent_id.is_some();
    let can_split = (state.active_view == ActiveView::Conversation
        && (state.selected_agent_id.is_some() || state.is_split()))
        || matches!(state.active_view, ActiveView::Terminal | ActiveView::Browser)
        || (state.active_view == ActiveView::Cua && state.cua_available());
    // A narrow bar has room for these or for the tabs of terminals.
    if can_split && bar.width() >= ui_row(470.0) {
        right -= 30.0;
        let split_v_key = state.config.keybindings.display_for(ShortcutAction::SplitDown);
        let split_v = IconButton::new(Icon::Rows2, "Split down")
            .shortcut(&split_v_key);
        if split_v
            .show_at(ui, p, Pos2::new(right, cy), id.with("split_v"))
            .clicked()
        {
            state.split_active(crate::tabs_layout::SplitAxis::Vertical, None);
        }
        right -= 30.0;
        let split_h_key = state.config.keybindings.display_for(ShortcutAction::SplitRight);
        let split_h = IconButton::new(Icon::Columns2, "Split right")
            .shortcut(&split_h_key);
        if split_h
            .show_at(ui, p, Pos2::new(right, cy), id.with("split_h"))
            .clicked()
        {
            state.split_active(crate::tabs_layout::SplitAxis::Horizontal, None);
        }
    }
    let overview_view_width =
        bar.width() - if sidebar_hidden && !tabs_on_left { 2.0 * CARD_MARGIN } else { CARD_MARGIN };
    if in_conversation
        && !state.is_split()
        && state.block_details.is_none()
        && overview::fits(overview_view_width)
    {
        right -= 30.0;
        let shown = overview::is_open(state);
        let tip = if shown { "Hide overview" } else { "Show overview" };
        let button = IconButton::new(Icon::Summary, tip).active(shown);
        if button.show_at(ui, p, Pos2::new(right, cy), id.with("overview")).clicked() {
            overview::set_open(state, !shown);
        }
    }

    right -= 14.0 + 8.0;
    // In the classic themes the icons are below the middle of the bar.
    let beside_icons = |right: f32| Rect::from_x_y_ranges(bar.left()..=right, cy - BAR_HEIGHT * 0.5..=cy + BAR_HEIGHT * 0.5);
    if state.active_view == ActiveView::Conversation && state.is_split() {
        let area = beside_icons(right);
        let layout = egui::Layout::right_to_left(egui::Align::Center);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area).layout(layout));
        let button = TextButton::new(ButtonKind::Secondary, "Unsplit").icon(Icon::SquareMinus);
        let resp = button.show(&mut child, p);
        right -= resp.rect.width() + 8.0;
        let unsplit_key = state.config.keybindings.display_for(ShortcutAction::UnsplitAll);
        let tip_key = (!unsplit_key.is_empty()).then_some(unsplit_key.as_str());
        if tooltip(resp, p, "Return to a single pane", tip_key).clicked() {
            state.unsplit_all(None);
        }
    }
    // The sidebar has a button for it too.
    if state.update_ready && sidebar_hidden {
        let area = beside_icons(right);
        let layout = egui::Layout::right_to_left(egui::Align::Center);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area).layout(layout));
        let button = TextButton::new(ButtonKind::Primary, "Restart to update");
        let resp = button.icon(Icon::CircleArrowUp).show(&mut child, p);
        right -= resp.rect.width() + 8.0;
        let tip = "A new build is installed. You come back to this view.";
        state.restart_requested |= tooltip(resp, p, tip, None).clicked();
    }
    if state.yolo_mode && sidebar_hidden {
        if crate::motion::effect(crate::motion::Effect::StatusMotion) {
            crate::render_cache::mark_dynamic_animation();
        }
        let phase = pulse_phase(ui.input(|i| i.time));
        let area = beside_icons(right);
        let layout = egui::Layout::right_to_left(egui::Align::Center);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area).layout(layout));
        let button = TextButton::new(ButtonKind::Danger, "YOLO");
        let resp = button.icon(Icon::Zap).show(&mut child, p);
        child.painter().rect_filled(
            resp.rect,
            CornerRadius::same(6),
            p.dot_warning.gamma_multiply(0.08 + 0.22 * phase),
        );
        child.painter().rect_stroke(
            resp.rect,
            CornerRadius::same(6),
            Stroke::new(1.0, p.dot_warning.gamma_multiply(0.15 + 0.45 * phase)),
            StrokeKind::Inside,
        );
        right -= resp.rect.width() + 8.0;
        let tip = "YOLO mode is on. Auto-approves agent approval requests. Click to turn off.";
        if tooltip(resp, p, tip, None).clicked() {
            state.disable_yolo_mode();
        }
    }

    // The tabs keep the room that they have at rest while they fade.
    right += aside;
    let tabs_from = motion::mark(ui);
    if chrome == 0.0 {
        state.prefetch_hovered_tab(ui.ctx(), None);
        return tabs_from;
    }
    show_tabs(
        ui, state, p, bar, left..=right, cy, tabs_on_left, chrome >= 1.0, id,
    );
    if chrome < 1.0 {
        flow::fade_since(ui, tabs_from, chrome);
    }
    tabs_from
}

#[cfg(any(test, target_os = "ios", target_os = "android"))]
pub(super) fn show_phone_tabs(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 44.0), Sense::hover());
    let id = ui.scope_id();
    show_tabs(
        ui,
        state,
        p,
        bar,
        bar.left() + 8.0..=bar.right() - 8.0,
        bar.center().y,
        false,
        false,
        id,
    );
    widgets::hairline(ui, p);
}

#[allow(clippy::too_many_arguments)]
fn show_tabs(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    bar: Rect,
    span: std::ops::RangeInclusive<f32>,
    cy: f32,
    tabs_on_left: bool,
    retain: bool,
    id: egui::Id,
) {
    const NEW_TAB_WIDTH: f32 = 32.0;
    let (left, right) = (*span.start(), *span.end());
    let room = (right - left - NEW_TAB_WIDTH).max(0.0);
    let arenas = arena::rail(ui, state, room);
    let spydrs = if tabs_on_left {
        Default::default()
    } else {
        spydr::rail(ui, state, room - arenas.width)
    };
    let tools_width = arenas.width + spydrs.width;
    let agents = || if tabs_on_left { 0.0 } else { tabs::whole_width(ui, state, p) };
    let agents_and_terminals = || agents() + terminal::rail(ui, state, f32::INFINITY, || 0.0).width;
    let cuas = if tabs_on_left {
        Default::default()
    } else {
        cua::rail(ui, state, room - tools_width, || {
            agents_and_terminals() + browser::rail(ui, state, f32::INFINITY, || 0.0).width
        })
    };
    let browsers = browser::rail(ui, state, room - tools_width - cuas.width, agents_and_terminals);
    let terminals = terminal::rail(
        ui,
        state,
        room - tools_width - cuas.width - browsers.width,
        agents,
    );
    let reserve = terminals.width + browsers.width + cuas.width;
    let arena_right = arena::show_rail(ui, state, p, left, &arenas, cy);
    spydr::show_rail(ui, state, p, arena_right, &spydrs, cy);
    let tools_right = arena_right + spydrs.width;
    let agent_right = if tabs_on_left {
        tools_right
    } else {
        let span = tools_right..=right - NEW_TAB_WIDTH - reserve;
        if retain {
            let place = Rect::from_x_y_ranges(span.clone(), bar.y_range());
            pane::show(ui, Pane::Tabs, place, |ui| tabs::show_tabs(ui, state, p, bar, span, cy))
        } else {
            pane::paint_direct(|| tabs::show_tabs(ui, state, p, bar, span, cy))
        }
    };
    let terminal_right = terminal::show_rail(ui, state, p, agent_right, &terminals, cy);
    let browser_right = browser::show_rail(ui, state, p, terminal_right, &browsers, cy);
    let tabs_right = cua::show_rail(ui, state, p, browser_right, &cuas, cy);
    let (agent_icon, agent_label, agent_action) = if state.selected_workspace_id.is_some() {
        (Icon::Bot, "New agent", ShortcutAction::NewAgent)
    } else {
        (Icon::FolderPlus, "New workspace", ShortcutAction::NewWorkspace)
    };
    let agent_key = state.config.keybindings.display_for(agent_action);
    let new_x = tabs_right + 18.0;
    let from = motion::mark(ui);
    let menu_id = id.with("new_tab_menu");
    let menu = IconButton::new(Icon::Plus, "New tab")
        .active(egui::Popup::is_id_open(ui.ctx(), menu_id))
        .show_at(ui, p, Pos2::new(new_x, cy), id.with("new"));
    let glide = id.with(("new", &state.selected_workspace_id));
    let by = flow::toward(glide, new_x - left, 0.3) - (new_x - left);
    if by != 0.0 {
        motion::shift(ui, from, across(by), ui.clip_rect());
    }
    let can_create_terminal = cfg!(hexu_ui_ghostty)
        && matches!(state.connection, ConnectionState::Connected(_))
        && state.selected_directory().is_some()
        && !state.terminal_tabs.creating;
    let can_open_desktop = matches!(state.connection, ConnectionState::Connected(_));
    let desktop_label = if state.cua_is_remote_host() {
        "Remote desktop"
    } else {
        "Desktop"
    };
    egui::Popup::menu(&menu)
        .id(menu_id)
        .gap(4.0)
        .show(|ui| {
            ui.set_width(192.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            let agent = widgets::menu_row(
                ui,
                p,
                widgets::MenuRow {
                    icon: Some(agent_icon),
                    label: agent_label,
                    shortcut: &agent_key,
                    ..Default::default()
                },
            );
            let browser = ui.add_enabled_ui(state.browser.handle.is_some(), |ui| {
                widgets::menu_row(
                    ui,
                    p,
                    widgets::MenuRow {
                        icon: Some(Icon::Globe),
                        label: "New browser tab",
                        ..Default::default()
                    },
                )
            });
            let terminal = ui.add_enabled_ui(can_create_terminal, |ui| {
                widgets::menu_row(
                    ui,
                    p,
                    widgets::MenuRow {
                        icon: Some(Icon::SquareTerminal),
                        label: "New terminal",
                        ..Default::default()
                    },
                )
            });
            let desktop = ui.add_enabled_ui(can_open_desktop, |ui| {
                widgets::menu_row(
                    ui,
                    p,
                    widgets::MenuRow {
                        icon: Some(Icon::Monitor),
                        label: desktop_label,
                        ..Default::default()
                    },
                )
            });
            if agent.clicked() {
                ui.close();
                let ws = state.selected_workspace_id.clone();
                state.open_new_agent_in_workspace(ws);
            } else if browser.inner.clicked() {
                ui.close();
                browser::open_blank_tab(state);
            } else if terminal.inner.clicked() {
                ui.close();
                state.create_terminal_tab();
            } else if desktop.inner.clicked() {
                ui.close();
                state.open_cua_tab();
            }
        });
}
