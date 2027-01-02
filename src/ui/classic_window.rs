//! Shared window controls for Windows 2000 and XP.
use super::command_center::{self, Menu};
use super::titlebar;
use super::widgets::{MenuRow, cached_no_wrap_galley, menu_row, menu_separator};
use crate::icons::Icon;
use crate::keybindings::ShortcutAction;
use crate::protocol::AgentStatus;
use crate::state::{ActiveView, AppState, CommandScope, ConnectionState};
use crate::theme::{Palette, ui_font, ui_row};
use crate::{win2k, winxp};
use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Ui, Vec2, ViewportCommand};
use fastframe_fonts::Weight;
use std::borrow::Cow;

pub(super) fn resize_from_edges(ui: &Ui, window: Rect, salt: &str) {
    let corner = window.shrink(titlebar::RESIZE_BORDER).max;
    let grip = Rect::from_min_max(corner - Vec2::splat(16.0), corner);
    titlebar::show_resize_edges(ui, window, salt, Some(grip));
}

pub(super) fn show_menu_bar(ui: &Ui, state: &mut AppState, p: &Palette, bar: Rect) {
    let ctx = ui.ctx();
    let (salt, pad, inset, gap) = if p.winxp {
        ui.painter().rect_filled(bar, 0.0, winxp::FACE);
        ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, winxp::BORDER_LIGHT));
        ("winxp_menu", 8.0, 2.0, 1.0)
    } else {
        ("win2k_menu", 7.0, 1.0, 0.0)
    };
    let id = |menu: Menu| ui.scope_id().with((salt, menu.label()));
    let one_is_open =
        Menu::ALL.into_iter().any(|menu| egui::Popup::is_id_open(ctx, id(menu).with("popup")));
    let mut x = bar.left() + 2.0 + gap;
    for menu in Menu::ALL {
        let font = ui_font(Weight::Regular, 13.0);
        let galley = cached_no_wrap_galley(ui.painter(), menu.label(), font, p.foreground);
        let width = (galley.size().x + 2.0 * pad).ceil();
        let rect = Rect::from_min_size(Pos2::new(x, bar.top() + inset), Vec2::new(width, bar.height() - 2.0 * inset));
        x = rect.right() + gap;
        let resp = ui.interact(rect, id(menu), Sense::click());
        crate::render_cache::record_widget(&resp);
        let popup = id(menu).with("popup");
        // With one menu open the pointer opens the others.
        if one_is_open && resp.hovered() && !egui::Popup::is_id_open(ctx, popup) {
            egui::Popup::open_id(ctx, popup);
        }
        egui::Popup::menu(&resp).id(popup).align(egui::RectAlign::BOTTOM_START).gap(0.0).show(|ui| {
            ui.set_width(ui_row(250.0));
            ui.spacing_mut().item_spacing.y = 0.0;
            show_menu(ui, state, p, menu);
        });
        let open = egui::Popup::is_id_open(ctx, popup);
        let hot = open || resp.hovered() || resp.has_focus();
        let at = rect.center() - galley.size() * 0.5;
        if p.winxp {
            if hot {
                ui.painter().rect_filled(rect, CornerRadius::same(2), winxp::SELECTION);
            }
            let fg = if hot { Color32::WHITE } else { p.foreground };
            ui.painter().galley_with_override_text_color(at.round(), galley, fg);
        } else {
            if hot {
                let edge = if open { win2k::Edge::SunkenThin } else { win2k::Edge::RaisedThin };
                win2k::paint_bevel(ui.painter(), rect, win2k::FACE, edge);
            }
            let shift = if open { win2k::line(ui.pixels_per_point()) } else { 0.0 };
            ui.painter().galley((at + Vec2::splat(shift)).round(), galley, p.foreground);
        }
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, menu.label()));
    }
}

fn show_menu(ui: &mut Ui, state: &mut AppState, p: &Palette, menu: Menu) {
    if menu == Menu::Tools {
        let row = MenuRow {
            icon: Some(Icon::Search),
            label: "Command palette",
            shortcut: &state.config.keybindings.display_for(ShortcutAction::CommandCenter),
            ..Default::default()
        };
        if menu_row(ui, p, row).clicked() {
            state.command_center.open_with_scope(CommandScope::All);
        }
        menu_separator(ui, p);
    }
    command_center::show_menu(ui, state, p, menu);
    if menu == Menu::File {
        menu_separator(ui, p);
        let row = MenuRow { label: "Exit", ..Default::default() };
        if menu_row(ui, p, row).clicked() {
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        }
    }
}

/// What the open conversation does, or how the connection is while there is none.
pub(super) fn status(state: &AppState) -> Cow<'_, str> {
    match &state.connection {
        ConnectionState::Connecting(url) => return Cow::Owned(format!("Connecting to {url}")),
        ConnectionState::Disconnected(reason) => return Cow::Borrowed(reason),
        ConnectionState::Connected(_) => {}
    }
    let agent = state.selected_agent_id.as_ref().filter(|_| state.active_view == ActiveView::Conversation);
    Cow::Borrowed(match agent.map(|id| state.agent_status(id)) {
        Some(AgentStatus::Running) => "Working",
        Some(AgentStatus::NeedsInput) => "Waiting for your answer",
        Some(AgentStatus::Failed) => "Stopped with an error",
        _ => "Ready",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_frames_resize_from_the_status_grip_and_keep_the_interior_clear() {
        let window = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        for salt in ["win2k_frame", "winxp_frame"] {
            let ctx = egui::Context::default();
            let hover = |pos| {
                let input = egui::RawInput {
                    screen_rect: Some(window),
                    events: vec![egui::Event::PointerMoved(pos)],
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| resize_from_edges(ui, window, salt));
                out.textures_delta.clear();
                out.platform_output.cursor_icon
            };
            hover(window.center());
            assert_eq!(hover(Pos2::new(788.0, 588.0)), egui::CursorIcon::ResizeNwSe);
            assert_eq!(hover(Pos2::new(799.0, 300.0)), egui::CursorIcon::ResizeHorizontal);
            assert_eq!(hover(Pos2::new(790.0, 1.0)), egui::CursorIcon::ResizeNeSw);
            assert_eq!(hover(Pos2::new(775.0, 588.0)), egui::CursorIcon::Default);
        }
    }
}
