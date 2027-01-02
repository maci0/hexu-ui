//! The host button of the sidebar footer, and the right-click menus of its buttons.

use super::{
    ToolMenuAction, apply_tool_menu_action, configure_sidebar_row, connection_color, connection_status, host_status,
    saved_host_status, show_host_row,
};
use crate::config::{AlertMode, SavedHost};
use crate::icons::Icon;
use crate::keybindings::ShortcutAction;
use crate::state::{ActiveView, AppState, ConnectionState};
use crate::theme::{Palette, ui_font, ui_row};
use crate::toast::Toast;
use crate::ui::widgets::{
    IconButton, MenuRow, context_menu, menu_row, menu_scroll, menu_separator, menu_width, wrapped_galley,
};
use crate::ui::{help, settings};
use egui::{Pos2, Response, RichText, Sense, Ui, Vec2};
use fastframe_fonts::Weight;

fn row(ui: &mut Ui, p: &Palette, icon: Icon, label: &str) -> bool {
    menu_row(ui, p, MenuRow { icon: Some(icon), label, ..Default::default() }).clicked()
}

fn key_row(ui: &mut Ui, p: &Palette, state: &AppState, icon: Icon, label: &str, action: ShortcutAction) -> bool {
    let shortcut = state.config.keybindings.display_for(action);
    menu_row(ui, p, MenuRow { icon: Some(icon), label, shortcut: &shortcut, ..Default::default() }).clicked()
}

fn show_settings(ctx: &egui::Context, state: &mut AppState) {
    state.open_view(ActiveView::Settings);
    state.changes.everything();
    ctx.request_repaint();
}

/// Opens Settings on the section of `target`, raising the settings level if the section needs it.
fn open_target(ctx: &egui::Context, state: &mut AppState, target: &str) {
    let old = state.config.settings_level;
    settings::open_section_for_target(target, &mut state.config.settings_level);
    if state.config.settings_level != old {
        state.config.save();
    }
    show_settings(ctx, state);
}

fn open_connections(ctx: &egui::Context, state: &mut AppState) {
    settings::open_connection_section();
    show_settings(ctx, state);
}

fn current_host(state: &AppState) -> Option<&SavedHost> {
    state.config.hosts.iter().find(|host| saved_host_status(state, host).0)
}

pub(super) fn host_name(state: &AppState) -> &str {
    let saved = current_host(state).map(|host| host.label.as_str());
    match &state.connection {
        ConnectionState::Connected(info) if !info.hostname.is_empty() => &info.hostname,
        ConnectionState::Connected(_) => saved.unwrap_or("Local"),
        _ => saved.unwrap_or("Select host"),
    }
}

fn host_id(state: &AppState) -> Option<&str> {
    match &state.connection {
        ConnectionState::Connected(info) if !info.server_id.is_empty() => Some(&info.server_id),
        _ => current_host(state)?.server_id.as_deref().filter(|id| !id.is_empty()),
    }
}

/// The default popup ID belongs to the context menu of the button.
pub(super) fn host_popup_id(button: egui::Id) -> egui::Id {
    button.with("hosts")
}

/// The button of the current host, with a dot for its connection. Both mouse buttons open the
/// same menu.
pub(super) fn show_host_button(ui: &Ui, state: &mut AppState, p: &Palette, center: Pos2, id: egui::Id) {
    let popup = host_popup_id(id);
    let open = egui::Popup::is_id_open(ui.ctx(), popup);
    let tip = format!("{} · {}", host_name(state), connection_status(state));
    let button = IconButton::new(Icon::Server, &tip)
        .small()
        .active(open)
        .show_at(ui, p, center, id);
    let dot = button.rect.right_bottom() - Vec2::splat(6.0);
    // A rim parts the dot from the icon. Glass has no colour of its own to paint it in.
    if p.glass.is_none() {
        let rim = if p.classic_controls() {
            p.surface_sidebar
        } else if open {
            p.surface_sidebar.blend(super::super::widgets::selected_fill(p))
        } else if button.hovered() || button.has_focus() {
            p.surface_sidebar.blend(super::hover_fill(p))
        } else {
            p.surface_sidebar
        };
        ui.painter().circle_filled(dot, 5.0, rim);
    }
    ui.painter().circle_filled(dot, 3.5, connection_color(state, p));

    egui::Popup::menu(&button)
        .id(popup)
        .align(egui::RectAlign::TOP_START)
        .gap(if p.win2k { 0.0 } else { 4.0 })
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            host_menu(ui, state, p, button.rect.top());
        });
    context_menu(&button, |ui| host_menu(ui, state, p, button.rect.top()));
}

/// The rows of the host menu, which opens above `bottom`.
fn host_menu(ui: &mut Ui, state: &mut AppState, p: &Palette, bottom: f32) {
    let ctx = ui.ctx().clone();
    let screen = ctx.viewport_rect();
    let details: Vec<String> = state.config.hosts.iter().map(|host| host_status(state, p, host).2).collect();
    let rows = state.config.hosts.iter().zip(&details).map(|(host, detail)| (&*host.label, &**detail));
    // With the room of the dots.
    let width = (menu_width(ui, rows) + 22.0).min((screen.width() - 16.0).max(0.0));
    ui.set_width((width - egui::Frame::menu(ui.style()).total_margin().sum().x).max(0.0));

    show_host_summary(ui, state, p);
    menu_separator(ui, p);
    let mut switch_to = None;
    if !state.config.hosts.is_empty() {
        // The other rows take up to this much.
        let room = (bottom - screen.top() - ui_row(356.0)).max(ui_row(84.0));
        menu_scroll(ui, p, room, |ui| {
            for host in &state.config.hosts {
                if show_host_row(ui, state, p, host) {
                    switch_to = Some(host.clone());
                }
            }
        });
        menu_separator(ui, p);
    }
    let is_connected = matches!(state.connection, ConnectionState::Connected(_));
    if row(ui, p, Icon::Plus, "Add host…") {
        state.lan.repair_host = None;
        settings::open_add_host(&ctx);
        show_settings(&ctx, state);
    }
    if is_connected && row(ui, p, Icon::Smartphone, "Access from anywhere…") {
        settings::open_relay_access(&ctx);
        show_settings(&ctx, state);
    }
    if !is_connected && row(ui, p, Icon::RefreshCw, "Reconnect") {
        state.refresh();
        state.changes.everything();
    }
    let id = host_id(state).map(str::to_owned);
    if let Some(id) = id
        && row(ui, p, Icon::Copy, "Copy host ID")
    {
        crate::clipboard::write_clipboard_text(&ctx, &id);
        state.show_toast(Toast::done("Copied host ID"));
    }
    let desktop = if state.cua_is_remote_host() { "Open remote desktop" } else { "Open desktop tab" };
    if is_connected && row(ui, p, Icon::Monitor, desktop) {
        state.open_cua_tab();
    }
    if crate::local_diff::is_local_daemon(&state.daemon_url)
        && row(ui, p, Icon::SquareTerminal, "Local daemon settings")
    {
        settings::open_local_daemon_section();
        show_settings(&ctx, state);
    }
    if row(ui, p, Icon::Plug, "Connection settings") {
        open_connections(&ctx, state);
    }
    if let Some(host) = switch_to.take_if(|host| settings::connect::needs_pairing_link(host)) {
        settings::open_host_repair(&ctx, state, &host.id);
        show_settings(&ctx, state);
    }
    if let Some(host) = switch_to {
        state.connect_to_saved_host(&host);
        state.show_toast(Toast::working(format!("Switching to {}", host.label)));
    }
}

fn show_host_summary(ui: &mut Ui, state: &AppState, p: &Palette) {
    let p = &p.on_own_surface();
    egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 6)).show(ui, |ui| {
        let width = ui.available_width();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let (mark, _) = ui.allocate_exact_size(Vec2::new(22.0, ui_row(20.0)), Sense::hover());
            let dot = Pos2::new(mark.left() + 7.0, mark.center().y);
            ui.painter().circle_filled(dot, 4.0, connection_color(state, p));
            let name = RichText::new(host_name(state)).font(ui_font(Weight::SemiBold, 13.0));
            ui.add(egui::Label::new(name.color(p.foreground)).truncate());
        });
        let mut line = |text: &str| {
            ui.add_space(2.0);
            let font = ui_font(Weight::Regular, 12.0);
            ui.add(egui::Label::new(RichText::new(text).font(font).color(p.foreground_muted)).truncate());
        };
        let status = connection_status(state);
        match state.rtt.filter(|_| matches!(state.connection, ConnectionState::Connected(_))) {
            Some(rtt) => line(&format!("{status} · {}", crate::display::format_latency(rtt))),
            None => line(status),
        }
        // The address of a relay carries its key.
        let endpoint = crate::cua::redact_url_for_display(&state.daemon_url);
        if !endpoint.is_empty() {
            line(&endpoint);
        }
        if let Some(id) = host_id(state) {
            line(&format!("Server ID: {id}"));
        }
        if let ConnectionState::Disconnected(reason) = &state.connection {
            let reason = reason.trim();
            if !reason.is_empty() {
                ui.add_space(2.0);
                let font = ui_font(Weight::Regular, 12.0);
                let tint = p.status_text(
                    if state.reconnecting { p.status_warning } else { p.status_danger },
                    p.surface1,
                );
                ui.label(wrapped_galley(ui, reason, font, tint, width));
            }
        }
    });
}

pub(super) fn zen_menu(button: &Response, state: &mut AppState, p: &Palette) {
    context_menu(button, |ui| {
        let ctx = ui.ctx().clone();
        let label = if state.config.zen_mode { "Leave Zen Mode" } else { "Enter Zen Mode" };
        if key_row(ui, p, state, Icon::Leaf, label, ShortcutAction::ZenMode) {
            state.toggle_zen_mode(&ctx);
        }
        if row(ui, p, Icon::Settings, "Zen Mode settings") {
            open_target(&ctx, state, "settings.zen_mode");
        }
    });
}

/// Turning YOLO mode on always goes through its warning, with `minutes` picked.
fn ask_yolo(state: &mut AppState, minutes: u32) {
    crate::session::remember("yolo/minutes", Some(minutes));
    state.request_toggle_yolo_mode();
}

pub(super) fn yolo_menu(button: &Response, state: &mut AppState, p: &Palette) {
    context_menu(button, |ui| {
        let ctx = ui.ctx().clone();
        if state.yolo_mode {
            if row(ui, p, Icon::Zap, "Turn off YOLO mode") {
                state.disable_yolo_mode();
            }
            if state.yolo_until.is_some() {
                for (minutes, label) in [(15, "Add 15 minutes"), (60, "Add 1 hour")] {
                    if row(ui, p, Icon::Hourglass, label) {
                        state.extend_yolo_mode(minutes);
                    }
                }
            }
        } else {
            if row(ui, p, Icon::Zap, "Turn on YOLO mode…") {
                state.request_toggle_yolo_mode();
            }
            for (minutes, label) in [(15, "Turn on for 15 minutes…"), (60, "Turn on for 1 hour…")] {
                if row(ui, p, Icon::Hourglass, label) {
                    ask_yolo(state, minutes);
                }
            }
        }
        menu_separator(ui, p);
        if row(ui, p, Icon::Settings, "Open YOLO mode") {
            state.open_view(ActiveView::Yolo);
            state.changes.everything();
            ctx.request_repaint();
        }
    });
}

pub(super) fn restart_menu(button: &Response, state: &mut AppState, p: &Palette) {
    context_menu(button, |ui| {
        let ctx = ui.ctx().clone();
        let label = if state.update_ready { "Restart into new build" } else { "Restart UI" };
        if row(ui, p, Icon::CircleArrowUp, label) {
            state.restart_requested = true;
        }
        if (state.updates_itself || state.managed_by_hexu) && row(ui, p, Icon::RefreshCw, "Check for updates") {
            state.check_updates_requested = true;
            state.hexu_updates.check_now(&ctx);
            state.show_toast(Toast::working("Checking for updates"));
        }
        menu_separator(ui, p);
        if row(ui, p, Icon::Settings, "Update settings") {
            open_target(&ctx, state, "settings.updates");
        }
    });
}

pub(super) fn refresh_menu(button: &Response, state: &mut AppState, p: &Palette) {
    context_menu(button, |ui| {
        let ctx = ui.ctx().clone();
        // Offline, refreshing is reconnecting.
        if matches!(state.connection, ConnectionState::Connected(_))
            && row(ui, p, Icon::RefreshCw, "Refresh workspaces and agents")
        {
            state.refresh();
        }
        if row(ui, p, Icon::Plug, "Reconnect to daemon") {
            let (url, password) = (state.daemon_url.clone(), state.daemon_password.clone());
            state.connect_to(url, password);
        }
        menu_separator(ui, p);
        if row(ui, p, Icon::Settings, "Connection settings") {
            open_connections(&ctx, state);
        }
    });
}

pub(super) fn theme_menu(button: &Response, state: &mut AppState, p: &Palette) {
    context_menu(button, |ui| {
        let ctx = ui.ctx().clone();
        if key_row(ui, p, state, Icon::Palette, "Next theme", ShortcutAction::CycleTheme) {
            let next = state.theme.next();
            state.set_theme(&ctx, next);
        }
        if row(ui, p, Icon::Settings, "Appearance settings") {
            open_target(&ctx, state, "settings.theme");
        }
    });
}

pub(super) fn settings_menu(button: &Response, state: &mut AppState, p: &Palette) {
    context_menu(button, |ui| {
        let ctx = ui.ctx().clone();
        if key_row(ui, p, state, Icon::Settings, "Open Settings", ShortcutAction::OpenSettings) {
            show_settings(&ctx, state);
        }
        menu_separator(ui, p);
        if row(ui, p, Icon::Palette, "Appearance") {
            open_target(&ctx, state, "settings.theme");
        }
        if row(ui, p, Icon::Keyboard, "Shortcuts") {
            open_target(&ctx, state, "settings.shortcuts");
        }
        if row(ui, p, Icon::Plug, "Connections") {
            open_connections(&ctx, state);
        }
        if row(ui, p, Icon::Puzzle, "Plugins") {
            settings::open_plugins_section();
            show_settings(&ctx, state);
        }
        menu_separator(ui, p);
        if configure_sidebar_row(ui, p) {
            apply_tool_menu_action(&ctx, state, ToolMenuAction::ConfigureSidebar);
        }
    });
}

pub(super) fn help_menu(button: &Response, state: &mut AppState, p: &Palette) {
    context_menu(button, |ui| {
        let ctx = ui.ctx().clone();
        if row(ui, p, Icon::Keyboard, "Keyboard shortcuts") {
            open_target(&ctx, state, "settings.shortcuts");
        }
        if row(ui, p, Icon::Sparkles, "Feature tour") {
            crate::ui::setup::open_tour(state);
            ctx.request_repaint();
        }
        if row(ui, p, Icon::Bug, "Report a bug") {
            if state.config.builtin_plugin_uis.use_bug_reports() {
                apply_tool_menu_action(&ctx, state, ToolMenuAction::NewBugReport);
            } else {
                ctx.open_url(egui::OpenUrl::new_tab("https://github.com/hexuai/hexu/issues"));
            }
        }
        if row(ui, p, Icon::Copy, "Copy version info") {
            crate::clipboard::write_clipboard_text(&ctx, &help::version_info());
            state.show_toast(Toast::done("Copied version info"));
        }
    });
}

pub(super) fn set_alert_mode(state: &mut AppState, mode: AlertMode) {
    state.config.set_alert_mode(mode);
    state.config.save();
    crate::config::AppConfig::flush_saves();
    if state.toast_undo.is_none() {
        state.show_toast(Toast::done(format!("Notifications: {}", mode.label())));
    }
}

pub(super) fn alerts_menu(button: &Response, state: &mut AppState, p: &Palette) {
    context_menu(button, |ui| {
        let ctx = ui.ctx().clone();
        for mode in [AlertMode::Standard, AlertMode::NeedsInput, AlertMode::Quiet] {
            let selected = state.config.alert_mode() == mode;
            let row = MenuRow { label: mode.label(), selected, ..Default::default() };
            if menu_row(ui, p, row).clicked() && !selected {
                set_alert_mode(state, mode);
            }
        }
        menu_separator(ui, p);
        if row(ui, p, Icon::Settings, "Notification settings") {
            open_target(&ctx, state, "settings.notifications");
        }
    });
}

pub(super) fn clipboard_menu(button: &Response, state: &mut AppState, p: &Palette) {
    context_menu(button, |ui| {
        let ctx = ui.ctx().clone();
        let (icon, label) = if state.clipboard_sync.paused {
            (Icon::Play, "Resume clipboard sync")
        } else {
            (Icon::Pause, "Pause clipboard sync")
        };
        if row(ui, p, icon, label) {
            state.toggle_clipboard_sync_paused();
        }
        menu_separator(ui, p);
        if row(ui, p, Icon::Settings, "Clipboard sync settings") {
            open_connections(&ctx, state);
        }
    });
}
