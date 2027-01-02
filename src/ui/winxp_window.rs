//! The custom Windows XP Luna window frame: rounded top corners, glossy multi-stop Luna blue
//! titlebar, glossy blue min/max and coral-red close buttons, Luna blue side/bottom frame borders,
//! classic XP menu bar, status bar, and full drag/double-click/resize/system-menu interactions.

use super::classic_window;
use crate::display::home_relative;
use crate::icons::Icon;
use crate::state::{AppState, ConnectionState};
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::titlebar::{self, WindowLook, RESIZE_BORDER as FRAME};
use crate::ui::widgets::{
    cached_no_wrap_galley, paint_icon, paint_truncated_text, tooltip,
};
use crate::winxp::{self, CaptionKind};
use egui::{
    Align2, Color32, CornerRadius, Painter, Pos2, Rect,
    Sense, Shape, Stroke, StrokeKind, Ui, Vec2, ViewportCommand,
};
use fastframe_fonts::Weight;
use std::cell::Cell;
use std::path::Path;

const TITLEBAR: f32 = 28.0;
const MENU_BAR: f32 = 23.0;
const STATUS_BAR: f32 = 22.0;
/// Width of the status bar pane that holds the frame counter.
const COUNTER_PANE: f32 = 168.0;

thread_local! {
    static COUNTER: Cell<Option<Pos2>> = const { Cell::new(None) };
}

/// Anchor for the frame counter HUD inside the XP status bar, when active.
pub fn counter_anchor() -> Option<Pos2> {
    COUNTER.get()
}

/// Clears the status bar frame counter anchor when leaving the Windows XP theme.
pub fn hide() {
    COUNTER.set(None);
}

/// Draws the Windows XP Luna frame, titlebar, menu bar, and status bar, returning the client UI.
pub fn show(ui: &mut Ui, state: &mut AppState) -> Ui {
    let look = titlebar::look();
    let p = state.palette;
    let window = ui.max_rect();
    let rounded_top = look.can_resize();
    let mut area = window;

    if look.can_resize() {
        winxp::paint_window_frame(ui.painter(), window, FRAME, look.focused, rounded_top);
        area = window.shrink(FRAME);
    } else {
        ui.painter().rect_filled(window, 0.0, winxp::FACE);
    }

    if look.bare && !look.fullscreen {
        let bar_h = ui_row(TITLEBAR);
        // Titlebar extends across the full top width (overlapping the top frame border).
        let bar = if look.can_resize() {
            Rect::from_min_max(window.min, Pos2::new(window.right(), window.top() + bar_h))
        } else {
            area.with_max_y(area.top() + bar_h)
        };
        show_titlebar(ui, state, &p, bar, look, rounded_top);
        area.min.y = bar.bottom();
    }

    COUNTER.set(None);
    if !state.focus_mode && !state.vibe.active {
        let menu_bar = area.with_max_y(area.top() + ui_row(MENU_BAR));
        classic_window::show_menu_bar(ui, state, &p, menu_bar);
        area.min.y = menu_bar.bottom();

        let status_bar = area.with_min_y(area.bottom() - ui_row(STATUS_BAR));
        show_status_bar(ui, state, &p, status_bar, look);
        area.max.y = status_bar.top();
    }

    if look.can_resize() {
        classic_window::resize_from_edges(ui, window, "winxp_frame");
    }

    ui.new_child(egui::UiBuilder::new().id_salt("winxp_client").max_rect(area))
}

fn show_titlebar(ui: &Ui, state: &AppState, p: &Palette, bar: Rect, look: WindowLook, rounded_top: bool) {
    let ctx = ui.ctx();
    let id = ui.scope_id().with("winxp_titlebar");
    winxp::paint_titlebar(ui.painter(), bar, look.focused, rounded_top);

    let cy = bar.center().y;
    let mark = Rect::from_center_size(Pos2::new(bar.left() + 14.0, cy), Vec2::splat(18.0));
    super::home::paint_logo(ui.painter(), mark.center(), mark.width(), 0.0, mark.center(), true);

    let toggle_size = ViewportCommand::Maximized(!look.maximized);
    // Glossy XP Luna caption buttons on the right (Minimize, Maximize/Restore, Coral-Red Close).
    let btn_side = (bar.height() - 7.0).clamp(18.0, 23.0);
    let btn_size = Vec2::splat(btn_side);
    let btn_top = (bar.center().y - btn_side * 0.5).round();
    let mut right = bar.right() - 5.0;
    let (resize_name, resize_kind) = if look.maximized {
        ("Restore", CaptionKind::Restore)
    } else {
        ("Maximize", CaptionKind::Maximize)
    };
    let button_specs = [
        ("Close", CaptionKind::Close, ViewportCommand::Close),
        (resize_name, resize_kind, toggle_size),
        ("Minimize", CaptionKind::Minimize, ViewportCommand::Minimized(true)),
    ];
    let mut buttons = Vec::with_capacity(button_specs.len());
    for (name, kind, command) in button_specs {
        let button = Rect::from_min_size(Pos2::new(right - btn_size.x, btn_top), btn_size);
        right = button.left() - 2.5;
        buttons.push((name, kind, command, button));
    }

    // Keep the drag strip disjoint from the outer resize border and the caption buttons so
    // pressing or jittering on window controls never initiates a window drag.
    let inset = if look.can_resize() { FRAME } else { 0.0 };
    let drag_left = bar.left() + inset;
    let drag_top = bar.top() + inset;
    let drag_right = (right - 2.0).max(drag_left);
    let drag_rect = Rect::from_min_max(Pos2::new(drag_left, drag_top), Pos2::new(drag_right, bar.bottom()));
    titlebar::show_drag_and_menu(ui, p, id, drag_rect, look);

    for (name, kind, command, button) in buttons {
        let resp = caption_button(ui, button, id.with(name), kind, name, look.focused);
        crate::render_cache::record_widget(&resp);
        if tooltip(resp, p, name, None).clicked() {
            ctx.send_viewport_cmd(command);
        }
    }

    // Crisp bold white title text with authentic XP drop shadow.
    let left = bar.left() + 28.0;
    let max_w = (right - 8.0 - left).max(0.0);
    let font = ui_font(Weight::Bold, 13.0);
    let text = super::window_title(state);
    if look.focused {
        paint_truncated_text(
            ui.painter(),
            left + 1.0,
            cy + 1.0,
            max_w,
            &text,
            font.clone(),
            winxp::TITLE_SHADOW,
        );
    }
    let text_color = if look.focused { Color32::WHITE } else { winxp::TITLE_IDLE_TEXT };
    paint_truncated_text(ui.painter(), left, cy, max_w, &text, font, text_color);
}

/// Draws a Windows XP Luna blue caption bar inside dialogs. Returns whether Close was clicked.
pub fn dialog_caption(ui: &mut Ui, title: &str, pad: f32) -> bool {
    const EDGE: f32 = 2.0;
    if !winxp::is_active() {
        return false;
    }
    let height = ui_row(24.0);
    let size = Vec2::new(ui.available_width(), height + EDGE);
    let (slot, _) = ui.allocate_exact_size(size, Sense::hover());
    let top = slot.top() - pad + EDGE;
    let bar = Rect::from_x_y_ranges(
        slot.left() - pad + EDGE..=slot.right() + pad - EDGE,
        top..=top + height,
    );
    winxp::paint_titlebar(ui.painter(), bar, true, true);
    let btn_side = (height - 6.0).clamp(16.0, 20.0);
    let button = Rect::from_min_size(
        Pos2::new(bar.right() - btn_side - 4.0, (bar.center().y - btn_side * 0.5).round()),
        Vec2::splat(btn_side),
    );
    let close = caption_button(
        ui,
        button,
        ui.scope_id().with("winxp_dialog_close"),
        CaptionKind::Close,
        "Close",
        true,
    );
    let left = bar.left() + 8.0;
    let width = (button.left() - 6.0 - left).max(0.0);
    let font = ui_font(Weight::Bold, 13.0);
    paint_truncated_text(
        ui.painter(),
        left + 1.0,
        bar.center().y + 1.0,
        width,
        title,
        font.clone(),
        winxp::TITLE_SHADOW,
    );
    paint_truncated_text(ui.painter(), left, bar.center().y, width, title, font, Color32::WHITE);
    close.clicked()
}

fn caption_button(
    ui: &Ui,
    rect: Rect,
    id: egui::Id,
    kind: CaptionKind,
    name: &str,
    focused: bool,
) -> egui::Response {
    let resp = ui.interact(rect, id, Sense::click());
    let held = resp.is_pointer_button_down_on() && resp.hovered();
    winxp::paint_caption_button(
        ui.painter(),
        rect,
        kind,
        focused,
        resp.hovered(),
        held,
        resp.has_focus(),
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    resp
}

fn show_status_bar(ui: &Ui, state: &AppState, p: &Palette, bar: Rect, look: WindowLook) {
    const PAD: f32 = 7.0;
    let painter = ui.painter();
    let font = ui_font(Weight::Regular, 12.0);
    let cy = bar.center().y;

    // Classic XP Luna status bar: warm cream gradient with top border line.
    let stops = [
        (0.0, winxp::SURFACE_SOFT),
        (0.20, winxp::FACE),
        (1.0, winxp::rgb(0xE0_DC_CD)),
    ];
    painter.add(Shape::mesh(winxp::vgrad_rounded_mesh(bar, 0.0, 0.0, &stops)));
    painter.hline(bar.x_range(), bar.top() + 0.5, Stroke::new(1.0, winxp::BORDER_LIGHT));

    let mut rest = bar.shrink2(Vec2::new(3.0, 2.0));
    if look.can_resize() {
        paint_xp_grip(painter, bar.max - Vec2::splat(2.0));
        rest.max.x -= 16.0;
    }

    let pane = |rest: &mut Rect, width: f32| {
        let rect = rest.with_min_x((rest.right() - width).max(rest.left()));
        rest.max.x = rect.left() - 3.0;
        painter.rect_stroke(rect, CornerRadius::same(1), Stroke::new(1.0, winxp::BORDER_LIGHT), StrokeKind::Inside);
        rect.shrink2(Vec2::new(PAD, 0.0))
    };
    let text_w = |text: &str| {
        cached_no_wrap_galley(painter, text, font.clone(), p.foreground).size().x.ceil() + 1.0
    };

    if state.frame_stats.show_hud {
        let inside = pane(&mut rest, ui_row(COUNTER_PANE));
        COUNTER.set(Some(inside.right_center()));
    }

    let (icon, tint, host) = match &state.connection {
        ConnectionState::Connected(info) if info.hostname.is_empty() => (Icon::Monitor, p.status_success, "local"),
        ConnectionState::Connected(info) => (Icon::Monitor, p.status_success, info.hostname.as_str()),
        ConnectionState::Connecting(_) => (Icon::Network, p.status_warning, "Connecting"),
        ConnectionState::Disconnected(_) => (Icon::CircleAlert, p.status_danger, "Offline"),
    };
    let widest = bar.width() * 0.25;
    let inside = pane(&mut rest, (text_w(host) + 18.0).min(widest) + 2.0 * PAD);
    paint_icon(ui, icon, Pos2::new(inside.left() + 6.0, cy), 12.0, tint);
    let left = inside.left() + 18.0;
    paint_truncated_text(painter, left, cy, inside.right() - left, host, font.clone(), p.foreground);

    let running = state.agents.values().filter(|agent| agent.snapshot.is_running()).count();
    if running > 0 {
        let text = format!("{running} running");
        let inside = pane(&mut rest, text_w(&text) + 2.0 * PAD);
        painter.text(Pos2::new(inside.left(), cy), Align2::LEFT_CENTER, text, font.clone(), p.foreground);
    }
    if let Some(directory) = state.selected_directory() {
        let directory = home_relative(Path::new(directory));
        let inside = pane(&mut rest, text_w(&directory).min(widest * 1.5) + 2.0 * PAD);
        paint_truncated_text(painter, inside.left(), cy, inside.width(), &directory, font.clone(), p.foreground);
    }
    let inside = pane(&mut rest, f32::INFINITY);
    paint_truncated_text(painter, inside.left(), cy, inside.width(), &classic_window::status(state), font, p.foreground);
}

/// Paints the classic Windows XP dotted diagonal resize grip at the bottom-right status corner.
fn paint_xp_grip(painter: &Painter, corner: Pos2) {
    for row in 0..3 {
        for col in 0..=(2 - row) {
            let x = corner.x - 3.0 - (col as f32) * 3.5;
            let y = corner.y - 3.0 - (row as f32) * 3.5;
            painter.rect_filled(Rect::from_min_size(Pos2::new(x, y), Vec2::splat(1.5)), 0.0, winxp::BORDER_SOFT);
            painter.rect_filled(
                Rect::from_min_size(Pos2::new(x + 1.0, y + 1.0), Vec2::splat(1.2)),
                0.0,
                winxp::WINDOW,
            );
        }
    }
}
