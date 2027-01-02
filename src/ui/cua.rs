use crate::cua::{
    ActiveCanvas, CuaActiveTransport, CuaState, CuaStatus, CuaTarget, CuaTransportPreference,
    CursorReducedMotion, EffectiveTarget, InputEvent, Poll, Prerequisite, PrerequisiteState,
    PrivateDesktopIsolation, PrivateDesktopState, Screen, TargetScope, WorkspaceShareMode,
    key_keysym, redact_url_for_display,
};
use crate::icons::Icon;
use crate::pane::{self, Pane};
use crate::session::kept_scroll;
use crate::state::{ActiveView, AppState, ConnectionState};
use crate::tabs_layout::PaneContent;
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::explorer::{MARGIN, show_waiting, tab_scroll};
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, FieldStyle, IconButton, TextButton, Tone, badge, busy_button, card,
    centered_galley, checkbox, command_box, confirm_removal, copy_button, empty_state, fold_row,
    hairline, loading_mark, middle_elided_galley, muted, notice, page_column, page_header,
    paint_cached_text, paint_hover, paint_icon, paint_meter, paint_spinner, paint_truncated_text,
    segmented_control, text_field, tooltip, wrapped_galley,
};
use crate::ui::workspace_tab::{Action as RailAction, Rail, Tab as RailTab};
use egui::{
    Align, Align2, CornerRadius, Event, Layout, MouseWheelUnit, PointerButton, Pos2, Rect, Response, RichText, Role,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;
use serde_json::json;
use crate::time::Instant;

/// Short label describing the state of computer use for split pane headers and drag ghosts.
pub(crate) fn cua_pane_title(state: &AppState) -> String {
    if let Some(host) = state.cua_remote_host_label() {
        return match state.cua.status.as_ref() {
            Some(status) if status.takeover.paused => format!("Desktop · {host} · Paused"),
            _ => format!("Desktop · {host}"),
        };
    }
    match state.cua.status.as_ref() {
        Some(status) if status.takeover.paused => "Computer Use · Paused".to_owned(),
        Some(status) => match status.resolution.effective {
            EffectiveTarget::ThisComputer => "Computer Use · Local".to_owned(),
            EffectiveTarget::PrivateDesktop => "Computer Use · Desktop".to_owned(),
            EffectiveTarget::Off | EffectiveTarget::Unavailable | EffectiveTarget::Unknown => {
                "Computer Use".to_owned()
            }
        },
        None => "Computer Use".to_owned(),
    }
}

const TAB_ID: &str = "workspace_cua_desktop_tab";

fn surface_radius(p: &Palette, modern: u8) -> CornerRadius {
    if p.macos9 || p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(modern.min(4))
    } else {
        CornerRadius::same(modern)
    }
}

fn paint_canvas_placeholder(ui: &Ui, p: &Palette, area: Rect, note: &str, loading: bool) {
    let text = wrapped_galley(
        ui,
        note,
        ui_font(Weight::Regular, 13.0),
        p.foreground_muted,
        (area.width() - 24.0).max(40.0),
    );
    if loading {
        let total_h = 20.0 + 10.0 + text.size().y;
        let top = (area.center().y - total_h * 0.5).max(area.top() + 8.0);
        paint_spinner(
            ui.painter(),
            Pos2::new(area.center().x, top + 10.0),
            9.0,
            p.foreground_muted,
            ui.input(|i| i.time),
        );
        if crate::motion::effect(crate::motion::Effect::StatusMotion) {
            crate::ui::widgets::keep_animated();
        }
        let corner = Pos2::new(area.center().x - text.size().x * 0.5, top + 30.0);
        ui.painter().galley(corner.round(), text, p.foreground_muted);
    } else {
        let corner = area.center() - text.size() * 0.5;
        ui.painter().galley(corner.round(), text, p.foreground_muted);
    }
}

fn cua_rail_tooltip(state: &AppState) -> String {
    match state.cua_remote_host_label() {
        Some(host) => format!("Remote desktop on {host}"),
        None => "Desktop (Computer Use)".to_owned(),
    }
}

fn apply_rail_action(state: &mut AppState, action: Option<RailAction>) {
    let workspace = state.selected_workspace_id.clone();
    match action {
        Some(RailAction::Select) => {
            if state.is_split_visible()
                && let Some(pane_id) = state
                    .split_layout
                    .as_ref()
                    .and_then(|layout| layout.pane_for_cua())
            {
                state.focus_split_pane(pane_id);
            } else {
                state.open_cua_tab();
            }
        }
        Some(RailAction::Close) => state.close_cua_tab(),
        Some(RailAction::Split(axis)) => {
            if state.cua_available() {
                state.split_content_tab(PaneContent::cua(workspace), axis);
            }
        }
        Some(RailAction::MoveToPane(pane_id)) => {
            if state.cua_available() {
                state.set_split_pane_content(pane_id, PaneContent::cua(workspace));
            }
        }
        Some(RailAction::ShowOnlyPane) => {
            state.unsplit_to_content(Some(PaneContent::cua(workspace)));
        }
        Some(RailAction::CloseSplitPane(pane_id)) => state.close_split_pane(pane_id),
        Some(RailAction::Rename(_) | RailAction::CloseMore(_)) | None => {}
    }
}

pub fn rail(ui: &Ui, state: &AppState, available: f32, others: impl FnOnce() -> f32) -> Rail {
    if !state.has_cua_tab() {
        return Rail::default();
    }
    let title = state.cua_tab_title();
    Rail::new(ui, std::iter::once(title), false, available, others)
}

pub fn show_rail(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    left: f32,
    rail: &Rail,
    cy: f32,
) -> f32 {
    if rail.width == 0.0 || !state.has_cua_tab() {
        return left;
    }
    let title = state.cua_tab_title();
    let tip = cua_rail_tooltip(state);
    let split_pane_id = if state.is_split_visible() {
        state
            .split_layout
            .as_ref()
            .and_then(|layout| layout.pane_for_cua())
    } else {
        None
    };
    let active_in_split = split_pane_id.is_some()
        && state
            .split_layout
            .as_ref()
            .is_some_and(|layout| Some(layout.active_pane) == split_pane_id);
    let tab = RailTab {
        id: TAB_ID,
        title: &title,
        tooltip: &tip,
        icon: Icon::Monitor,
        selected: state.active_view == ActiveView::Cua || active_in_split,
        loading: state.cua.pending_call.is_some(),
        command_status: Default::default(),
        pinned: false,
        close_label: "Close desktop tab",
        name: None,
        split_content: state
            .cua_available()
            .then(|| PaneContent::cua(state.selected_workspace_id.clone())),
        split_pane_id,
    };
    let clicked = rail.show(ui, state, p, TAB_ID, (left, cy), std::iter::once(tab));
    apply_rail_action(state, clicked.map(|(_, action)| action));
    left + rail.width
}

pub(super) fn show_left_tab(ui: &mut Ui, state: &mut AppState, p: &Palette, width: f32) {
    if !state.has_cua_tab() {
        return;
    }
    let title = state.cua_tab_title();
    let tip = cua_rail_tooltip(state);
    let split_pane_id = if state.is_split_visible() {
        state
            .split_layout
            .as_ref()
            .and_then(|layout| layout.pane_for_cua())
    } else {
        None
    };
    let active_in_split = split_pane_id.is_some()
        && state
            .split_layout
            .as_ref()
            .is_some_and(|layout| Some(layout.active_pane) == split_pane_id);
    let tab = RailTab {
        id: TAB_ID,
        title: &title,
        tooltip: &tip,
        icon: Icon::Monitor,
        selected: state.active_view == ActiveView::Cua || active_in_split,
        loading: state.cua.pending_call.is_some(),
        command_status: Default::default(),
        pinned: false,
        close_label: "Close desktop tab",
        name: None,
        split_content: state
            .cua_available()
            .then(|| PaneContent::cua(state.selected_workspace_id.clone())),
        split_pane_id,
    };
    let action = tab.show(ui, state, p, width, (0, 1));
    apply_rail_action(state, action);
}

/// Renders the first-class full-area CUA Desktop tab (`ActiveView::Cua`).
pub fn show_tab(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    ui.spacing_mut().item_spacing.y = 0.0;

    let mut commands = Vec::new();
    let mut open_external_tailremote: Option<String> = None;
    let mut open_in_split = false;

    show_tab_toolbar(
        ui,
        state,
        &p,
        &mut commands,
        &mut open_external_tailremote,
        &mut open_in_split,
    );

    if let Some(url) = open_external_tailremote {
        if let Err(err) = crate::browser::open_external_url(&url) {
            state.show_toast(crate::toast::Toast::failed("Could not open the browser").detail(err));
        }
    }
    if open_in_split && state.cua_available() {
        let content = PaneContent::cua(state.selected_workspace_id.clone());
        state.open_content_in_split(content, crate::tabs_layout::SplitAxis::Horizontal);
        return;
    }

    if !matches!(state.connection, ConnectionState::Connected(_)) {
        state.cua.tailremote_viewport_focus = None;
        show_waiting(ui, &p, &state.connection, "Loading desktop");
        flush_tab_commands(state, commands);
        return;
    }
    if !state.cua_available() {
        state.cua.tailremote_viewport_focus = None;
        show_missing_plugin(ui, state, &p);
        flush_tab_commands(state, commands);
        return;
    }
    if let Some(reason) = state.cua.error.clone() {
        state.cua.tailremote_viewport_focus = None;
        let mut retry_clicked = false;
        ScrollArea::vertical()
            .id_salt("cua_tab_error_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                retry_clicked = empty_state(
                    ui,
                    &p,
                    Icon::CircleAlert,
                    "Computer Use is unavailable",
                    &reason,
                    Some(TextButton::new(ButtonKind::Secondary, "Retry")),
                );
                ui.add_space(16.0);
            });
        if retry_clicked {
            ask_again(ui, state, Some(u64::MAX));
        }
        flush_tab_commands(state, commands);
        return;
    }
    let Some(status) = state.cua.status.clone() else {
        state.cua.tailremote_viewport_focus = None;
        let wait = state.cua.patience(Instant::now());
        if !wait.is_zero() {
            ui.ctx().request_repaint_after(wait);
            ScrollArea::vertical()
                .id_salt("cua_tab_loading_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    empty_state(ui, &p, Icon::Monitor, "Loading desktop", "", None);
                    ui.vertical_centered(|ui| {
                        ui.add_space(12.0);
                        loading_mark(ui, &p);
                    });
                    ui.add_space(16.0);
                });
            flush_tab_commands(state, commands);
            return;
        }
        let detail = if let Some(host) = state.cua_remote_host_label() {
            format!("The Computer Use plugin on {host} has not answered.")
        } else {
            "The Computer Use plugin has not answered.".to_owned()
        };
        let mut retry_clicked = false;
        ScrollArea::vertical()
            .id_salt("cua_tab_timeout_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let retry = Some(TextButton::new(ButtonKind::Secondary, "Retry"));
                retry_clicked = empty_state(
                    ui,
                    &p,
                    Icon::CircleAlert,
                    "This takes longer than usual",
                    &detail,
                    retry,
                );
                ui.add_space(16.0);
            });
        if retry_clicked {
            ask_again(ui, state, Some(u64::MAX));
        }
        flush_tab_commands(state, commands);
        return;
    };

    if state.cua.tab_settings_open {
        state.cua.tailremote_viewport_focus = None;
        let area = ui.available_rect_before_wrap();
        let width = page_column(area.width(), 860.0);
        let left = area.left() + ((area.width() - width) * 0.5).floor();
        let column = Rect::from_min_max(
            Pos2::new(left, area.top() + 8.0),
            Pos2::new(left + width, area.bottom()),
        );
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(column)
                .layout(Layout::top_down(Align::Min)),
        );
        show_in_pane_inner(&mut child, state, &p, Some(u64::MAX), true);
        flush_tab_commands(state, commands);
        return;
    }

    let screen = state.cua.tab_screen;
    let transport = state.cua_resolved_transport(screen);
    let busy = state.cua.pending_call.is_some();

    if transport == CuaActiveTransport::TailRemote {
        show_tailremote_surface(ui, state, &p, &status);
        flush_tab_commands(state, commands);
        return;
    }

    state.cua.tailremote_viewport_focus = None;
    show_tab_desktop_surface(ui, state, &p, &status, screen, busy, &mut commands);
    flush_tab_commands(state, commands);
}

fn flush_tab_commands(state: &mut AppState, commands: Vec<crate::client::UiCommand>) {
    for cmd in commands {
        state.send_cmd(cmd);
        state.invalidate_cua_panes(true);
    }
}

fn show_tab_toolbar(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    commands: &mut Vec<crate::client::UiCommand>,
    open_external_tailremote: &mut Option<String>,
    open_in_split: &mut bool,
) {
    let control_h = ui_row(CONTROL_HEIGHT);
    let is_remote = state.cua_is_remote_host();
    let status = state.cua.status.clone();
    let busy = state.cua.pending_call.is_some();
    let screen = state.cua.tab_screen;
    let transport = state.cua_resolved_transport(screen);
    let resolution = state.cua.preview_resolution(screen);
    let tr_status = status.as_ref().and_then(|s| s.tailremote.as_ref());
    let tr_ready_url = tr_status
        .and_then(|tr| tr.ready_url())
        .filter(|_| is_remote)
        .map(str::to_owned);
    let tr_can_start = is_remote
        && tr_status.is_some_and(|tr| tr.installed && !tr.running)
        && state.cua_available();
    let has_status = state.cua_available() && status.is_some();
    let single_row_min = if has_status {
        ui_row(if is_remote { 860.0 } else { 580.0 })
    } else {
        ui_row(320.0)
    };
    let stacked = ui.available_width() < single_row_min;

    let mut render_left = |row: &mut Ui, state: &mut AppState, check_room: bool| {
        if has_status {
            let host_screen_label = if is_remote {
                "Remote screen"
            } else {
                "This computer"
            };
            if let Some(next_screen) = segmented_control(
                row,
                p,
                &[
                    (Screen::OwnDesktop, "Own desktop"),
                    (Screen::ThisComputer, host_screen_label),
                ],
                screen,
            ) {
                state.cua.tab_screen = next_screen;
                state.invalidate_cua_panes(false);
            }

            if is_remote {
                if let Some(next_pref) = segmented_control(
                    row,
                    p,
                    &[
                        (CuaTransportPreference::Auto, "Auto"),
                        (CuaTransportPreference::TailRemote, "TailRemote"),
                        (CuaTransportPreference::Vnc, "VNC"),
                    ],
                    state.cua.transport_pref,
                ) {
                    state.cua.transport_pref = next_pref;
                    if next_pref == CuaTransportPreference::Vnc {
                        state.close_cua_tailremote_tab();
                    }
                    state.invalidate_cua_panes(false);
                }
            }

            let transport_tone = match transport {
                CuaActiveTransport::Shm | CuaActiveTransport::TailRemote => Tone::Success,
                CuaActiveTransport::Vnc => Tone::Info,
                CuaActiveTransport::Preview => Tone::Neutral,
            };
            badge(row, p, transport_tone, transport.badge_label());
            if is_remote {
                let remote_badge = if transport == CuaActiveTransport::TailRemote {
                    tr_status.and_then(|tr| tr.mode_label()).unwrap_or("Remote")
                } else {
                    "Remote"
                };
                badge(row, p, Tone::Neutral, remote_badge);
            }
            if let Some([w, h]) = resolution
                && transport != CuaActiveTransport::TailRemote
                && (!check_room || row.available_width() > ui_row(340.0))
            {
                badge(row, p, Tone::Neutral, &format!("{w}x{h}"));
            }
        } else if let Some(host) = state.cua_remote_host_label() {
            badge(row, p, Tone::Neutral, &format!("Remote · {host}"));
        }
    };

    let mut render_right = |ui: &mut Ui, state: &mut AppState| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if state.cua_available()
            && !(state.is_split_visible() && state.is_split_showing_cua())
            && IconButton::new(Icon::Columns2, "Open desktop in split pane")
                .show(ui, p)
                .clicked()
        {
            *open_in_split = true;
        }
        if IconButton::new(Icon::RefreshCw, "Refresh desktop")
            .show(ui, p)
            .clicked()
        {
            state.cua.refresh = true;
            if state.cua_available() {
                commands.push(state.cua.control("refresh_diagnostics"));
                if is_remote && tr_status.is_some() {
                    commands.push(state.cua.control("tailremote_refresh"));
                }
            }
            state.invalidate_cua_panes(false);
            ui.ctx().request_repaint();
        }
        if has_status {
            let tip = if state.cua.tab_settings_open {
                "Back to desktop view"
            } else {
                "Desktop settings and diagnostics"
            };
            if IconButton::new(Icon::SlidersHorizontal, tip)
                .active(state.cua.tab_settings_open)
                .show(ui, p)
                .clicked()
            {
                state.cua.tab_settings_open = !state.cua.tab_settings_open;
                state.invalidate_cua_panes(false);
            }
        }
        if let Some(url) = tr_ready_url.as_ref() {
            if tooltip(
                TextButton::new(ButtonKind::Secondary, "Open in browser")
                    .icon(Icon::ExternalLink)
                    .show(ui, p),
                p,
                "Open TailRemote viewer in your system browser",
                None,
            )
            .clicked()
            {
                *open_external_tailremote = Some(url.clone());
            }
        }
        if tr_can_start {
            ui.add_enabled_ui(!busy, |ui| {
                if tooltip(
                    TextButton::new(ButtonKind::Secondary, "Start TailRemote")
                        .icon(Icon::CirclePlay)
                        .show(ui, p),
                    p,
                    "Start TailRemote WebRTC host service on this remote machine",
                    None,
                )
                .clicked()
                {
                    commands.push(state.cua.control("tailremote_start"));
                }
            });
        }
        if transport != CuaActiveTransport::TailRemote
            && let Some(status) = status.as_ref()
        {
            if status.takeover.paused {
                ui.add_enabled_ui(!busy, |ui| {
                    if TextButton::new(ButtonKind::Primary, "Hand back")
                        .icon(Icon::Play)
                        .show(ui, p)
                        .clicked()
                    {
                        commands.push(state.cua.control("release_control"));
                    }
                });
            } else if screen == Screen::OwnDesktop && status.has_picture(Screen::OwnDesktop) {
                ui.add_enabled_ui(!busy, |ui| {
                    let btn = TextButton::new(ButtonKind::Primary, "Take control")
                        .icon(Icon::Pause)
                        .show(ui, p);
                    if tooltip(
                        btn,
                        p,
                        "Pause the agent and control its desktop with your mouse and keyboard",
                        None,
                    )
                    .clicked()
                    {
                        state.cua.tab_settings_open = false;
                        commands.push(state.cua.control("take_control"));
                    }
                });
            }
        }
    };

    if stacked {
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(MARGIN as i8, 6))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    render_left(ui, state, false);
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    render_right(ui, state);
                });
            });
    } else {
        let bar_h = control_h + 12.0;
        let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), bar_h), Sense::hover());
        let inner = Rect::from_min_size(
            Pos2::new(bar.left() + MARGIN, (bar.center().y - control_h * 0.5).round()),
            Vec2::new((bar.width() - 2.0 * MARGIN).max(0.0), control_h),
        );
        let mut row = ui.new_child(
            UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::left_to_right(Align::Center)),
        );
        row.spacing_mut().item_spacing.x = 8.0;
        render_left(&mut row, state, true);
        row.with_layout(Layout::right_to_left(Align::Center), |ui| {
            render_right(ui, state);
        });
    }
    hairline(ui, p);
}

fn show_tailremote_surface(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    status: &CuaStatus,
) {
    let tr = status.tailremote.as_ref();
    let Some(raw_url) = tr.and_then(|t| t.ready_url()).map(str::to_owned) else {
        state.cua.tailremote_viewport_focus = None;
        return;
    };
    let safe_display_url = redact_url_for_display(&raw_url);
    let host = state
        .cua_remote_host_label()
        .unwrap_or_else(|| "remote host".to_owned());

    // Compact status strip with redacted URL and one-click VNC switch.
    egui::Frame::new()
        .fill(p.surface1)
        .inner_margin(egui::Margin::symmetric(MARGIN as i8, 6))
        .show(ui, |ui| {
            let strip_text = format!("TailRemote (WebRTC) on {host}: {safe_display_url}");
            let row_h = ui_row(CONTROL_HEIGHT);
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::hover());
            let mut right = ui.new_child(
                UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::right_to_left(Align::Center)),
            );
            if TextButton::new(ButtonKind::Ghost, "Switch to VNC")
                .show(&mut right, p)
                .clicked()
            {
                state.cua.transport_pref = CuaTransportPreference::Vnc;
                state.close_cua_tailremote_tab();
                state.invalidate_cua_panes(false);
            }
            let room = (right.min_rect().left() - 8.0 - rect.left()).max(0.0);
            paint_truncated_text(
                ui.painter(),
                rect.left(),
                rect.center().y,
                room,
                &strip_text,
                ui_font(Weight::Regular, 12.0),
                p.foreground_muted,
            );
            let text_rect = Rect::from_min_size(rect.min, Vec2::new(room, rect.height()));
            let resp = ui.interact(
                text_rect,
                ui.make_persistent_id("cua_tailremote_strip_url"),
                Sense::hover(),
            );
            tooltip(resp, p, &strip_text, None);
        });
    hairline(ui, p);

    if let Some(err) = state.cua.action_error.clone() {
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(MARGIN as i8, 6))
            .show(ui, |ui| {
                notice(ui, p, Icon::CircleAlert, Tone::Danger, &err);
            });
    } else if let Some(msg) = state.cua.notice.clone() {
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(MARGIN as i8, 6))
            .show(ui, |ui| {
                notice(ui, p, Icon::Info, Tone::Info, &msg);
            });
    }

    if state.cua_embedded_browser_available() {
        state.sync_cua_tailremote_browser(&raw_url);
        if let Some(tab_id) = state.cua.tailremote_tab_id.clone() {
            state.cua.tailremote_viewport_focus =
                super::browser::show_embedded_viewport(ui, state, p, &tab_id);
        } else {
            state.cua.tailremote_viewport_focus = None;
            ScrollArea::vertical()
                .id_salt("cua_tailremote_connecting_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    empty_state(
                        ui,
                        p,
                        Icon::Monitor,
                        "Connecting TailRemote viewer",
                        "Opening the WebRTC desktop stream inside Hexu.",
                        None,
                    );
                    ui.vertical_centered(|ui| {
                        ui.add_space(12.0);
                        loading_mark(ui, p);
                    });
                    ui.add_space(16.0);
                });
        }
        return;
    }

    state.cua.tailremote_viewport_focus = None;
    let detail = match state.browser.error.as_deref() {
        Some(err) => format!(
            "Embedded browser is unavailable ({err}). Open TailRemote in your system browser or switch back to VNC."
        ),
        None => "Embedded browser is unavailable in this session. Open TailRemote in your system browser or switch back to VNC.".to_owned(),
    };
    let mut open_ext = false;
    let mut switch_vnc = false;
    ScrollArea::vertical()
        .id_salt("cua_tailremote_fallback_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            open_ext = empty_state(
                ui,
                p,
                Icon::Monitor,
                "TailRemote viewer needs a browser",
                &detail,
                Some(TextButton::new(ButtonKind::Primary, "Open in browser").icon(Icon::ExternalLink)),
            );
            ui.vertical_centered(|ui| {
                ui.add_space(8.0);
                if TextButton::new(ButtonKind::Secondary, "Switch to VNC")
                    .show(ui, p)
                    .clicked()
                {
                    switch_vnc = true;
                }
            });
            ui.add_space(16.0);
        });
    if open_ext {
        if let Err(err) = crate::browser::open_external_url(&raw_url) {
            state.show_toast(crate::toast::Toast::failed("Could not open the browser").detail(err));
        }
    }
    if switch_vnc {
        state.cua.transport_pref = CuaTransportPreference::Vnc;
        state.close_cua_tailremote_tab();
        state.invalidate_cua_panes(false);
    }
}

fn show_tab_desktop_surface(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    status: &CuaStatus,
    screen: Screen,
    busy: bool,
    commands: &mut Vec<crate::client::UiCommand>,
) {
    let is_remote = state.cua_is_remote_host();
    let host_label = state.cua_remote_host_label();

    if let Some(err) = state
        .cua
        .action_error
        .clone()
        .or_else(|| state.cua.control.error.clone())
    {
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(MARGIN as i8, 6))
            .show(ui, |ui| {
                notice(ui, p, Icon::CircleAlert, Tone::Danger, &err);
            });
    } else if let Some(msg) = state.cua.notice.clone() {
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(MARGIN as i8, 6))
            .show(ui, |ui| {
                notice(ui, p, Icon::Info, Tone::Info, &msg);
            });
    }

    if is_remote
        && !state.cua.tailremote_hint_dismissed
        && let Some(tr) = status.tailremote.as_ref()
    {
        if let Some(err) = tr.error.as_deref().filter(|e| !e.trim().is_empty()) {
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(MARGIN as i8, 4))
                .show(ui, |ui| {
                    notice(
                        ui,
                        p,
                        Icon::TriangleAlert,
                        Tone::Warning,
                        &format!("TailRemote unavailable ({err}). Streaming via VNC."),
                    );
                });
        } else if !tr.installed && tr.supported {
            let host = host_label.as_deref().unwrap_or("this remote host");
            egui::Frame::new()
                .fill(p.surface1)
                .inner_margin(egui::Margin::symmetric(MARGIN as i8, 6))
                .show(ui, |ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if IconButton::new(Icon::X, "Dismiss TailRemote hint")
                            .small()
                            .show(ui, p)
                            .clicked()
                        {
                            state.cua.tailremote_hint_dismissed = true;
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(muted(
                                    p,
                                    format!(
                                        "Streaming via VNC. Optional: install TailRemote on {host} for 120fps WebRTC over Tailscale or LAN."
                                    ),
                                ))
                                .wrap(),
                            );
                        });
                    });
                });
            hairline(ui, p);
        }
    }

    if !status.has_picture(screen) {
        state.cua.control.canvas = None;
        show_tab_screen_not_running(ui, state, p, status, screen, busy, commands);
        return;
    }

    let interactive = screen == Screen::OwnDesktop && status.controls_desktop();
    let stream_ok = state.cua_stream_supported();
    let prefer_shm = state.cua_prefer_shm();

    egui::Frame::new().inner_margin(MARGIN as i8).show(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(6.0);
        if interactive {
            let by = status
                .takeover
                .paused_by
                .as_deref()
                .map(|who| format!(" by {who}"))
                .unwrap_or_default();
            ui.add(
                egui::Label::new(muted(
                    p,
                    format!("You have control (paused{by}). Click the desktop to send mouse and keyboard input."),
                ))
                .wrap(),
            );
        }

        let avail = ui.available_size().max(Vec2::splat(80.0)).floor();
        poll_screen(ui, &mut state.cua, screen, interactive, stream_ok, prefer_shm, commands);
        let sense = if interactive {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let (area, resp) = ui.allocate_exact_size(avail, sense);
        ui.painter().rect(
            area,
            surface_radius(p, 6),
            p.surface2,
            Stroke::new(1.0, p.border),
            StrokeKind::Inside,
        );
        match fit_screen(ui, &mut state.cua, screen, p, area) {
            Err(note) => {
                state.cua.control.canvas = None;
                let loading = state.cua.preview(screen).error.is_none();
                paint_canvas_placeholder(ui, p, area, &note, loading);
            }
            Ok((rect, full)) => {
                if interactive {
                    state.cua.control.canvas = Some(ActiveCanvas { rect, full });
                    forward_input(ui, &mut state.cua, &resp, rect, full);
                    let stroke = if resp.has_focus() {
                        Stroke::new(2.0, p.border_focus)
                    } else {
                        Stroke::new(1.0, p.border)
                    };
                    ui.painter().rect_stroke(
                        rect,
                        surface_radius(p, 4),
                        stroke,
                        StrokeKind::Outside,
                    );
                } else {
                    state.cua.control.canvas = None;
                }
            }
        }
        let label = match host_label.as_deref() {
            Some(host) => format!("Remote desktop on {host}"),
            None => "Desktop of the agent".to_owned(),
        };
        resp.widget_info(|| WidgetInfo::labeled(Role::Canvas, interactive, &label));
        if interactive {
            commands.extend(state.cua.send_input());
        }
    });
}

fn show_tab_screen_not_running(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    status: &CuaStatus,
    screen: Screen,
    busy: bool,
    commands: &mut Vec<crate::client::UiCommand>,
) {
    let host = state.cua_remote_host_label();
    match screen {
        Screen::OwnDesktop => {
            let desktop = &status.private_desktop;
            let title = match host.as_deref() {
                Some(h) => format!("Desktop on {h}: {}", desktop.state.label()),
                None => format!("Private desktop: {}", desktop.state.label()),
            };
            let detail = desktop
                .error
                .as_deref()
                .or(desktop.setup_hint.as_deref())
                .unwrap_or(match desktop.state {
                    PrivateDesktopState::Stopped => {
                        "Start the private desktop container to view and control it here."
                    }
                    PrivateDesktopState::ImageMissing => {
                        "Pull the desktop container image before starting."
                    }
                    PrivateDesktopState::RuntimeStopped => {
                        "Start Docker or Podman on the connected host."
                    }
                    PrivateDesktopState::NotInstalled => {
                        "Install Docker or Podman on the connected host to run an isolated desktop."
                    }
                    _ => "Open desktop settings to configure and diagnose Computer Use.",
                });
            let primary = if desktop.state == PrivateDesktopState::Stopped
                && desktop.runtime_ready
                && desktop.image_ready
            {
                Some((
                    TextButton::new(ButtonKind::Primary, "Start desktop").icon(Icon::CirclePlay),
                    "start_private",
                ))
            } else if desktop.state == PrivateDesktopState::ImageMissing && desktop.runtime_ready {
                Some((
                    TextButton::new(ButtonKind::Primary, "Pull desktop image").icon(Icon::ArrowDown),
                    "pull_image",
                ))
            } else {
                None
            };
            let mut open_settings = false;
            let mut primary_clicked = false;
            ScrollArea::vertical()
                .id_salt("cua_tab_own_not_running_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if let Some((button, _)) = primary {
                        let button = busy_button(button, busy);
                        primary_clicked = empty_state(ui, p, Icon::Monitor, &title, detail, Some(button));
                        ui.vertical_centered(|ui| {
                            ui.add_space(8.0);
                            if TextButton::new(ButtonKind::Ghost, "Desktop settings")
                                .show(ui, p)
                                .clicked()
                            {
                                open_settings = true;
                            }
                        });
                    } else if empty_state(
                        ui,
                        p,
                        Icon::Monitor,
                        &title,
                        detail,
                        Some(TextButton::new(ButtonKind::Secondary, "Open desktop settings")),
                    ) {
                        open_settings = true;
                    }
                    ui.add_space(16.0);
                });
            if primary_clicked && !busy && let Some((_, action)) = primary {
                commands.push(state.cua.control(action));
            }
            if open_settings {
                state.cua.tab_settings_open = true;
            }
        }
        Screen::ThisComputer => {
            let title = match host.as_deref() {
                Some(h) => format!("Host screen on {h} is not active"),
                None => "Host screen control is not active".to_owned(),
            };
            ScrollArea::vertical()
                .id_salt("cua_tab_host_not_running_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if !status.config.local_control_enabled {
                        let detail = match host.as_deref() {
                            Some(h) => format!("Enable host screen control in cua-driver on {h} to stream its display."),
                            None => "Enable local control to capture and use this computer's display.".to_owned(),
                        };
                        let btn = busy_button(
                            TextButton::new(ButtonKind::Primary, "Enable host screen control"),
                            busy,
                        );
                        if empty_state(ui, p, Icon::Monitor, &title, &detail, Some(btn)) && !busy {
                            commands.push(state.cua.set_config(json!({ "localControlEnabled": true })));
                        }
                    } else if status.local.available && !status.local.using_custom_socket {
                        let detail = "The cua-driver service is stopped. Start it to stream the host screen.";
                        let btn = busy_button(
                            TextButton::new(ButtonKind::Primary, "Start driver").icon(Icon::CirclePlay),
                            busy,
                        );
                        if empty_state(ui, p, Icon::Monitor, &title, detail, Some(btn)) && !busy {
                            commands.push(state.cua.control("start_local"));
                        }
                    } else {
                        let detail = match host.as_deref() {
                            Some(h) => format!("Install cua-driver on {h} or configure a custom socket in desktop settings."),
                            None => "Install cua-driver or configure a custom socket in desktop settings.".to_owned(),
                        };
                        if empty_state(
                            ui,
                            p,
                            Icon::Monitor,
                            &title,
                            &detail,
                            Some(TextButton::new(ButtonKind::Secondary, "Open desktop settings")),
                        ) {
                            state.cua.tab_settings_open = true;
                        }
                    }
                    ui.add_space(16.0);
                });
        }
    }
}

fn show_missing_plugin(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let remote_host = state.cua_remote_host_label();
    let mut refresh = false;
    ScrollArea::vertical()
        .id_salt("cua_missing_plugin_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if let Some(host) = remote_host.as_deref() {
                let title = format!("Computer Use is not enabled on {host}");
                let detail = format!(
                    "Install and enable the cua-driver plugin on {host} (enable cua-driver in the remote daemon's plugin settings and restart the daemon on {host}), then click Refresh."
                );
                refresh = empty_state(
                    ui,
                    p,
                    Icon::Monitor,
                    &title,
                    &detail,
                    Some(TextButton::new(ButtonKind::Secondary, "Refresh").icon(Icon::RefreshCw)),
                );
            } else {
                empty_state(
                    ui,
                    p,
                    Icon::Monitor,
                    "The Computer Use plugin is missing",
                    "Install and enable the cua-driver plugin on the connected daemon.",
                    None,
                );
            }
            ui.add_space(16.0);
        });
    if refresh {
        state.cua.refresh = true;
        state.send_cmd(crate::client::UiCommand::RefreshAll);
        ui.ctx().request_repaint();
    }
}

pub fn show(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    show_in_pane(ui, state, p, None);
}

/// The page that the row in the sidebar opens.
pub fn show_page(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    let area = ui.available_rect_before_wrap();
    let width = page_column(area.width(), 860.0);
    let left = area.left() + ((area.width() - width) * 0.5).floor();
    let column = Rect::from_min_max(Pos2::new(left, area.top() + 20.0), Pos2::new(left + width, area.bottom()));
    let mut ui = ui.new_child(UiBuilder::new().max_rect(column).layout(Layout::top_down(Align::Min)));
    page_header(&mut ui, &p, "Computer Use", "Where agents get a screen, a mouse and a keyboard", |_| {});
    // No split pane has this number.
    show_in_pane(&mut ui, state, &p, Some(u64::MAX));
}

pub fn show_in_pane(ui: &mut Ui, state: &mut AppState, p: &Palette, pane_id: Option<u64>) {
    show_in_pane_inner(ui, state, p, pane_id, false);
}

fn show_in_pane_inner(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    pane_id: Option<u64>,
    force_settings: bool,
) {
    if !matches!(state.connection, ConnectionState::Connected(_)) {
        show_waiting(ui, p, &state.connection, "Loading Computer Use");
        return;
    }
    if !state.cua_available() {
        show_missing_plugin(ui, state, p);
        return;
    }

    if let Some(reason) = state.cua.error.clone() {
        if empty_state(
            ui,
            p,
            Icon::CircleAlert,
            "Computer Use is unavailable",
            &reason,
            Some(TextButton::new(ButtonKind::Secondary, "Retry")),
        ) {
            ask_again(ui, state, pane_id);
        }
        return;
    }

    let Some(status) = state.cua.status.clone() else {
        let wait = state.cua.patience(Instant::now());
        if !wait.is_zero() {
            ui.ctx().request_repaint_after(wait);
            empty_state(ui, p, Icon::Monitor, "Loading", "", None);
            ui.vertical_centered(|ui| {
                ui.add_space(12.0);
                loading_mark(ui, p);
            });
            return;
        }
        let retry = Some(TextButton::new(ButtonKind::Secondary, "Retry"));
        let detail = "The Computer Use plugin has not answered.";
        if empty_state(ui, p, Icon::CircleAlert, "This takes longer than usual", detail, retry) {
            ask_again(ui, state, pane_id);
        }
        return;
    };

    let mut commands = Vec::new();
    let mut pop_out_tab = false;
    let busy = state.cua.pending_call.is_some();
    let show_popout = pane_id.is_none() && state.active_view != ActiveView::Cua;

    let key = match pane_id {
        Some(pid) => format!(
            "cua/pane/{pid}/{}/{}",
            status.workspace_id.as_deref().unwrap_or("global"),
            status.agent_id.as_deref().unwrap_or("none"),
        ),
        None => format!(
            "cua/{}/{}",
            status.workspace_id.as_deref().unwrap_or("global"),
            status.agent_id.as_deref().unwrap_or("none"),
        ),
    };

    let in_control = !force_settings && status.controls_desktop();
    let mut render_body = |ui: &mut Ui| {
        egui::Frame::new()
            .inner_margin(MARGIN as i8)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(8.0);

                if show_popout {
                    let header_title = state.cua_tab_title();
                    title_row(
                        ui,
                        p,
                        CONTROL_HEIGHT,
                        Some((Icon::Monitor, p.foreground)),
                        &header_title,
                        Weight::SemiBold,
                        |ui| {
                            if TextButton::new(ButtonKind::Secondary, "Open in tab")
                                .icon(Icon::ExternalLink)
                                .show(ui, p)
                                .clicked()
                            {
                                pop_out_tab = true;
                            }
                        },
                    );
                }

                if status.takeover.paused {
                    show_takeover_banner(ui, state, p, &status, busy, &mut commands);
                }

                if let Some(err) = state.cua.action_error.clone() {
                    notice(ui, p, Icon::CircleAlert, Tone::Danger, &err);
                } else if let Some(msg) = state.cua.notice.clone() {
                    notice(ui, p, Icon::Info, Tone::Info, &msg);
                }

                show_target_card(ui, state, p, &status, busy, &mut commands);
                show_setup_card(ui, state, p, &status, busy, &mut commands);
                show_local_card(ui, state, p, &status, busy, &mut commands);
                show_private_desktop_card(ui, state, p, &status, busy, &mut commands);
                show_diagnostics_card(ui, state, p, &status, busy, pane_id, &mut commands);
            });
    };

    let area = ScrollArea::vertical().auto_shrink([false, false]);
    if in_control {
        show_control(ui, state, p, &status, busy, show_popout, &mut pop_out_tab, &mut commands);
    } else if pane_id.is_some() {
        kept_scroll(ui, &key, area, |ui, area| area.show(ui, &mut render_body));
    } else {
        tab_scroll(ui, &key, area, |ui, area| area.show(ui, &mut render_body));
    }

    for cmd in commands {
        state.send_cmd(cmd);
        state.invalidate_cua_panes(true);
    }
    if pop_out_tab {
        state.open_cua_tab();
    }
}

fn ask_again(ui: &Ui, state: &mut AppState, pane_id: Option<u64>) {
    state.cua.refresh = true;
    state.invalidate_cua_panes(false);
    if pane_id.is_some() {
        state.changes.pane(Pane::Conversation);
    }
    ui.ctx().request_repaint();
}

/// The title of a card, with `end` at its right.
fn heading(ui: &mut Ui, p: &Palette, icon: Option<Icon>, title: &str, end: impl FnOnce(&mut Ui)) {
    title_row(ui, p, 24.0, icon.map(|icon| (icon, p.foreground)), title, Weight::SemiBold, end);
}

/// A [`heading`] for one entry of a list, with its icon in `color`.
fn heading_in(ui: &mut Ui, p: &Palette, icon: Icon, color: egui::Color32, title: &str, end: impl FnOnce(&mut Ui)) {
    title_row(ui, p, 24.0, Some((icon, color)), title, Weight::Medium, end);
}

fn title_row(
    ui: &mut Ui,
    p: &Palette,
    height: f32,
    icon: Option<(Icon, egui::Color32)>,
    title: &str,
    weight: Weight,
    end: impl FnOnce(&mut Ui),
) {
    let rect = Rect::from_min_size(ui.cursor().min, Vec2::new(ui.available_width(), ui_row(height)));
    let mut slot = ui.new_child(
        UiBuilder::new().max_rect(rect).layout(Layout::right_to_left(Align::Center)),
    );
    end(&mut slot);
    // A button is higher than the row and makes it grow.
    let rect = rect.union(slot.min_rect());
    ui.advance_cursor_after_rect(rect);
    let cy = rect.center().y;
    let mut left = rect.left();
    if let Some((icon, color)) = icon {
        paint_icon(ui, icon, Pos2::new(left + 8.0, cy), 16.0, color);
        left += 24.0;
    }
    let room = slot.min_rect().left() - 8.0 - left;
    paint_truncated_text(ui.painter(), left, cy, room, title, ui_font(weight, 13.0), p.foreground);
}

/// A row with `label` at its left and `control` at its right.
fn option_row(ui: &mut Ui, p: &Palette, label: &str, control: impl FnOnce(&mut Ui)) {
    let size = Vec2::new(ui.available_width(), ui_row(CONTROL_HEIGHT));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let font = ui_font(Weight::Regular, 13.0);
    let text = paint_cached_text(
        ui.painter(), rect.left_center(), Align2::LEFT_CENTER, label, font, p.foreground_muted,
    );
    let area = rect.with_min_x((text.right() + 8.0).min(rect.right()));
    let mut slot = ui.new_child(
        UiBuilder::new().max_rect(area).layout(Layout::right_to_left(Align::Center)),
    );
    control(&mut slot);
}

/// Like [`option_row`], stacking the label above the control when the card is narrow so segmented
/// controls never overlap their label.
fn responsive_option_row(ui: &mut Ui, p: &Palette, label: &str, control: impl FnOnce(&mut Ui)) {
    if ui.available_width() < ui_row(300.0) {
        ui.add(egui::Label::new(muted(p, label)).wrap());
        ui.horizontal(|ui| control(ui));
    } else {
        option_row(ui, p, label, control);
    }
}

/// Shows a hint of the daemon, with a button that copies the command which it ends with.
fn show_hint(ui: &mut Ui, p: &Palette, hint: &str) {
    match command_at_end(hint) {
        Some((text, command)) => {
            ui.add(egui::Label::new(muted(p, text)).wrap());
            command_box(ui, p, command);
        }
        None => show_note(ui, p, hint),
    }
}

/// Splits "Pull the image first: `podman pull image`." into its text and its command.
fn command_at_end(hint: &str) -> Option<(&str, &str)> {
    let (text, rest) = hint.split_once('`')?;
    let command = rest.trim_end_matches('.').strip_suffix('`')?;
    let is_command = command.contains(' ') && !command.contains('`');
    is_command.then(|| (text.trim_end().trim_end_matches(':'), command))
}

/// Shows a text of the daemon, which puts names and commands in backticks.
fn show_note(ui: &mut Ui, p: &Palette, text: &str) {
    let style = crate::markdown::MdStyle { font_size: 13.0, code_font_size: 12.0, muted: true };
    let doc = super::detail_render::cached_markdown_doc(text);
    let mut doc = doc.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    ui.push_id(text, |ui| doc.render(ui, p, style, None));
}

/// A path on one line, cut in its middle, with a button that copies it.
fn path_row(ui: &mut Ui, p: &Palette, label: &str, copy: &str, path: &str) {
    option_row(ui, p, label, |ui| {
        copy_button(ui, p, copy, path);
        let room = ui.available_width().max(0.0);
        let text = middle_elided_galley(ui.painter(), path, ui_mono(11.5), p.foreground, room);
        let shown = ui.add(egui::Label::new(text).selectable(true));
        tooltip(shown, p, path, None);
    });
}

fn show_takeover_banner(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    status: &CuaStatus,
    busy: bool,
    commands: &mut Vec<crate::client::UiCommand>,
) {
    card(ui, p, |ui| {
        heading(ui, p, Some(Icon::CirclePause), "You have control", |ui| {
            badge(ui, p, Tone::Warning, "Paused");
        });
        let detail = match &status.takeover.paused_by {
            Some(who) => format!("Paused by {who}. Agent screen actions are blocked until you hand control back."),
            None => "Agent screen actions are paused until you hand control back.".to_owned(),
        };
        ui.add(egui::Label::new(muted(p, detail)).wrap());
        ui.add_enabled_ui(!busy, |ui| {
            if TextButton::new(ButtonKind::Primary, "Hand back")
                .icon(Icon::Play)
                .show(ui, p)
                .clicked()
            {
                commands.push(state.cua.control("release_control"));
            }
        });
    });
}

fn show_target_card(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    status: &CuaStatus,
    busy: bool,
    commands: &mut Vec<crate::client::UiCommand>,
) {
    card(ui, p, |ui| {
        heading(ui, p, None, "Where this agent works", |ui| {
            let effective = status.resolution.effective;
            let tone = match effective {
                EffectiveTarget::Off | EffectiveTarget::Unknown => Tone::Neutral,
                EffectiveTarget::ThisComputer | EffectiveTarget::PrivateDesktop => Tone::Success,
                EffectiveTarget::Unavailable => Tone::Danger,
            };
            // The marked tile below says the same, unless the choice is left to the driver.
            if effective.label() != status.resolution.requested.label() {
                badge(ui, p, tone, effective.label());
            }
        });

        let has_agent = status.agent_id.is_some();
        let has_workspace = status.workspace_id.is_some();
        if has_agent && has_workspace {
            let current = match state.cua.edit_scope {
                TargetScope::Agent => TargetScope::Agent,
                _ => TargetScope::Workspace,
            };
            if let Some(next) = segmented_control(
                ui,
                p,
                &[
                    (TargetScope::Agent, "This agent"),
                    (TargetScope::Workspace, "Workspace default"),
                ],
                current,
            ) {
                state.cua.edit_scope = next;
            }
        } else if has_workspace {
            state.cua.edit_scope = TargetScope::Workspace;
            ui.label(muted(p, "Scope: Workspace default"));
        } else {
            state.cua.edit_scope = TargetScope::Global;
            ui.label(muted(p, "Scope: Global default"));
        }

        let scope = state.cua.edit_scope;
        let selected_target = match scope {
            TargetScope::Agent => status
                .resolution
                .agent_override
                .unwrap_or(status.resolution.requested),
            TargetScope::Workspace => status
                .resolution
                .workspace_default
                .unwrap_or(status.resolution.global_default),
            _ => status.resolution.global_default,
        };

        if let Some(target) = target_grid(ui, state, p, status, selected_target, busy, commands) {
            commands.push(state.cua.set_target(scope, Some(target)));
        }

        let works = !status.takeover.paused && status.resolution.requested != CuaTarget::Off;
        let on_desktop = status.private_desktop.state == PrivateDesktopState::Running
            && status.resolution.effective == EffectiveTarget::PrivateDesktop;
        if works && (on_desktop || status.resolution.effective == EffectiveTarget::ThisComputer) {
            ui.add_enabled_ui(!busy, |ui| {
                let button = TextButton::new(ButtonKind::Primary, "Take control").icon(Icon::Pause);
                let tip = if on_desktop {
                    "Pause the agent, and use its desktop with your mouse and keyboard"
                } else {
                    "Pause the agent"
                };
                if tooltip(button.show(ui, p), p, tip, None).clicked() {
                    commands.push(state.cua.control("take_control"));
                }
            });
        }

        if scope == TargetScope::Agent && status.resolution.agent_override.is_some() {
            ui.horizontal_wrapped(|ui| {
                ui.label(muted(p, "Agent override is active."));
                ui.add_enabled_ui(!busy, |ui| {
                    if TextButton::new(ButtonKind::Ghost, "Use workspace default")
                        .show(ui, p)
                        .clicked()
                    {
                        commands.push(state.cua.set_target(TargetScope::Agent, None));
                    }
                });
            });
        }

        // While the user has control, the card above gives that reason.
        if let Some(reason) = &status.resolution.reason
            && !status.takeover.paused
        {
            notice(ui, p, Icon::Info, Tone::Info, reason);
        }
        let desktop = &status.private_desktop;
        if status.resolution.requested == CuaTarget::PrivateDesktop
            && desktop.state == PrivateDesktopState::Stopped
            && desktop.runtime_ready
            && desktop.image_ready
        {
            ui.add_enabled_ui(!busy, |ui| {
                let button = TextButton::new(ButtonKind::Primary, "Start desktop").icon(Icon::CirclePlay);
                if button.show(ui, p).clicked() {
                    commands.push(state.cua.control("start_private"));
                }
            });
        }
    });
}

const TARGETS: [(CuaTarget, Icon, Option<Screen>); 4] = [
    (CuaTarget::Off, Icon::CircleStop, None),
    (CuaTarget::Auto, Icon::Sparkles, None),
    (CuaTarget::ThisComputer, Icon::Monitor, Some(Screen::ThisComputer)),
    (CuaTarget::PrivateDesktop, Icon::Server, Some(Screen::OwnDesktop)),
];

/// The places where an agent can work, two in a row, with the live screen of each that has one. Returns
/// the one that was chosen.
fn target_grid(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    status: &CuaStatus,
    current: CuaTarget,
    busy: bool,
    commands: &mut Vec<crate::client::UiCommand>,
) -> Option<CuaTarget> {
    const GAP: f32 = 8.0;
    let width = ((ui.available_width() - GAP) * 0.5).floor().max(1.0);
    let label = ui_row(30.0);
    // As wide as a usual screen, but in a wide pane both rows stay in view.
    let view = (width * 0.625).min(280.0).round();
    let size = Vec2::new(width, view + label);
    let (area, _) = ui.allocate_exact_size(Vec2::new(2.0 * width + GAP, 2.0 * size.y + GAP), Sense::hover());
    let stream_ok = state.cua_stream_supported();
    let prefer_shm = state.cua_prefer_shm();
    let cua = &mut state.cua;
    let card_radius = surface_radius(p, 8);
    let bar_radius = CornerRadius { nw: 0, ne: 0, sw: card_radius.sw, se: card_radius.se };
    let selected_accent = p.status_text(p.accent_text(), p.surface1);
    let mut chosen = None;
    for (index, (target, icon, screen)) in TARGETS.into_iter().enumerate() {
        let cell = Vec2::new((index % 2) as f32, (index / 2) as f32);
        let rect = Rect::from_min_size(area.min + cell * (size + Vec2::splat(GAP)), size);
        let selected = current == target;
        let sense = if busy { Sense::hover() } else { Sense::click() };
        let resp = ui.interact(rect, ui.scope_id().with(("target", index)), sense);
        let shown = Rect::from_min_size(rect.min, Vec2::new(width, view));
        ui.painter().rect_filled(rect, card_radius, p.surface2);
        let live = screen.filter(|screen| status.has_picture(*screen));
        let note = match (target, live) {
            (_, Some(screen)) => paint_screen(ui, cua, screen, p, stream_ok, prefer_shm, shown.shrink(1.0), commands).err(),
            (CuaTarget::Off, _) => Some("No screen, mouse or keyboard".to_owned()),
            (CuaTarget::Auto, _) => Some("Its desktop, else this computer".to_owned()),
            (CuaTarget::ThisComputer, _) if !status.config.local_control_enabled => {
                Some("Local control is off".to_owned())
            }
            (CuaTarget::ThisComputer, _) => Some("Driver stopped".to_owned()),
            _ => Some(status.private_desktop.state.label().to_owned()),
        };
        if let Some(note) = &note {
            let text = centered_galley(ui, note, ui_font(Weight::Regular, 12.0), p.foreground_muted, (width - 16.0).max(24.0));
            let top = (shown.center().y - (24.0 + 8.0 + text.size().y) * 0.5).max(shown.top() + 4.0);
            let is_loading = live.is_some_and(|s| cua.preview(s).error.is_none());
            if is_loading {
                paint_spinner(
                    ui.painter(),
                    Pos2::new(shown.center().x, top + 12.0),
                    9.0,
                    p.foreground_muted,
                    ui.input(|i| i.time),
                );
                if crate::motion::effect(crate::motion::Effect::StatusMotion) {
                    crate::ui::widgets::keep_animated();
                }
            } else {
                paint_icon(ui, icon, Pos2::new(shown.center().x, top + 12.0), 24.0, p.foreground_muted);
            }
            let clip = ui.painter().with_clip_rect(shown);
            clip.galley(Pos2::new(shown.center().x, top + 32.0).round(), text, p.foreground_muted);
        }

        let hot = resp.hovered() || resp.has_focus();
        if resp.hovered() && !busy && !selected {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let bar = rect.with_min_y(shown.bottom());
        ui.painter().rect_filled(bar, bar_radius, p.surface1);
        paint_hover(ui, p, resp.id, bar, bar_radius, hot);
        let cy = bar.center().y;
        let font = ui_font(Weight::Medium, 13.0);
        let room = (width - if selected { 34.0 } else { 20.0 }).max(0.0);
        paint_truncated_text(ui.painter(), bar.left() + 10.0, cy, room, target.label(), font, p.foreground);
        if selected {
            paint_icon(ui, Icon::Check, Pos2::new(bar.right() - 15.0, cy), 14.0, selected_accent);
        }
        let stroke = if resp.has_focus() {
            Stroke::new(2.0, p.border_focus)
        } else if selected {
            Stroke::new(2.0, p.accent_text())
        } else if resp.hovered() && !busy {
            Stroke::new(1.0, p.border_accent)
        } else {
            Stroke::new(1.0, p.border)
        };
        ui.painter().rect_stroke(rect, card_radius, stroke, StrokeKind::Inside);

        let name = match &note {
            Some(note) => format!("{}: {note}", target.label()),
            None => format!("{}: live screen", target.label()),
        };
        resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, !busy, selected, &name));
        if resp.clicked() && !selected {
            chosen = Some(target);
        }
    }
    chosen
}

/// Paints the live picture of `screen` as large as it fits in `area`, and keeps it current. Returns where
/// it is and how large the screen is, or what to say in its place.
#[allow(clippy::too_many_arguments)]
fn paint_screen(
    ui: &Ui,
    cua: &mut CuaState,
    screen: Screen,
    p: &Palette,
    stream_ok: bool,
    prefer_shm: bool,
    area: Rect,
    commands: &mut Vec<crate::client::UiCommand>,
) -> Result<(Rect, Vec2), String> {
    // Nobody sees it while it is scrolled away.
    if ui.is_rect_visible(area) {
        poll_screen(ui, cua, screen, false, stream_ok, prefer_shm, commands);
    }
    fit_screen(ui, cua, screen, p, area)
}

fn poll_screen(
    ui: &Ui,
    cua: &mut CuaState,
    screen: Screen,
    control: bool,
    stream_ok: bool,
    prefer_shm: bool,
    commands: &mut Vec<crate::client::UiCommand>,
) {
    if screen == Screen::OwnDesktop && stream_ok {
        if let Some(cmd) = cua.ensure_stream(control, prefer_shm) {
            commands.push(cmd);
        }
        return;
    }
    match cua.poll(screen, control, Instant::now()) {
        Poll::Ask(command) => commands.push(command),
        Poll::Later(wait) => ui.ctx().request_repaint_after(wait),
        Poll::Waiting => {}
    }
}

fn fit_screen(ui: &Ui, cua: &mut CuaState, screen: Screen, p: &Palette, area: Rect) -> Result<(Rect, Vec2), String> {
    let preview = cua.preview(screen);
    if let Some(error) = &preview.error {
        return Err(error.clone());
    }
    let Some((tex_id, full)) = preview.display_texture(ui.ctx()) else {
        return Err("Loading the screen".to_owned());
    };
    if full.x < 1.0 || full.y < 1.0 {
        return Err("The screen is empty".to_owned());
    }
    let scale = (area.width() / full.x).min(area.height() / full.y);
    let rect = Rect::from_center_size(area.center(), (full * scale).floor());
    let rect = Rect::from_min_size(rect.min.round(), rect.size());
    egui::Image::new((tex_id, rect.size()))
        .corner_radius(surface_radius(p, 4))
        .paint_at(ui, rect);
    Ok((rect, full))
}

/// The agent's own desktop, for the user to click and type in.
#[allow(clippy::too_many_arguments)]
fn show_control(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    status: &CuaStatus,
    busy: bool,
    show_popout: bool,
    pop_out_tab: &mut bool,
    commands: &mut Vec<crate::client::UiCommand>,
) {
    egui::Frame::new().inner_margin(MARGIN as i8).show(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(8.0);
        let icon = Some((Icon::Monitor, p.foreground));
        title_row(ui, p, CONTROL_HEIGHT, icon, "You have control", Weight::SemiBold, |ui| {
            ui.add_enabled_ui(!busy, |ui| {
                if TextButton::new(ButtonKind::Primary, "Hand back").icon(Icon::Play).show(ui, p).clicked() {
                    commands.push(state.cua.control("release_control"));
                }
            });
            if show_popout
                && IconButton::new(Icon::ExternalLink, "Open in desktop tab")
                    .show(ui, p)
                    .clicked()
            {
                *pop_out_tab = true;
            }
        });
        let error = state.cua.action_error.as_ref().or(state.cua.control.error.as_ref());
        if let Some(error) = error {
            notice(ui, p, Icon::CircleAlert, Tone::Danger, error);
        }
        let who = status.takeover.paused_by.as_deref();
        let by = who.map(|who| format!(" by {who}")).unwrap_or_default();
        ui.add(
            egui::Label::new(muted(
                p,
                format!("The agent is paused{by}. Click the screen to use its mouse and keyboard."),
            ))
            .wrap(),
        );

        let area = Rect::from_min_size(ui.cursor().min, ui.available_size().max(Vec2::splat(80.0)).floor());
        let stream_ok = state.cua_stream_supported();
        let prefer_shm = state.cua_prefer_shm();
        // It hangs from the top, close to the text above it.
        poll_screen(ui, &mut state.cua, Screen::OwnDesktop, true, stream_ok, prefer_shm, commands);
        let height = state
            .cua
            .preview(Screen::OwnDesktop)
            .display_texture(ui.ctx())
            .map_or(area.height(), |(_, size)| {
                (area.width() * size.y / size.x.max(1.0)).min(area.height()).floor()
            })
            .max(1.0);
        let (area, resp) = ui.allocate_exact_size(Vec2::new(area.width(), height), Sense::click_and_drag());
        match fit_screen(ui, &mut state.cua, Screen::OwnDesktop, p, area) {
            Err(note) => {
                state.cua.control.canvas = None;
                ui.painter().rect(
                    area,
                    surface_radius(p, 8),
                    p.surface2,
                    Stroke::new(1.0, p.border),
                    StrokeKind::Inside,
                );
                let loading = state.cua.preview(Screen::OwnDesktop).error.is_none();
                paint_canvas_placeholder(ui, p, area, &note, loading);
            }
            Ok((rect, full)) => {
                state.cua.control.canvas = Some(ActiveCanvas { rect, full });
                forward_input(ui, &mut state.cua, &resp, rect, full);
                let stroke = if resp.has_focus() {
                    Stroke::new(2.0, p.border_focus)
                } else {
                    Stroke::new(1.0, p.border)
                };
                ui.painter()
                    .rect_stroke(rect, surface_radius(p, 4), stroke, StrokeKind::Outside);
            }
        }
        resp.widget_info(|| WidgetInfo::labeled(Role::Canvas, true, "Desktop of the agent"));
        commands.extend(state.cua.send_input());
    });
}

/// Foreground layer ID for the zero-lag remote cursor sprite.
pub fn cursor_layer_id() -> egui::LayerId {
    egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("cua_remote_cursor"))
}

/// Earliest possible OS-input forwarding hook (`eframe::App::raw_input_hook`), running BEFORE
/// `egui` layout/tessellation on Linux, macOS, and Windows. Writes hover pointer moves straight
/// into the lock-free SHM SPSC ring (~50 ns, zero syscalls) or pipelined binary VNC wire without
/// waiting for the frame to finish.
pub fn forward_raw_input_early(ctx: &egui::Context, state: &mut AppState, raw: &egui::RawInput) {
    if !state.cua.status.as_ref().is_some_and(CuaStatus::controls_desktop) {
        return;
    }
    let Some(canvas) = state.cua.control.canvas else {
        return;
    };
    if state.cua.control.buttons != 0
        || egui::Popup::is_any_open(ctx)
        || state.command_center.open
        || state.find.open
        || crate::media::is_lightbox_open(ctx)
        || crate::mermaid::is_fullscreen_open(ctx)
    {
        return;
    }
    let mut moved = None;
    for ev in &raw.events {
        match *ev {
            Event::PointerMoved(pos) => moved = Some(pos),
            Event::PointerButton { .. } => return,
            _ => {}
        }
    }
    let Some(pos) = moved else {
        return;
    };
    if !canvas.rect.contains(pos) {
        return;
    }
    if ctx
        .layer_id_at(pos)
        .is_some_and(|layer| layer.order != egui::Order::Background && layer.order != egui::Order::Middle)
    {
        return;
    }
    let current_pass = ctx.cumulative_pass_nr();
    if state.cua.control.hover_handled_pass == Some(current_pass) {
        return;
    }
    let at = (pos - canvas.rect.min) / canvas.rect.size() * canvas.full;
    let last = canvas.full - Vec2::splat(1.0);
    let (x, y) = (at.x.clamp(0.0, last.x) as u16, at.y.clamp(0.0, last.y) as u16);
    state.cua.control.push(InputEvent::Pointer { x, y, buttons: 0, moved: true });
    state.cua.control.hover_handled_pass = Some(current_pass);
    if let Some(cmd) = state.cua.send_input() {
        state.send_cmd(cmd);
    }
}

/// Forwards hover `PointerMoved` events and paints the zero-lag VNC remote cursor sprite without
/// invalidating retained panels (`Pane::Explorer` or `Pane::Conversation`).
pub fn handle_live_hover_and_cursor(ctx: &egui::Context, state: &mut AppState) {
    let controls_desktop = state.cua.status.as_ref().is_some_and(CuaStatus::controls_desktop);
    if !controls_desktop {
        state.cua.control.canvas = None;
        return;
    }
    let Some(canvas) = state.cua.control.canvas else {
        return;
    };
    if egui::Popup::is_any_open(ctx)
        || state.command_center.open
        || state.find.open
        || crate::media::is_lightbox_open(ctx)
        || crate::mermaid::is_fullscreen_open(ctx)
    {
        return;
    }
    let current_pass = ctx.cumulative_pass_nr();
    let place = |pos: Pos2| {
        let at = (pos - canvas.rect.min) / canvas.rect.size() * canvas.full;
        let last = canvas.full - Vec2::splat(1.0);
        (at.x.clamp(0.0, last.x) as u16, at.y.clamp(0.0, last.y) as u16)
    };
    let (hover_pos, moved_pos, any_down) = ctx.input(|i| {
        let mut moved = None;
        for ev in &i.events {
            if let Event::PointerMoved(pos) = *ev {
                moved = Some(pos);
            }
        }
        (i.pointer.latest_pos(), moved, i.pointer.any_down())
    });

    // Ensure no floating overlay/menu lies above the desktop at the pointer.
    let over_canvas = hover_pos.is_some_and(|pos| {
        canvas.rect.contains(pos)
            && ctx
                .layer_id_at(pos)
                .is_none_or(|layer| layer.order == egui::Order::Background || layer.order == egui::Order::Middle)
    });

    // Forward coalesced hover PointerMoved immediately without repainting any panel.
    if let Some(pos) = moved_pos
        && !any_down
        && state.cua.control.hover_handled_pass != Some(current_pass)
        && over_canvas
        && canvas.rect.contains(pos)
    {
        let (x, y) = place(pos);
        let buttons = state.cua.control.buttons;
        state.cua.control.push(InputEvent::Pointer { x, y, buttons, moved: true });
        state.cua.control.hover_handled_pass = Some(current_pass);
        if let Some(cmd) = state.cua.send_input() {
            state.send_cmd(cmd);
        }
    }

    // Paint the exact VNC Cursor (-239) sprite at native pointer refresh rate (0ms lag).
    if let Some(pos) = hover_pos
        && over_canvas
    {
        let preview = state.cua.preview(Screen::OwnDesktop);
        if preview.has_remote_cursor {
            ctx.set_cursor_icon(egui::CursorIcon::None);
            if !preview.cursor_hidden
                && let Some(tex) = &preview.cursor_texture
            {
                let scale = canvas.rect.width() / canvas.full.x.max(1.0);
                let size = tex.resolution_vec2() * scale;
                let hot = Vec2::new(
                    f32::from(preview.cursor_hotspot[0]),
                    f32::from(preview.cursor_hotspot[1]),
                ) * scale;
                let cursor_rect = Rect::from_min_size(pos - hot, size);
                let painter = ctx.layer_painter(cursor_layer_id()).with_clip_rect(canvas.rect);
                painter.image(
                    tex.id(),
                    cursor_rect,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            }
        }
    }
}

/// Turns the input of this frame into input for the desktop, which is `full` large and shown in `rect`.
fn forward_input(ui: &Ui, cua: &mut CuaState, resp: &Response, rect: Rect, full: Vec2) {
    let control = &mut cua.control;
    control.focus = Some(resp.id);
    // Wheel input scrolls the desktop; hover moves are handled zero-repaint in `handle_live_hover_and_cursor`.
    pane::wheel(rect, true);
    if resp.clicked() || resp.drag_started() || resp.is_pointer_button_down_on() {
        resp.request_focus();
    }
    let focused = resp.has_focus();
    if focused {
        ui.memory_mut(|memory| {
            let all = egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true };
            memory.set_focus_lock_filter(resp.id, all);
        });
    }
    let place = |pos: Pos2| {
        let at = (pos - rect.min) / rect.size() * full;
        let last = full - Vec2::splat(1.0);
        (at.x.clamp(0.0, last.x) as u16, at.y.clamp(0.0, last.y) as u16)
    };
    // Something that lies above the page, such as a menu, keeps its clicks.
    let over = resp.contains_pointer();
    let current_pass = ui.ctx().cumulative_pass_nr();
    let skip_hover_move =
        control.hover_handled_pass == Some(current_pass) && control.buttons == 0;
    let (events, hover) = ui.input(|i| (i.events.clone(), i.pointer.latest_pos()));
    let writes = events.iter().any(|event| matches!(event, Event::Text(_)));
    for event in events {
        match event {
            Event::PointerMoved(pos)
                if !skip_hover_move && ((over && rect.contains(pos)) || control.buttons != 0) =>
            {
                let (x, y) = place(pos);
                control.push(InputEvent::Pointer { x, y, buttons: control.buttons, moved: true });
                control.hover_handled_pass = Some(current_pass);
            }
            Event::PointerButton { pos, button, pressed, .. } => {
                let bit = match button {
                    PointerButton::Primary => 1,
                    PointerButton::Middle => 2,
                    PointerButton::Secondary => 4,
                    _ => continue,
                };
                if pressed && over && rect.contains(pos) {
                    control.buttons |= bit;
                } else if !pressed && control.buttons & bit != 0 {
                    // Also outside: a button must not stay down.
                    control.buttons &= !bit;
                } else {
                    continue;
                }
                let (x, y) = place(pos);
                control.push(InputEvent::Pointer { x, y, buttons: control.buttons, moved: false });
            }
            Event::MouseWheel { unit, delta, .. } if over => {
                control.wheel += delta
                    * match unit {
                        MouseWheelUnit::Point => 1.0 / 40.0,
                        MouseWheelUnit::Line => 1.0,
                        MouseWheelUnit::Page => 10.0,
                    };
                let steps = Vec2::new(control.wheel.x.trunc(), control.wheel.y.trunc());
                control.wheel -= steps;
                let (x, y) = place(hover.unwrap_or(rect.center()));
                // The wheel is buttons 4 to 7, which are clicked once for a step.
                for (steps, forward, back) in [(steps.y, 8, 16), (steps.x, 32, 64)] {
                    let button = if steps > 0.0 { forward } else { back };
                    for _ in 0..steps.abs().min(20.0) as u8 {
                        let held = control.buttons;
                        control.push(InputEvent::Pointer { x, y, buttons: held | button, moved: false });
                        control.push(InputEvent::Pointer { x, y, buttons: held, moved: false });
                    }
                }
            }
            Event::Text(text) | Event::Paste(text) | Event::Ime(egui::ImeEvent::Commit(text)) if focused => {
                control.type_text(&text);
            }
            // egui turns these keys into commands.
            Event::Copy if focused => control.chord(egui::Modifiers::CTRL, u32::from(b'c')),
            Event::Cut if focused => control.chord(egui::Modifiers::CTRL, u32::from(b'x')),
            Event::Key { key, pressed: true, modifiers, .. } if focused => {
                if let Some(keysym) = key_keysym(key) {
                    control.chord(modifiers, keysym);
                } else if modifiers.ctrl || modifiers.mac_cmd || modifiers.alt {
                    // With AltGr the character comes as text.
                    let writes = writes && modifiers.ctrl && modifiers.alt;
                    let name = if key == egui::Key::Space { " " } else { key.symbol_or_name() };
                    let mut chars = name.chars();
                    if let (Some(c), None, false) = (chars.next(), chars.next(), writes) {
                        control.chord(modifiers, c.to_ascii_lowercase() as u32);
                    }
                }
            }
            _ => {}
        }
    }
}

const fn state_look(state: PrerequisiteState) -> (Icon, Tone, &'static str) {
    match state {
        PrerequisiteState::Ok => (Icon::CircleCheck, Tone::Success, "Ready"),
        PrerequisiteState::Warning => (Icon::TriangleAlert, Tone::Warning, "Needs attention"),
        PrerequisiteState::Missing => (Icon::CircleX, Tone::Danger, "Missing"),
        PrerequisiteState::Blocked => (Icon::Hourglass, Tone::Neutral, "Waiting"),
        PrerequisiteState::Unknown => (Icon::Info, Tone::Neutral, "Unknown"),
    }
}

/// What the host of the daemon needs for each place, and how to get it.
fn show_setup_card(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    status: &CuaStatus,
    busy: bool,
    commands: &mut Vec<crate::client::UiCommand>,
) {
    if status.prerequisites.is_empty() {
        return;
    }
    // What the other place needs does not hold up this one.
    let needed = |item: &&Prerequisite| match status.resolution.requested {
        CuaTarget::ThisComputer => item.target == EffectiveTarget::ThisComputer,
        CuaTarget::PrivateDesktop => item.target == EffectiveTarget::PrivateDesktop,
        _ => true,
    };
    let open_items = status
        .prerequisites
        .iter()
        .filter(needed)
        .filter(|item| matches!(item.state, PrerequisiteState::Warning | PrerequisiteState::Missing))
        .count();
    card(ui, p, |ui| {
        let was_open = state.cua.setup_open.unwrap_or(open_items > 0);
        let mut open = was_open;
        fold_row(ui, p, "Setup", &mut open, |ui| {
            if open_items == 0 {
                badge(ui, p, Tone::Success, "Ready");
            } else {
                badge(ui, p, Tone::Warning, &format!("{open_items} to do"));
            }
        });
        if open != was_open {
            state.cua.setup_open = Some(open);
        }
        if !open {
            return;
        }
        for target in [EffectiveTarget::ThisComputer, EffectiveTarget::PrivateDesktop] {
            let mut items = status
                .prerequisites
                .iter()
                .filter(|item| item.target == target)
                .peekable();
            if items.peek().is_none() {
                continue;
            }
            hairline(ui, p);
            ui.label(RichText::new(target.label()).font(ui_font(Weight::Medium, 12.0)).color(p.foreground_muted));
            for item in items {
                show_prerequisite(ui, state, p, status, item, busy, commands);
            }
        }
        hairline(ui, p);
        ui.add_enabled_ui(!busy, |ui| {
            if TextButton::new(ButtonKind::Secondary, "Recheck").icon(Icon::RefreshCw).show(ui, p).clicked() {
                commands.push(state.cua.control("refresh_diagnostics"));
            }
        });
    });
}

fn show_prerequisite(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    status: &CuaStatus,
    item: &Prerequisite,
    busy: bool,
    commands: &mut Vec<crate::client::UiCommand>,
) {
    let (icon, tone, label) = state_look(item.state);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        heading_in(ui, p, icon, p.status_text(tone.color(p), p.surface1), &item.label, |ui| {
            badge(ui, p, tone, label);
        });
        // Below the name, not below the icon.
        egui::Frame::new().inner_margin(egui::Margin { left: 24, ..Default::default() }).show(ui, |ui| {
            show_prerequisite_detail(ui, state, p, status, item, busy, commands);
        });
    });
}

fn show_prerequisite_detail(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    status: &CuaStatus,
    item: &Prerequisite,
    busy: bool,
    commands: &mut Vec<crate::client::UiCommand>,
) {
    if !item.detail.is_empty() {
        ui.add(egui::Label::new(muted(p, &item.detail)).wrap());
    }
    if let Some(command) = &item.command {
        option_row(ui, p, "Command", |ui| {
            copy_button(ui, p, "Copy command", command);
            let room = ui.available_width().max(0.0);
            let text = middle_elided_galley(ui.painter(), command, ui_mono(11.5), p.foreground, room);
            let shown = ui.add(egui::Label::new(text).selectable(true));
            tooltip(shown, p, command, None);
        });
    }
    if item.action.as_deref() != Some("pull_image") {
        return;
    }
    let pull = status.private_desktop.pull.as_ref();
    if let Some(pull) = pull.filter(|pull| pull.active) {
        let text = if pull.total > 0 {
            format!("Downloading, {} of {} layers", pull.done, pull.total)
        } else {
            "Downloading".to_owned()
        };
        ui.add(egui::Label::new(muted(p, text)).wrap());
        if pull.total > 0 {
            let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 6.0), Sense::hover());
            paint_meter(ui, p, bar, pull.done as f32 / pull.total as f32, p.meter());
        }
        if !pull.line.trim().is_empty() {
            let line = wrapped_galley(ui, &pull.line, ui_mono(11.5), p.foreground_muted, ui.available_width());
            ui.label(line);
        }
        return;
    }
    if let Some(error) = pull.and_then(|pull| pull.error.as_deref()) {
        notice(ui, p, Icon::CircleAlert, Tone::Danger, error);
    }
    ui.add_enabled_ui(!busy, |ui| {
        if TextButton::new(ButtonKind::Primary, "Pull desktop image").icon(Icon::ArrowDown).show(ui, p).clicked() {
            commands.push(state.cua.control("pull_image"));
        }
    });
}

fn show_local_card(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    status: &CuaStatus,
    busy: bool,
    commands: &mut Vec<crate::client::UiCommand>,
) {
    card(ui, p, |ui| {
        heading(ui, p, Some(Icon::Monitor), "This computer", |ui| {
            let (tone, text) = if !status.local.available && !status.local.using_custom_socket {
                (Tone::Danger, "Missing driver")
            } else if status.local.running {
                (Tone::Success, "Running")
            } else {
                (Tone::Neutral, "Stopped")
            };
            badge(ui, p, tone, text);
        });

        let version_line = match &status.local.version {
            Some(ver) => format!("cua-driver {ver}"),
            None => "cua-driver not detected".to_owned(),
        };
        ui.add(egui::Label::new(muted(p, version_line)).wrap());

        let mut local_enabled = status.config.local_control_enabled;
        ui.add_enabled_ui(!busy, |ui| {
            checkbox(ui, p, &mut local_enabled, "Enable local control");
        });
        if local_enabled != status.config.local_control_enabled {
            commands.push(state.cua.set_config(json!({ "localControlEnabled": local_enabled })));
        }

        let permissions = &status.local.permissions;
        let hint = permissions.action_hint.as_deref();
        let text = [permissions.summary.as_str(), hint.unwrap_or("")].into_iter().filter(|text| !text.is_empty());
        let text = text.collect::<Vec<_>>().join("\n");
        if permissions.accessibility == "denied" || permissions.screen_recording == "denied" {
            notice(ui, p, Icon::TriangleAlert, Tone::Warning, &text);
        } else if !text.is_empty() {
            ui.add(egui::Label::new(muted(p, text)).wrap());
        }

        if !status.local.running || status.local.using_custom_socket {
            state.cua.confirm_stop_local = false;
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(6.0);
            if status.local.running && !status.local.using_custom_socket {
                if state.cua.confirm_stop_local {
                    let answer = ui
                        .add_enabled_ui(!busy, |ui| confirm_removal(ui, p, "Stop driver"))
                        .inner;
                    if let Some(yes) = answer {
                        state.cua.confirm_stop_local = false;
                        if yes {
                            commands.push(state.cua.control("stop_local"));
                        }
                    }
                } else {
                    ui.add_enabled_ui(!busy, |ui| {
                        let btn = TextButton::new(ButtonKind::Secondary, "Stop driver")
                            .icon(Icon::CircleStop)
                            .show(ui, p);
                        if tooltip(btn, p, "Stop the local cua-driver background service", None).clicked() {
                            state.cua.confirm_stop_local = true;
                            state.cua.confirm_stop_private = false;
                            state.cua.confirm_reset_private = false;
                        }
                    });
                }
            } else if !status.local.using_custom_socket {
                let can_start = !busy && status.config.local_control_enabled && status.local.available;
                let disabled_tip = if !status.local.available {
                    Some("Install cua-driver to start local control")
                } else if !status.config.local_control_enabled {
                    Some("Enable local control above first")
                } else {
                    None
                };
                let resp = ui
                    .add_enabled_ui(can_start, |ui| {
                        TextButton::new(ButtonKind::Secondary, "Start driver")
                            .icon(Icon::CirclePlay)
                            .show(ui, p)
                    })
                    .inner;
                let resp = if let Some(tip) = disabled_tip {
                    resp.on_disabled_hover_text(tip)
                } else {
                    resp
                };
                if resp.clicked() {
                    commands.push(state.cua.control("start_local"));
                }
            }
        });

        hairline(ui, p);

        let mut overlay = status.config.cursor_overlay;
        ui.add_enabled_ui(!busy, |ui| {
            checkbox(ui, p, &mut overlay, "Show agent cursor overlay");
        });
        if overlay != status.config.cursor_overlay {
            commands.push(state.cua.set_config(json!({ "cursorOverlay": overlay })));
        }

        if overlay {
            responsive_option_row(ui, p, "Cursor motion", |ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    if let Some(motion) = segmented_control(
                        ui,
                        p,
                        &[
                            (CursorReducedMotion::Auto, "Auto"),
                            (CursorReducedMotion::On, "Reduced"),
                            (CursorReducedMotion::Off, "Full"),
                        ],
                        status.config.cursor_reduced_motion,
                    ) {
                        commands.push(
                            state
                                .cua
                                .set_config(json!({ "cursorReducedMotion": motion.as_str() })),
                        );
                    }
                });
            });
        }
    });
}

fn show_private_desktop_card(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    status: &CuaStatus,
    busy: bool,
    commands: &mut Vec<crate::client::UiCommand>,
) {
    card(ui, p, |ui| {
        heading(ui, p, Some(Icon::Server), "Its own desktop", |ui| {
            let tone = match status.private_desktop.state {
                PrivateDesktopState::Running => Tone::Success,
                PrivateDesktopState::Stopped => Tone::Neutral,
                PrivateDesktopState::ImageMissing | PrivateDesktopState::RuntimeStopped => {
                    Tone::Warning
                }
                PrivateDesktopState::NotInstalled | PrivateDesktopState::Error => Tone::Danger,
                PrivateDesktopState::Unknown => Tone::Neutral,
            };
            badge(ui, p, tone, status.private_desktop.state.label());
        });

        let runtime = status
            .private_desktop
            .runtime
            .as_deref()
            .unwrap_or("No container runtime");
        ui.add(
            egui::Label::new(muted(
                p,
                format!("{runtime} · {}", status.private_desktop.container_name),
            ))
            .wrap(),
        );

        if let Some(hint) = &status.private_desktop.setup_hint
            && status.private_desktop.state != PrivateDesktopState::Running
            && status.prerequisites.is_empty()
        {
            show_hint(ui, p, hint);
        }
        if let Some(err) = &status.private_desktop.error {
            notice(ui, p, Icon::CircleAlert, Tone::Danger, err);
        }

        responsive_option_row(ui, p, "Isolation", |ui| {
            ui.add_enabled_ui(!busy, |ui| {
                if let Some(iso) = segmented_control(
                    ui,
                    p,
                    &[
                        (PrivateDesktopIsolation::Shared, "Shared"),
                        (PrivateDesktopIsolation::PerAgent, "Per-agent"),
                    ],
                    status.config.private_desktop_isolation,
                ) {
                    commands.push(
                        state
                            .cua
                            .set_config(json!({ "privateDesktopIsolation": iso.as_str() })),
                    );
                }
            });
        });

        responsive_option_row(ui, p, "Workspace", |ui| {
            ui.add_enabled_ui(!busy, |ui| {
                if let Some(share) = segmented_control(
                    ui,
                    p,
                    &[
                        (WorkspaceShareMode::Off, "Off"),
                        (WorkspaceShareMode::Ro, "Read-only"),
                        (WorkspaceShareMode::Rw, "Read-write"),
                    ],
                    status.config.private_desktop_share_workspace,
                ) {
                    commands.push(
                        state
                            .cua
                            .set_config(json!({ "privateDesktopShareWorkspace": share.as_str() })),
                    );
                }
            });
        });

        if status.private_desktop.state != PrivateDesktopState::Running {
            state.cua.confirm_stop_private = false;
        }
        if !status.private_desktop.runtime_ready {
            state.cua.confirm_reset_private = false;
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(6.0);
            if status.private_desktop.state == PrivateDesktopState::Running {
                if state.cua.confirm_stop_private {
                    let answer = ui
                        .add_enabled_ui(!busy, |ui| confirm_removal(ui, p, "Stop desktop"))
                        .inner;
                    if let Some(yes) = answer {
                        state.cua.confirm_stop_private = false;
                        if yes {
                            commands.push(state.cua.control("stop_private"));
                        }
                    }
                } else {
                    ui.add_enabled_ui(!busy, |ui| {
                        let btn = TextButton::new(ButtonKind::Secondary, "Stop desktop")
                            .icon(Icon::CircleStop)
                            .show(ui, p);
                        if tooltip(btn, p, "Stop the running private desktop container", None).clicked() {
                            state.cua.confirm_stop_private = true;
                            state.cua.confirm_stop_local = false;
                            state.cua.confirm_reset_private = false;
                        }
                    });
                }
            } else {
                let can_start = !busy
                    && status.private_desktop.runtime_ready
                    && status.private_desktop.image_ready;
                let disabled_tip = if !status.private_desktop.runtime_ready {
                    Some("Start Docker or Podman first")
                } else if !status.private_desktop.image_ready {
                    Some("Pull the desktop image in Setup first")
                } else {
                    None
                };
                let resp = ui
                    .add_enabled_ui(can_start, |ui| {
                        TextButton::new(ButtonKind::Secondary, "Start desktop")
                            .icon(Icon::CirclePlay)
                            .show(ui, p)
                    })
                    .inner;
                let resp = if let Some(tip) = disabled_tip {
                    resp.on_disabled_hover_text(tip)
                } else {
                    resp
                };
                if resp.clicked() {
                    commands.push(state.cua.control("start_private"));
                }
            }

            if state.cua.confirm_reset_private {
                let answer = ui
                    .add_enabled_ui(!busy, |ui| confirm_removal(ui, p, "Reset desktop"))
                    .inner;
                if let Some(yes) = answer {
                    state.cua.confirm_reset_private = false;
                    if yes {
                        commands.push(state.cua.control("reset_private"));
                    }
                }
            } else {
                let can_reset = !busy && status.private_desktop.runtime_ready;
                let resp = ui
                    .add_enabled_ui(can_reset, |ui| {
                        TextButton::new(ButtonKind::Danger, "Reset desktop")
                            .icon(Icon::RotateCcw)
                            .show(ui, p)
                    })
                    .inner;
                let resp = if !status.private_desktop.runtime_ready {
                    resp.on_disabled_hover_text("Start Docker or Podman first")
                } else {
                    tooltip(
                        resp,
                        p,
                        "Stop and recreate the desktop container from scratch",
                        None,
                    )
                };
                if resp.clicked() {
                    state.cua.confirm_reset_private = true;
                    state.cua.confirm_stop_private = false;
                    state.cua.confirm_stop_local = false;
                }
            }
        });
    });
}

fn show_diagnostics_card(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    status: &CuaStatus,
    busy: bool,
    pane_id: Option<u64>,
    commands: &mut Vec<crate::client::UiCommand>,
) {
    card(ui, p, |ui| {
        fold_row(ui, p, "Diagnostics", &mut state.cua.diagnostics_open, |ui| {
            let (tone, label) = match status.local.doctor_ok {
                Some(true) => (Tone::Success, "Healthy"),
                Some(false) => (Tone::Warning, "Warnings"),
                None => (Tone::Neutral, "Not checked"),
            };
            badge(ui, p, tone, label);
        });

        if !state.cua.diagnostics_open {
            return;
        }

        hairline(ui, p);

        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if let Some(bin) = &status.local.binary_path {
                path_row(ui, p, "Binary", "Copy binary path", bin);
            }
            path_row(ui, p, "Socket", "Copy socket path", &status.local.socket_path);
        });

        if !status.local.features.is_empty() {
            let enabled: Vec<_> = status
                .local
                .features
                .iter()
                .filter(|(_, on)| **on)
                .map(|(k, _)| k.replace('_', " "))
                .collect();
            let list = if enabled.is_empty() {
                "none".to_owned()
            } else {
                enabled.join(", ")
            };
            ui.add(egui::Label::new(muted(p, format!("Features: {list}"))).wrap());
        }

        for probe in &status.local.probes {
            let row = ui.horizontal_wrapped(|ui| {
                let (tone, label) = match probe.status.as_str() {
                    "ok" => (Tone::Success, "OK"),
                    "warn" => (Tone::Warning, "Warning"),
                    "error" => (Tone::Danger, "Error"),
                    other => (Tone::Neutral, other),
                };
                badge(ui, p, tone, label);
                ui.label(
                    RichText::new(&probe.label)
                        .font(ui_font(Weight::Medium, 13.0))
                        .color(p.foreground),
                );
                ui.add(egui::Label::new(muted(p, &probe.message)).wrap());
            });
            if let Some(detail) = probe.detail.as_deref().filter(|d| !d.trim().is_empty()) {
                tooltip(row.response, p, detail, None);
            }
        }

        if !status.hints.is_empty() {
            hairline(ui, p);
            for hint in &status.hints {
                show_note(ui, p, &format!("- {hint}"));
            }
        }

        hairline(ui, p);
        ui.add(egui::Label::new(muted(p, "Custom cua-driver socket override (optional)")).wrap());
        let field = text_field(
            ui,
            p,
            ("cua_custom_socket", pane_id),
            &mut state.cua.custom_socket_draft,
            "Such as /tmp/remote-cua.sock",
            ui.available_width(),
            FieldStyle {
                mono: true,
                ..Default::default()
            },
        );
        if field.changed() {
            state.cua.custom_socket_dirty = true;
        }
        let socket_submitted = !busy && field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let mut apply_socket = socket_submitted;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(6.0);
            ui.add_enabled_ui(!busy, |ui| {
                if TextButton::new(ButtonKind::Secondary, "Apply socket")
                    .show(ui, p)
                    .clicked()
                {
                    apply_socket = true;
                }
                if status.config.custom_socket_path.is_some()
                    && TextButton::new(ButtonKind::Ghost, "Clear")
                        .show(ui, p)
                        .clicked()
                {
                    state.cua.custom_socket_draft.clear();
                    state.cua.custom_socket_dirty = false;
                    commands.push(state.cua.set_config(json!({ "customSocketPath": null })));
                }
                if TextButton::new(ButtonKind::Secondary, "Run diagnostics")
                    .icon(Icon::RefreshCw)
                    .show(ui, p)
                    .clicked()
                {
                    commands.push(state.cua.control("refresh_diagnostics"));
                }
            });
        });
        if apply_socket {
            state.cua.custom_socket_dirty = false;
            let val = state.cua.custom_socket_draft.trim();
            let next = if val.is_empty() {
                serde_json::Value::Null
            } else {
                json!(val)
            };
            commands.push(state.cua.set_config(json!({ "customSocketPath": next })));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::PluginListItem;
    use crate::state::ExplorerTab;
    use crate::client::UiCommand;
    use crate::ui::explorer::show_right_explorer;
    use base64::Engine;
    use egui::Modifiers;
    use tokio::sync::mpsc::UnboundedReceiver;

    #[test]
    fn a_hint_that_ends_with_a_command_offers_it() {
        let hint = "Pull the desktop image first: `podman pull ghcr.io/desktop:latest`.";
        assert_eq!(command_at_end(hint), Some(("Pull the desktop image first", "podman pull ghcr.io/desktop:latest")));
        let hints = ["Place `cua-driver` in `~/.local/bin`.", "Try Reset desktop to recreate a clean container.", "Run `it`"];
        for hint in hints {
            assert_eq!(command_at_end(hint), None, "{hint}");
        }
    }

    #[test]
    fn the_row_after_a_command_starts_below_it() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let output = ctx.run_ui(Default::default(), |ui| {
            let top = ui.cursor().top();
            command_box(ui, &p, "one\ntwo\nthree");
            let height = ui.min_rect().bottom() - top;
            assert!(ui.cursor().top() >= top + height, "{} is inside of the box", ui.cursor().top());
        });
        output.drop_without_applying_deltas();
    }

    fn make_state(has_plugin: bool) -> AppState {
        let mut state = AppState::new(
            String::new(),
            None,
            crate::theme::ThemeKind::PaseoDark,
            fastframe_text::detect(),
            None,
            Default::default(),
        );
        state.selected_workspace_id = Some("ws-1".into());
        state.selected_agent_id = Some("agent-1".into());
        state.show_right_explorer = true;
        state.right_explorer_width = 360.0;
        state.explorer.active_tab = ExplorerTab::Cua;
        state.connection = ConnectionState::Connected(Default::default());
        if has_plugin {
            state.plugins.push(PluginListItem {
                id: crate::cua::PLUGIN.into(),
                name: Some("Computer Use".into()),
                enabled: true,
                status: "running".into(),
                ..Default::default()
            });
        }
        state
    }

    fn render_texts(ctx: &egui::Context, state: &mut AppState) -> Vec<String> {
        let screen = egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(820.0, 900.0));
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
    }

    #[test]
    fn gates_cua_tab_when_plugin_missing_and_renders_off_local_private_and_missing_driver_states() {
        let ctx = egui::Context::default();

        // Missing plugin on older daemon -> unavailable empty state, cua_available() false.
        let mut no_plugin = make_state(false);
        assert!(!no_plugin.cua_available());
        let texts = render_texts(&ctx, &mut no_plugin);
        assert!(texts.iter().any(|t| t.contains("The Computer Use plugin is missing")));

        // Plugin present -> renders across off / this-computer / private-desktop / missing-driver.
        let mut state = make_state(true);
        assert!(state.cua_available());
        state.sync_cua(true);
        assert!(render_texts(&ctx, &mut state).iter().any(|t| t == "Loading"));
        let connected = std::mem::replace(&mut state.connection, ConnectionState::Disconnected("gone".into()));
        let texts = render_texts(&ctx, &mut state);
        assert!(texts.iter().any(|t| t == "Not connected") && texts.iter().any(|t| t == "gone"), "{texts:?}");
        state.connection = connected;
        state.sync_cua(true);

        // 1. Off + missing driver
        state.cua.receive(
            state.cua.watch(),
            Ok(serde_json::from_value(json!({
                "agentId": "agent-1",
                "workspaceId": "ws-1",
                "config": { "defaultTarget": "off", "localControlEnabled": false, "cursorOverlay": true },
                "resolution": { "requested": "off", "source": "global", "effective": "off", "ready": true },
                "local": { "available": false, "running": false, "socketPath": "/tmp/cua.sock" },
                "privateDesktop": { "state": "not-installed", "containerName": "paseo-cua-ws-1" },
                "takeover": { "paused": false }
            }))
            .unwrap()),
        );
        let texts_off = render_texts(&ctx, &mut state);
        assert!(texts_off.iter().any(|t| t.contains("Where this agent works")));
        assert!(texts_off.iter().any(|t| t.contains("Missing driver")));
        assert!(texts_off.iter().any(|t| t.contains("Enable local control")));

        // 2. This computer running + paused takeover banner
        state.cua.receive(
            state.cua.watch(),
            Ok(serde_json::from_value(json!({
                "agentId": "agent-1",
                "workspaceId": "ws-1",
                "config": { "defaultTarget": "this-computer", "localControlEnabled": true, "cursorOverlay": true },
                "resolution": { "requested": "this-computer", "source": "agent", "effective": "this-computer", "ready": true },
                "local": { "available": true, "version": "0.73.0", "running": true, "socketPath": "/tmp/cua.sock" },
                "privateDesktop": { "state": "stopped", "containerName": "paseo-cua-ws-1" },
                "takeover": { "paused": true, "pausedBy": "maci" }
            }))
            .unwrap()),
        );
        let texts_local = render_texts(&ctx, &mut state);
        assert!(texts_local.iter().any(|t| t.contains("You have control")));
        assert!(texts_local.iter().any(|t| t.contains("cua-driver 0.73.0")));

        // 3. Private desktop running
        state.cua.receive(
            state.cua.watch(),
            Ok(serde_json::from_value(json!({
                "agentId": "agent-1",
                "workspaceId": "ws-1",
                "config": {
                    "defaultTarget": "private-desktop",
                    "localControlEnabled": false,
                    "cursorOverlay": true,
                    "privateDesktopIsolation": "per-agent",
                    "privateDesktopShareWorkspace": "ro"
                },
                "resolution": { "requested": "private-desktop", "source": "agent", "effective": "private-desktop", "ready": true },
                "local": { "available": true, "version": "0.73.0", "running": false, "socketPath": "/tmp/cua.sock" },
                "privateDesktop": {
                    "runtime": "podman",
                    "runtimeAvailable": true,
                    "runtimeReady": true,
                    "imageReady": true,
                    "state": "running",
                    "containerName": "paseo-cua-agent-abc"
                },
                "takeover": { "paused": false }
            }))
            .unwrap()),
        );
        let texts_private = render_texts(&ctx, &mut state);
        assert!(texts_private.iter().any(|t| t.contains("Its own desktop")));
        assert!(texts_private.iter().any(|t| t.contains("paseo-cua-agent-abc")));
    }

    fn connected() -> (egui::Context, AppState, UnboundedReceiver<UiCommand>) {
        let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
        let (_, event_rx) = crossbeam_channel::unbounded();
        let mut state = make_state(true);
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        state.sync_cua(true);
        (egui::Context::default(), state, sent)
    }

    fn receive(state: &mut AppState, status: serde_json::Value) {
        let mut full = json!({ "agentId": "agent-1", "workspaceId": "ws-1" });
        full.as_object_mut().unwrap().extend(status.as_object().unwrap().clone());
        state.cua.receive(state.cua.watch(), Ok(serde_json::from_value(full).unwrap()));
    }

    /// The texts of one frame of the panel and where they are.
    fn pass(ctx: &egui::Context, state: &mut AppState, events: Vec<Event>) -> Vec<(String, Rect)> {
        texts_of(ctx, Vec2::new(820.0, 1600.0), events, |ui| show_right_explorer(ui, state))
    }

    /// The same for the whole window.
    fn window(ctx: &egui::Context, state: &mut AppState, events: Vec<Event>) -> Vec<(String, Rect)> {
        texts_of(ctx, Vec2::new(1280.0, 900.0), events, |ui| crate::ui::render_app(ui, state))
    }

    fn texts_of(
        ctx: &egui::Context, size: Vec2, events: Vec<Event>, show: impl FnMut(&mut Ui),
    ) -> Vec<(String, Rect)> {
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, size));
        let input = egui::RawInput { screen_rect, events, focused: true, ..Default::default() };
        let mut out = ctx.run_ui(input, show);
        out.textures_delta.clear();
        let texts = out.shapes.into_iter().filter_map(|clipped| match clipped.shape {
            egui::Shape::Text(text) => {
                Some((text.galley.text().to_owned(), Rect::from_min_size(text.pos, text.galley.size())))
            }
            _ => None,
        });
        texts.collect()
    }

    fn at(texts: &[(String, Rect)], wanted: &str) -> Pos2 {
        let found = texts.iter().find(|(text, _)| text == wanted);
        found.unwrap_or_else(|| panic!("{wanted} in {texts:?}")).1.center()
    }

    fn button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Default::default() }
    }

    fn click(ctx: &egui::Context, state: &mut AppState, pos: Pos2) {
        pass(ctx, state, vec![Event::PointerMoved(pos)]);
        pass(ctx, state, vec![button(pos, true)]);
        pass(ctx, state, vec![button(pos, false)]);
    }

    /// The input of each call of `wanted` since the last look.
    fn calls(sent: &mut UnboundedReceiver<UiCommand>, wanted: &str) -> Vec<(u64, serde_json::Value)> {
        let mut found = Vec::new();
        while let Ok(command) = sent.try_recv() {
            if let UiCommand::PluginCall { method, input, call, .. } = command
                && method == wanted
            {
                found.push((call, input));
            }
        }
        found
    }

    fn show_picture(state: &mut AppState, call: u64) {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(1000, 500).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let png = base64::engine::general_purpose::STANDARD.encode(png.into_inner());
        let picture = crate::cua::read_picture(json!({ "ok": true, "base64": png, "hash": "h" }));
        state.receive_cua_picture(call, picture);
    }

    #[test]
    fn the_page_and_the_tab_load_and_offer_to_ask_again() {
        for page in [true, false] {
            let draw = if page { window } else { pass };
            let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
            let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
            let (_, event_rx) = crossbeam_channel::unbounded();
            state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
            state.connection = ConnectionState::Connected(Default::default());
            state.plugins = make_state(true).plugins;
            state.show_right_explorer = !page;
            state.config.experimental_aot_plugins = true;
            if page {
                state.selected_aot_screen = Some((crate::cua::PLUGIN.into(), "cua".into()));
                state.active_view = crate::state::ActiveView::AotPlugin;
            } else {
                state.explorer.active_tab = ExplorerTab::Cua;
            }
            let mut watched = || {
                let mut asked = 0;
                while let Ok(command) = sent.try_recv() {
                    asked += usize::from(matches!(command, UiCommand::WatchCua(Some(_))));
                }
                asked
            };
            let retry = |state: &mut AppState, reason: &str| {
                let texts = draw(&ctx, state, Vec::new());
                at(&texts, reason);
                let pos = at(&texts, "Retry");
                draw(&ctx, state, vec![Event::PointerMoved(pos)]);
                draw(&ctx, state, vec![button(pos, true)]);
                draw(&ctx, state, vec![button(pos, false)]);
                at(&draw(&ctx, state, Vec::new()), "Loading");
            };
            draw(&ctx, &mut state, Vec::new());
            at(&draw(&ctx, &mut state, Vec::new()), "Loading");
            assert_eq!(watched(), 1, "page {page}");
            // No answer at all.
            state.cua.asked_earlier(std::time::Duration::from_secs(21));
            state.changes.pane(Pane::Explorer);
            retry(&mut state, "The Computer Use plugin has not answered.");
            assert_eq!(watched(), 1, "page {page}");
            // A refusal.
            state.cua.receive(state.cua.watch(), Err("The plugin stopped".into()));
            state.changes.pane(Pane::Explorer);
            retry(&mut state, "The plugin stopped");
            assert_eq!(watched(), 1, "page {page}");
            receive(&mut state, json!({}));
            state.changes.pane(Pane::Explorer);
            at(&draw(&ctx, &mut state, Vec::new()), "Where this agent works");
        }
    }

    #[test]
    fn the_places_form_a_two_by_two_grid_with_the_live_screen_in_its_tile() {
        let (ctx, mut state, mut sent) = connected();
        receive(&mut state, json!({
            "config": { "localControlEnabled": false },
            "resolution": { "requested": "off", "source": "agent", "effective": "off", "agentOverride": "off" },
            "privateDesktop": { "state": "running", "runtimeReady": true, "imageReady": true },
        }));
        let texts = pass(&ctx, &mut state, Vec::new());
        // The names are first in the tiles, then in the cards below.
        let [off, auto, local, desktop] = ["Off", "Let it choose", "This computer", "Its own desktop"]
            .map(|name| at(&texts, name));
        let same = |a: f32, b: f32| (a - b).abs() < 1.0;
        assert!(same(off.y, auto.y) && same(local.y, desktop.y) && local.y > off.y + 80.0, "{texts:?}");
        assert!(auto.x > off.x + 100.0 && desktop.x > local.x + 100.0, "{texts:?}");
        assert!(texts.iter().any(|(text, _)| text == "Local control is off"));

        // Only the screen that exists is asked for.
        let asked = calls(&mut sent, "capture_preview");
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert_eq!(asked[0].1["target"], "private-desktop");
        assert!(texts.iter().any(|(text, _)| text == "Loading the screen"));
        show_picture(&mut state, asked[0].0);
        let texts = pass(&ctx, &mut state, Vec::new());
        assert!(!texts.iter().any(|(text, _)| text == "Loading the screen"));

        assert!(!texts.iter().any(|(text, _)| text == "Take control"), "the agent has no screen: {texts:?}");
        // The picture is part of the choice.
        click(&ctx, &mut state, desktop - Vec2::new(0.0, 60.0));
        let chosen = calls(&mut sent, "set_target");
        assert_eq!(chosen.len(), 1, "{chosen:?}");
        assert_eq!((&chosen[0].1["scope"], &chosen[0].1["target"]), (&json!("agent"), &json!("private-desktop")));
    }

    #[test]
    fn setup_lists_what_is_missing_and_pulls_the_desktop_image() {
        let (ctx, mut state, mut sent) = connected();
        let status = |pull: serde_json::Value| json!({
            "resolution": { "requested": "private-desktop", "effective": "unavailable" },
            "privateDesktop": { "state": "image-missing", "runtimeReady": true, "pull": pull },
            "prerequisites": [
                { "id": "driver", "target": "this-computer", "label": "Driver", "state": "missing", "detail": "Not here." },
                { "id": "runtime", "target": "private-desktop", "label": "Docker", "state": "ok", "detail": "Runs" },
                { "id": "image", "target": "private-desktop", "label": "Desktop image", "state": "missing",
                  "detail": "Not downloaded yet.", "command": "docker pull example/desktop", "action": "pull_image" },
                { "id": "new", "target": "private-desktop", "label": "Something new", "state": "from-the-future" },
            ],
        });
        receive(&mut state, status(json!(null)));
        let texts = pass(&ctx, &mut state, Vec::new());
        // The missing driver does not count: the agent works on its own desktop.
        for text in ["1 to do", "Driver", "Ready", "Desktop image", "Missing", "Not downloaded yet.", "Unknown", "Recheck"] {
            at(&texts, text);
        }
        assert!(!texts.iter().any(|(text, _)| text.contains('`')), "{texts:?}");
        click(&ctx, &mut state, at(&texts, "Pull desktop image"));
        let asked = calls(&mut sent, "control");
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert_eq!(asked[0].1["action"], "pull_image");

        receive(&mut state, status(json!({ "active": true, "done": 3, "total": 12, "line": "layer" })));
        let texts = pass(&ctx, &mut state, Vec::new());
        at(&texts, "Downloading, 3 of 12 layers");
        assert!(!texts.iter().any(|(text, _)| text == "Pull desktop image"));

        receive(&mut state, status(json!({ "active": false, "error": "No space left" })));
        let texts = pass(&ctx, &mut state, Vec::new());
        at(&texts, "No space left");
        at(&texts, "Pull desktop image");
    }

    #[test]
    fn mouse_and_keyboard_reach_the_desktop_only_while_the_user_has_control() {
        let (ctx, mut state, mut sent) = connected();
        let status = |paused: bool| json!({
            "resolution": { "requested": "private-desktop", "effective": "private-desktop" },
            "privateDesktop": { "state": "running" },
            "takeover": { "paused": paused },
        });
        receive(&mut state, json!({
            "resolution": { "requested": "private-desktop", "effective": "unavailable" },
            "privateDesktop": { "state": "stopped", "runtimeReady": true, "imageReady": true },
        }));
        let texts = pass(&ctx, &mut state, Vec::new());
        // The first one is beside the choice, the second in the card of the desktop.
        click(&ctx, &mut state, at(&texts, "Start desktop"));
        let (call, input) = calls(&mut sent, "control").remove(0);
        assert_eq!(input["action"], "start_private");
        state.cua.answered("control", call, Ok(json!({ "ok": true })));

        receive(&mut state, status(false));
        let texts = pass(&ctx, &mut state, Vec::new());
        click(&ctx, &mut state, at(&texts, "Take control"));
        assert_eq!(calls(&mut sent, "control")[0].1["action"], "take_control");
        assert!(calls(&mut sent, "send_input").is_empty());

        receive(&mut state, status(true));
        pass(&ctx, &mut state, Vec::new());
        let asked = calls(&mut sent, "capture_preview");
        assert!(asked[0].1.get("maxDimension").is_none(), "in full size: {asked:?}");
        show_picture(&mut state, asked[0].0);
        pass(&ctx, &mut state, Vec::new());
        pass(&ctx, &mut state, Vec::new());
        let id = state.cua.control.focus.expect("the desktop");
        let rect = ctx.read_response(id).expect("is on the page").rect;

        // The middle of the picture is the middle of the screen of 1000 x 500.
        click(&ctx, &mut state, rect.center());
        let (call, first) = calls(&mut sent, "send_input").remove(0);
        let near = |value: &serde_json::Value, wanted: i64| (value.as_i64().unwrap() - wanted).abs() <= 3;
        let event = &first["events"][0];
        assert!(near(&event["x"], 500) && near(&event["y"], 250), "{first}");
        assert!(ctx.memory(|memory| memory.has_focus(id)));

        // The rest waits for the answer, and stays in order.
        let command = Modifiers { ctrl: true, command: true, ..Default::default() };
        let key = |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        pass(&ctx, &mut state, vec![Event::Text("a".into()), key(egui::Key::Tab, Modifiers::NONE), key(egui::Key::L, command)]);
        assert!(calls(&mut sent, "send_input").is_empty());
        let next = state.cua.input_answered(call, Ok(json!({ "ok": true }))).expect("the rest");
        let UiCommand::PluginCall { input, .. } = next else { panic!("a call") };
        let events = input["events"].as_array().unwrap();
        let buttons: Vec<_> = events.iter().filter_map(|event| event["buttons"].as_u64()).collect();
        assert_eq!(buttons, [1, 0]);
        let keys: Vec<_> = events
            .iter()
            .filter_map(|event| Some((event["keysym"].as_u64()?, event["down"].as_bool()?)))
            .collect();
        let (ctrl, tab, a, l) = (0xffe3, 0xff09, 0x61, 0x6c);
        assert_eq!(keys, [(a, true), (a, false), (tab, true), (tab, false), (ctrl, true), (l, true), (l, false), (ctrl, false)]);
        assert!(ctx.memory(|memory| memory.has_focus(id)), "Tab belongs to the desktop");
        assert!(state.terminal_has_focus(&ctx), "shortcuts of the window stay out of the way");

        receive(&mut state, status(false));
        pass(&ctx, &mut state, vec![Event::Text("b".into())]);
        pass(&ctx, &mut state, Vec::new());
        assert!(calls(&mut sent, "send_input").is_empty());
        assert!(!state.terminal_has_focus(&ctx));
    }

    #[test]
    fn vnc_control_stream_uses_binary_wire_and_paints_zero_lag_cursor_without_dirtying_panes() {
        let (ctx, mut state, mut sent) = connected();
        let mut info = crate::protocol::ServerInfo::default();
        info.features.plugin_subscriptions = true;
        state.connection = ConnectionState::Connected(info);
        receive(&mut state, json!({
            "resolution": { "requested": "private-desktop", "effective": "private-desktop" },
            "privateDesktop": { "state": "running" },
            "takeover": { "paused": true },
        }));

        // Opening control mode opens a binary VNC stream (no capture_preview polling!).
        pass(&ctx, &mut state, Vec::new());
        let mut stream_spec = None;
        while let Ok(cmd) = sent.try_recv() {
            match cmd {
                UiCommand::StreamCuaDesktop(Some((generation, spec))) => {
                    stream_spec = Some((generation, spec));
                }
                UiCommand::PluginCall { method, .. } if method == "capture_preview" => {
                    panic!("must not poll capture_preview when VNC stream is supported");
                }
                _ => {}
            }
        }
        let (generation, spec) = stream_spec.expect("StreamCuaDesktop");
        assert_eq!(spec.mode, crate::cua::vnc::RfbMode::Control);
        state.receive_cua_stream_status(&ctx, generation, true, None, None, false);

        // Publish initial full frame + remote cursor sprite into the mailbox.
        spec.mailbox
            .publish_full(egui::ColorImage::new([1000, 500], vec![egui::Color32::BLACK; 500_000]));
        spec.mailbox.publish_cursor(crate::cua::vnc::RemoteCursor {
            hotspot: [3, 4],
            image: Some(egui::ColorImage::new([16, 16], vec![egui::Color32::WHITE; 256])),
        });
        state.receive_cua_stream_frame(&ctx, generation);
        pass(&ctx, &mut state, Vec::new());
        let canvas = state.cua.control.canvas.expect("active canvas");

        // Subsequent dirty-rect patch must NOT dirty Explorer or Conversation panes.
        let _ = std::mem::take(&mut state.changes);
        spec.mailbox.publish_patches(
            [1000, 500],
            vec![crate::cua::vnc::FramePatch {
                pos: [10, 10],
                image: egui::ColorImage::new([32, 32], vec![egui::Color32::BLUE; 1024]),
            }],
            || unreachable!("should stay partial"),
        );
        state.receive_cua_stream_frame(&ctx, generation);
        assert_eq!(state.changes, crate::pane::Changes::default());

        // Hover pointer move over canvas forwards pipelined 6-byte RFB PointerEvent & hides OS cursor
        // with ZERO pane invalidation.
        let center = canvas.rect.center();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(820.0, 1600.0))),
            events: vec![Event::PointerMoved(center)],
            focused: true,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |_| {
            crate::flow::begin_pass(false);
            handle_live_hover_and_cursor(&ctx, &mut state);
        });
        out.textures_delta.clear();
        assert_eq!(out.platform_output.cursor_icon, egui::CursorIcon::None);
        assert_eq!(state.changes, crate::pane::Changes::default());
        let mut wire_packets = Vec::new();
        while let Ok(cmd) = sent.try_recv() {
            if let UiCommand::CuaDesktopWire { payload, .. } = cmd {
                wire_packets.push(payload);
            }
        }
        assert_eq!(wire_packets.len(), 1);
        let id_len = wire_packets[0][0] as usize;
        let rfb = &wire_packets[0][1 + id_len..];
        assert_eq!(rfb.len(), 6);
        assert_eq!(rfb[0], 5); // RFB PointerEvent
        let rx = u16::from_be_bytes([rfb[2], rfb[3]]);
        let ry = u16::from_be_bytes([rfb[4], rfb[5]]);
        assert!((i32::from(rx) - 500).abs() <= 3 && (i32::from(ry) - 250).abs() <= 3);
    }

    #[test]
    fn raw_input_hook_forwards_hover_before_layout_without_duplicating_in_frame() {
        let (ctx, mut state, mut sent) = connected();
        let mut info = crate::protocol::ServerInfo::default();
        info.features.plugin_subscriptions = true;
        state.connection = ConnectionState::Connected(info);
        receive(&mut state, json!({
            "resolution": { "requested": "private-desktop", "effective": "private-desktop" },
            "privateDesktop": { "state": "running" },
            "takeover": { "paused": true },
        }));

        pass(&ctx, &mut state, Vec::new());
        let mut stream_spec = None;
        while let Ok(cmd) = sent.try_recv() {
            if let UiCommand::StreamCuaDesktop(Some((generation, spec))) = cmd {
                stream_spec = Some((generation, spec));
            }
        }
        let (generation, spec) = stream_spec.expect("StreamCuaDesktop");
        state.receive_cua_stream_status(&ctx, generation, true, None, None, false);
        spec.mailbox
            .publish_full(egui::ColorImage::new([1000, 500], vec![egui::Color32::BLACK; 500_000]));
        spec.mailbox.publish_cursor(crate::cua::vnc::RemoteCursor {
            hotspot: [0, 0],
            image: Some(egui::ColorImage::new([8, 8], vec![egui::Color32::WHITE; 64])),
        });
        state.receive_cua_stream_frame(&ctx, generation);
        pass(&ctx, &mut state, Vec::new());
        let canvas = state.cua.control.canvas.expect("active canvas");
        while sent.try_recv().is_ok() {}

        let center = canvas.rect.center();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(820.0, 1600.0))),
            events: vec![Event::PointerMoved(center)],
            focused: true,
            ..Default::default()
        };

        // 1. Pre-layout hook dispatches the pointer move immediately before egui runs.
        forward_raw_input_early(&ctx, &mut state, &raw);
        let mut early_packets = Vec::new();
        while let Ok(cmd) = sent.try_recv() {
            if let UiCommand::CuaDesktopWire { payload, .. } = cmd {
                early_packets.push(payload);
            }
        }
        assert_eq!(early_packets.len(), 1, "raw_input_hook must dispatch before layout");

        // 2. Running the same frame's UI pass must hide the OS cursor without re-sending the move.
        let mut out = ctx.run_ui(raw, |_| {
            crate::flow::begin_pass(false);
            handle_live_hover_and_cursor(&ctx, &mut state);
        });
        out.textures_delta.clear();
        assert_eq!(out.platform_output.cursor_icon, egui::CursorIcon::None);
        let mut dup_packets = Vec::new();
        while let Ok(cmd) = sent.try_recv() {
            if let UiCommand::CuaDesktopWire { payload, .. } = cmd {
                dup_packets.push(payload);
            }
        }
        assert!(dup_packets.is_empty(), "must not duplicate hover move already sent in raw_input_hook: {dup_packets:?}");
    }

    fn render_tab_texts(ctx: &egui::Context, state: &mut AppState) -> Vec<String> {
        let screen = egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 800.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            crate::flow::begin_pass(false);
            show_tab(ui, state);
        });
        out.textures_delta.clear();
        out.shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn desktop_tab_renders_remote_missing_plugin_hint_and_tailremote_states_without_leaking_tokens() {
        let ctx = egui::Context::default();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (_, event_rx) = crossbeam_channel::unbounded();
        let mut state = make_state(false);
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        state.daemon_url = "wss://studio.example.com:6767/ws".into();
        let mut info = crate::protocol::ServerInfo::default();
        info.hostname = "studio".into();
        info.features.plugin_subscriptions = true;
        state.connection = ConnectionState::Connected(info);
        state.open_cua_tab();

        // 1. Remote host without cua-driver explains how to enable it on that remote host.
        let texts = render_tab_texts(&ctx, &mut state);
        assert!(
            texts.iter().any(|t| t.contains("Computer Use is not enabled on studio")),
            "expected remote host setup title, got: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.contains("cua-driver") && t.contains("studio")),
            "expected remote host instructions, got: {texts:?}"
        );

        // 2. Enable plugin + remote TailRemote installed but stopped -> shows Start TailRemote & VNC badge.
        state.plugins.push(PluginListItem {
            id: crate::cua::PLUGIN.into(),
            name: Some("Computer Use".into()),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
        state.sync_cua(false);
        receive(
            &mut state,
            json!({
                "resolution": { "requested": "private-desktop", "effective": "private-desktop" },
                "privateDesktop": { "state": "running", "runtimeReady": true, "imageReady": true },
                "takeover": { "paused": false },
                "tailremote": {
                    "supported": true,
                    "installed": true,
                    "running": false,
                    "mode": "tailscale"
                }
            }),
        );
        let texts = render_tab_texts(&ctx, &mut state);
        assert!(texts.iter().any(|t| t == "Start TailRemote"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "VNC"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Remote"), "{texts:?}");
        while cmd_rx.try_recv().is_ok() {}

        // 3. Remote TailRemote not installed but supported -> shows subtle hint while VNC streams.
        receive(
            &mut state,
            json!({
                "resolution": { "requested": "private-desktop", "effective": "private-desktop" },
                "privateDesktop": { "state": "running", "runtimeReady": true, "imageReady": true },
                "takeover": { "paused": false },
                "tailremote": {
                    "supported": true,
                    "installed": false,
                    "running": false
                }
            }),
        );
        let texts = render_tab_texts(&ctx, &mut state);
        assert!(
            texts.iter().any(|t| t.contains("TailRemote") && t.contains("120fps WebRTC")),
            "expected non-intrusive TailRemote hint, got: {texts:?}"
        );

        // 4. Remote TailRemote running with ?token=... -> renders TailRemote surface and NEVER exposes token!
        let (handle, _br_rx) = crate::browser::BrowserHandle::for_tests();
        state.browser.handle = Some(handle);
        state.cua.transport_pref = CuaTransportPreference::Auto;
        receive(
            &mut state,
            json!({
                "resolution": { "requested": "private-desktop", "effective": "private-desktop" },
                "privateDesktop": { "state": "running", "runtimeReady": true, "imageReady": true },
                "takeover": { "paused": false },
                "tailremote": {
                    "supported": true,
                    "installed": true,
                    "running": true,
                    "mode": "tailscale",
                    "url": "https://studio.ts.net:7443/?token=top-secret-999"
                }
            }),
        );
        let texts = render_tab_texts(&ctx, &mut state);
        assert!(texts.iter().any(|t| t == "TailRemote"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Switch to VNC"), "{texts:?}");
        assert!(
            texts.iter().any(|t| t.contains("https://studio.ts.net:7443/")),
            "expected redacted TailRemote URL, got: {texts:?}"
        );
        assert!(
            texts.iter().all(|t| !t.contains("top-secret-999") && !t.contains("token=")),
            "sensitive token query parameter must never appear in UI text: {texts:?}"
        );
    }

    #[test]
    fn desktop_tab_control_focus_routes_keyboard_away_from_global_shortcuts() {
        let (ctx, mut state, mut sent) = connected();
        let mut info = crate::protocol::ServerInfo::default();
        info.features.plugin_subscriptions = true;
        state.connection = ConnectionState::Connected(info);
        state.show_right_explorer = false;
        state.open_cua_tab();
        receive(
            &mut state,
            json!({
                "resolution": { "requested": "private-desktop", "effective": "private-desktop" },
                "privateDesktop": { "state": "running" },
                "takeover": { "paused": true },
            }),
        );

        let _ = render_tab_texts(&ctx, &mut state);
        let mut stream_spec = None;
        while let Ok(cmd) = sent.try_recv() {
            if let UiCommand::StreamCuaDesktop(Some((generation, spec))) = cmd {
                stream_spec = Some((generation, spec));
            }
        }
        let (generation, spec) = stream_spec.expect("StreamCuaDesktop from Desktop tab");
        state.receive_cua_stream_status(&ctx, generation, true, None, None, false);
        spec.mailbox
            .publish_full(egui::ColorImage::new([640, 360], vec![egui::Color32::BLACK; 640 * 360]));
        state.receive_cua_stream_frame(&ctx, generation);
        let _ = render_tab_texts(&ctx, &mut state);

        let canvas_id = state.cua.control.focus.expect("desktop tab canvas focus id");
        ctx.memory_mut(|m| m.request_focus(canvas_id));
        let _ = render_tab_texts(&ctx, &mut state);
        assert!(
            state.terminal_has_focus(&ctx),
            "focused CUA Desktop tab canvas must suppress global shortcuts"
        );

        // Switching to Conversation and closing Desktop tab clears focus capture cleanly.
        ctx.memory_mut(|m| m.surrender_focus(canvas_id));
        state.close_cua_tab();
        assert_eq!(state.active_view, ActiveView::Conversation);
        assert!(!state.terminal_has_focus(&ctx));
    }

    #[test]
    fn desktop_tab_appears_in_tab_rail_with_remote_host_label_and_closes_cleanly() {
        let ctx = egui::Context::default();
        let mut state = make_state(true);
        state.show_left_sidebar = false;
        state.show_right_explorer = false;
        state.daemon_url = "wss://workstation.example.com:6767/ws".into();
        let mut info = crate::protocol::ServerInfo::default();
        info.hostname = "workstation".into();
        state.connection = ConnectionState::Connected(info);
        state.open_cua_tab();

        let screen = egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| crate::ui::render_app(ui, &mut state),
        );
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t == "Desktop · workstation"),
            "tab rail must show Desktop with remote host label, got: {texts:?}"
        );

        state.close_cua_tab();
        assert!(!state.has_cua_tab());
        assert_eq!(state.active_view, ActiveView::Conversation);
    }

    #[test]
    fn stopped_desktop_without_runtime_shows_single_settings_action() {
        let (ctx, mut state, _sent) = connected();
        state.open_cua_tab();
        receive(
            &mut state,
            json!({
                "resolution": { "requested": "private-desktop", "effective": "unavailable" },
                "privateDesktop": {
                    "state": "stopped",
                    "runtimeReady": false,
                    "imageReady": false
                },
                "takeover": { "paused": false }
            }),
        );
        let texts = render_tab_texts(&ctx, &mut state);
        assert!(texts.iter().any(|t| t == "Open desktop settings"), "{texts:?}");
        assert!(
            !texts.iter().any(|t| t == "Desktop settings"),
            "must not render a duplicate Desktop settings button when primary action already opens settings: {texts:?}"
        );
    }

    #[test]
    fn desktop_tab_settings_opens_while_in_control_and_narrow_toolbar_stacks_without_overlap() {
        let (ctx, mut state, _sent) = connected();
        state.daemon_url = "wss://studio.example.com:6767/ws".into();
        let mut info = crate::protocol::ServerInfo::default();
        info.hostname = "studio".into();
        state.connection = ConnectionState::Connected(info);
        state.open_cua_tab();
        receive(
            &mut state,
            json!({
                "resolution": { "requested": "private-desktop", "effective": "private-desktop" },
                "privateDesktop": { "state": "running", "runtimeReady": true, "imageReady": true },
                "takeover": { "paused": true, "pausedBy": "maci" },
                "tailremote": { "supported": true, "installed": true, "running": false }
            }),
        );

        // 1. Narrow toolbar stacks onto two rows so left controls and right actions never overlap.
        let narrow = texts_of(&ctx, Vec2::new(540.0, 640.0), Vec::new(), |ui| {
            crate::flow::begin_pass(false);
            show_tab(ui, &mut state);
        });
        let own_rect = narrow.iter().find(|(t, _)| t == "Own desktop").expect("Own desktop").1;
        let hand_back_rect = narrow.iter().find(|(t, _)| t == "Hand back").expect("Hand back").1;
        assert!(
            hand_back_rect.top() >= own_rect.bottom(),
            "narrow toolbar should stack actions below selectors instead of overlapping: own={own_rect:?}, hand_back={hand_back_rect:?}"
        );

        // 2. Opening desktop settings while in control renders the settings cards (not show_control).
        state.cua.tab_settings_open = true;
        let texts = render_tab_texts(&ctx, &mut state);
        assert!(
            texts.iter().any(|t| t == "Where this agent works"),
            "desktop settings should stay accessible while user has control: {texts:?}"
        );

        // 3. Paused takeover on ThisComputer still shows Hand back in the toolbar.
        state.cua.tab_settings_open = false;
        receive(
            &mut state,
            json!({
                "config": { "localControlEnabled": true },
                "resolution": { "requested": "this-computer", "effective": "this-computer" },
                "local": { "available": true, "running": true },
                "privateDesktop": { "state": "stopped" },
                "takeover": { "paused": true, "pausedBy": "maci" }
            }),
        );
        let texts = render_tab_texts(&ctx, &mut state);
        assert!(
            texts.iter().any(|t| t == "Hand back"),
            "paused local session must offer Hand back in the toolbar: {texts:?}"
        );
    }
}
