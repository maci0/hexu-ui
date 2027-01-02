//! The custom Windows XP Luna window frame: rounded top corners, glossy multi-stop Luna blue
//! titlebar, glossy blue min/max and coral-red close buttons, Luna blue side/bottom frame borders,
//! classic XP menu bar, status bar, and full drag/double-click/resize/system-menu interactions.

use crate::display::home_relative;
use crate::icons::Icon;
use crate::keybindings::ShortcutAction;
use crate::protocol::AgentStatus;
use crate::state::{ActiveView, AppState, CommandScope, ConnectionState};
use crate::theme::{Palette, icon_px, ui_font, ui_row};
use crate::ui::command_center::{self, Menu};
use crate::ui::titlebar::{self, WindowLook};
use crate::ui::widgets::{
    MenuRow, cached_no_wrap_galley, context_menu, menu_row, menu_separator, paint_icon,
    paint_truncated_text, tooltip,
};
use crate::winxp::{self, CaptionKind};
use egui::emath::GuiRounding as _;
use egui::{
    CornerRadius, Mesh, Painter, Pos2, Rect, ResizeDirection,
    Sense, Shape, Stroke, StrokeKind, Ui, Vec2, ViewportCommand,
};
use fastframe_fonts::Weight;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::path::Path;

/// Width of the Luna blue side/bottom window frame that resizes the window.
const FRAME: f32 = 4.0;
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
    let show_bars = !state.focus_mode && !state.vibe.active;
    if show_bars {
        let menu_bar = area.with_max_y(area.top() + ui_row(MENU_BAR));
        show_menu_bar(ui, state, &p, menu_bar);
        area.min.y = menu_bar.bottom();

        let status_bar = area.with_min_y(area.bottom() - ui_row(STATUS_BAR));
        show_status_bar(ui, state, &p, status_bar, look);
        area.max.y = status_bar.top();
    }

    if look.can_resize() {
        resize_from_edges(ui, window, show_bars);
    }

    ui.new_child(egui::UiBuilder::new().id_salt("winxp_client").max_rect(area))
}

/// Formats the window title into a bounded thread-local buffer to avoid per-frame allocation.
fn with_title<R>(state: &AppState, f: impl FnOnce(&str) -> R) -> R {
    thread_local! {
        static TITLE_SCRATCH: RefCell<String> = const { RefCell::new(String::new()) };
    }
    TITLE_SCRATCH.with(|buf| {
        let mut buf = buf.borrow_mut();
        buf.clear();
        super::write_window_title(state, &mut buf);
        let result = f(&buf);
        if buf.capacity() > 256 {
            buf.shrink_to(256);
        }
        result
    })
}

fn show_titlebar(ui: &Ui, state: &AppState, p: &Palette, bar: Rect, look: WindowLook, rounded_top: bool) {
    let ctx = ui.ctx();
    let ppp = ui.pixels_per_point();
    let w = winxp::line(ppp);
    let id = ui.scope_id().with("winxp_titlebar");
    winxp::paint_titlebar(ui.painter(), bar, look.focused, rounded_top);

    let cy = bar.center().y;
    let mark_size = icon_px(18.0).min((bar.height() - 6.0).max(12.0));
    let mark = Rect::from_center_size(Pos2::new(bar.left() + 5.0 + mark_size * 0.5, cy), Vec2::splat(mark_size));
    super::home::paint_logo(ui.painter(), mark.center(), mark.width(), 0.0, mark.center(), true);

    let inset = if look.can_resize() { FRAME } else { 0.0 };
    let drag_top = bar.top() + inset;
    let toggle_size = ViewportCommand::Maximized(!look.maximized);
    // Glossy XP Luna caption buttons on the right (Minimize, Maximize/Restore, Coral-Red Close).
    let btn_side = (bar.height() - 7.0).clamp(18.0, 26.0).round();
    let btn_size = Vec2::splat(btn_side);
    let btn_top = (bar.center().y - btn_side * 0.5).round().max(drag_top);
    let mut right = (bar.right() - 5.0).round();
    let (resize_name, resize_kind) = if look.maximized {
        ("Restore", CaptionKind::Restore)
    } else {
        ("Maximize", CaptionKind::Maximize)
    };
    let button_specs = [
        ("Close", CaptionKind::Close, ViewportCommand::Close),
        (resize_name, resize_kind, toggle_size.clone()),
        ("Minimize", CaptionKind::Minimize, ViewportCommand::Minimized(true)),
    ];
    let mut buttons = Vec::with_capacity(button_specs.len());
    for (name, kind, command) in button_specs {
        let button = Rect::from_min_size(Pos2::new(right - btn_size.x, btn_top), btn_size);
        right = button.left() - 3.0;
        buttons.push((name, kind, command, button));
    }

    // Keep the drag strip disjoint from the outer resize border and the caption buttons so
    // pressing or jittering on window controls never initiates a window drag.
    let drag_left = bar.left() + inset;
    let drag_right = (right - 2.0).max(drag_left);
    let drag_rect = Rect::from_min_max(Pos2::new(drag_left, drag_top), Pos2::new(drag_right, bar.bottom()));
    // Not `Sense::click_and_drag`: it does nothing for the keyboard, so Tab goes past it.
    let grip = ui.interact(drag_rect, id, Sense::CLICK | Sense::DRAG);
    crate::render_cache::record_widget(&grip);
    titlebar::handle_titlebar_grip(ctx, &grip, look);
    context_menu(&grip, |ui| {
        for (label, shortcut, usable, command) in [
            ("Restore", "", look.maximized, toggle_size.clone()),
            ("Minimize", "", true, ViewportCommand::Minimized(true)),
            ("Maximize", "", !look.maximized, toggle_size.clone()),
            ("Close", "Alt+F4", true, ViewportCommand::Close),
        ] {
            if label == "Close" {
                menu_separator(ui, p);
            }
            let row = MenuRow { label, shortcut, ..Default::default() };
            if ui.add_enabled_ui(usable, |ui| menu_row(ui, p, row)).inner.clicked() {
                ui.ctx().send_viewport_cmd(command);
            }
        }
    });

    for (name, kind, command, button) in buttons {
        let resp = caption_button(ui, button, id.with(name), kind, name, look.focused);
        crate::render_cache::record_widget(&resp);
        if tooltip(resp, p, name, None).clicked() {
            ctx.send_viewport_cmd(command);
        }
    }

    // Crisp bold white title text with authentic XP drop shadow.
    let left = mark.right() + 5.0;
    let max_w = (right - 8.0 - left).max(0.0);
    if max_w > 0.0 {
        let font = ui_font(Weight::Bold, 13.0);
        let text_color = if look.focused { winxp::WINDOW } else { winxp::TITLE_IDLE_TEXT };
        with_title(state, |text| {
            if look.focused {
                paint_truncated_text(
                    ui.painter(),
                    left + w,
                    cy + w,
                    max_w,
                    text,
                    font.clone(),
                    winxp::TITLE_SHADOW,
                );
            }
            paint_truncated_text(ui.painter(), left, cy, max_w, text, font, text_color);
        });
    }
}

/// Draws a Windows XP Luna blue caption bar inside dialogs. Returns whether Close was clicked.
pub fn dialog_caption(ui: &mut Ui, title: &str, pad: f32) -> bool {
    const EDGE: f32 = 2.0;
    if !winxp::is_active() {
        return false;
    }
    let w = winxp::line(ui.pixels_per_point());
    let height = ui_row(24.0);
    let size = Vec2::new(ui.available_width().max(0.0), height + EDGE);
    let (slot, _) = ui.allocate_exact_size(size, Sense::hover());
    let top = slot.top() - pad + EDGE;
    let bar = Rect::from_x_y_ranges(
        slot.left() - pad + EDGE..=slot.right() + pad - EDGE,
        top..=top + height,
    );
    // Match the 4px dialog frame corner radius inset by EDGE.
    winxp::paint_titlebar_with_radius(ui.painter(), bar, true, 3.0);
    let btn_side = (height - 6.0).clamp(16.0, 22.0).round();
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
    if width > 0.0 {
        let font = ui_font(Weight::Bold, 13.0);
        paint_truncated_text(
            ui.painter(),
            left + w,
            bar.center().y + w,
            width,
            title,
            font.clone(),
            winxp::TITLE_SHADOW,
        );
        paint_truncated_text(ui.painter(), left, bar.center().y, width, title, font, winxp::WINDOW);
    }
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

fn show_menu_bar(ui: &Ui, state: &mut AppState, p: &Palette, bar: Rect) {
    const PAD: f32 = 8.0;
    let ctx = ui.ctx().clone();
    let ppp = ui.pixels_per_point();
    let w = winxp::line(ppp);
    let bar = bar.round_to_pixels(ppp);
    ui.painter().rect_filled(bar, 0.0, winxp::FACE);
    ui.painter().hline(
        bar.x_range(),
        bar.bottom() - w * 0.5,
        Stroke::new(w, winxp::BORDER_LIGHT),
    );

    let id = |menu: Menu| ui.scope_id().with(("winxp_menu", menu.label()));
    let one_is_open =
        Menu::ALL.into_iter().any(|menu| egui::Popup::is_id_open(&ctx, id(menu).with("popup")));
    let mut x = bar.left() + 3.0;
    for menu in Menu::ALL {
        let font = ui_font(Weight::Regular, 13.0);
        let galley = cached_no_wrap_galley(ui.painter(), menu.label(), font, p.foreground);
        let width = (galley.size().x + 2.0 * PAD).ceil();
        if x + width > bar.right() - 2.0 {
            break;
        }
        let rect = Rect::from_min_size(Pos2::new(x, bar.top() + 2.0), Vec2::new(width, (bar.height() - 4.0).max(0.0)))
            .round_to_pixels(ppp);
        x = rect.right() + 1.0;
        let resp = ui.interact(rect, id(menu), Sense::click());
        crate::render_cache::record_widget(&resp);
        let popup = id(menu).with("popup");
        if one_is_open && resp.hovered() && !egui::Popup::is_id_open(&ctx, popup) {
            egui::Popup::open_id(&ctx, popup);
        }
        egui::Popup::menu(&resp).id(popup).align(egui::RectAlign::BOTTOM_START).gap(0.0).show(|ui| {
            ui.set_width(ui_row(250.0));
            ui.spacing_mut().item_spacing.y = 0.0;
            show_menu(ui, state, p, menu);
        });
        let open = egui::Popup::is_id_open(&ctx, popup);
        let hot = open || resp.hovered() || resp.has_focus();
        if hot {
            ui.painter().rect_filled(rect, CornerRadius::same(2), winxp::SELECTION);
        }
        if resp.has_focus() && !open {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(2),
                Stroke::new(w, winxp::FOCUS_BLUE_INNER),
                StrokeKind::Inside,
            );
        }
        let fg = if hot { winxp::WINDOW } else { p.foreground };
        let at = (rect.center() - galley.size() * 0.5).round_to_pixels(ppp);
        ui.painter().galley_with_override_text_color(at, galley, fg);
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

fn status(state: &AppState) -> Cow<'_, str> {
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

fn show_status_bar(ui: &Ui, state: &AppState, p: &Palette, bar: Rect, look: WindowLook) {
    const PAD: f32 = 7.0;
    let painter = ui.painter();
    let ppp = ui.pixels_per_point();
    let w = winxp::line(ppp);
    let bar = bar.round_to_pixels(ppp);
    let font = ui_font(Weight::Regular, 12.0);
    let cy = bar.center().y;

    // Classic XP Luna status bar: warm cream gradient with top border line.
    let stops = [
        (0.0, winxp::SURFACE_SOFT),
        (0.20, winxp::FACE),
        (1.0, winxp::STATUS_BOTTOM),
    ];
    painter.add(Shape::mesh(winxp::vgrad_rounded_mesh(bar, 0.0, 0.0, &stops)));
    painter.hline(bar.x_range(), bar.top() + w * 0.5, Stroke::new(w, winxp::BORDER_LIGHT));

    let mut rest = bar.shrink2(Vec2::new(3.0, 2.0));
    if look.can_resize() {
        paint_xp_grip(painter, bar.max - Vec2::splat(2.0));
        rest.max.x -= 16.0;
    }

    let pane = |rest: &mut Rect, width: f32| -> Option<Rect> {
        if rest.width() < 12.0 {
            return None;
        }
        let rect = rest.with_min_x((rest.right() - width).max(rest.left())).round_to_pixels(ppp);
        rest.max.x = (rect.left() - 3.0).max(rest.left());
        if rect.width() >= 2.0 * w && rect.height() >= 2.0 * w {
            let mut m = Mesh::default();
            m.add_colored_rect(Rect::from_min_max(rect.min, Pos2::new(rect.right() - w, rect.top() + w)), winxp::BORDER_LIGHT);
            m.add_colored_rect(
                Rect::from_min_max(Pos2::new(rect.left(), rect.top() + w), Pos2::new(rect.left() + w, rect.bottom() - w)),
                winxp::BORDER_LIGHT,
            );
            m.add_colored_rect(Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - w), rect.max), winxp::WINDOW);
            m.add_colored_rect(
                Rect::from_min_max(Pos2::new(rect.right() - w, rect.top()), Pos2::new(rect.right(), rect.bottom() - w)),
                winxp::WINDOW,
            );
            painter.add(Shape::mesh(m));
        }
        let inner_pad = PAD.min(rect.width() * 0.5);
        Some(rect.shrink2(Vec2::new(inner_pad, 0.0)))
    };
    let text_w = |text: &str| {
        cached_no_wrap_galley(painter, text, font.clone(), p.foreground).size().x.ceil() + 1.0
    };

    if state.frame_stats.show_hud
        && rest.width() >= ui_row(COUNTER_PANE) + 48.0
        && let Some(inside) = pane(&mut rest, ui_row(COUNTER_PANE))
    {
        COUNTER.set(Some(inside.right_center()));
    }

    let (icon, tint, host) = match &state.connection {
        ConnectionState::Connected(info) if info.hostname.is_empty() => (Icon::Monitor, p.status_success, "local"),
        ConnectionState::Connected(info) => (Icon::Monitor, p.status_success, info.hostname.as_str()),
        ConnectionState::Connecting(_) => (Icon::Network, p.status_warning, "Connecting"),
        ConnectionState::Disconnected(_) => (Icon::CircleAlert, p.status_danger, "Offline"),
    };
    let widest = bar.width() * 0.25;
    let icon_size = icon_px(12.0).min((bar.height() - 6.0).max(10.0));
    let icon_gap = icon_size + 6.0;
    let host_w = (text_w(host) + icon_gap).min(widest) + 2.0 * PAD;
    if rest.width() >= host_w + 48.0
        && let Some(inside) = pane(&mut rest, host_w)
    {
        paint_icon(ui, icon, Pos2::new(inside.left() + icon_size * 0.5, cy), icon_size, tint);
        let left = inside.left() + icon_gap;
        paint_truncated_text(painter, left, cy, (inside.right() - left).max(0.0), host, font.clone(), p.foreground);
    }

    let running = state.agents.values().filter(|agent| agent.snapshot.is_running()).count();
    if running > 0 {
        let text = format!("{running} running");
        let w = text_w(&text) + 2.0 * PAD;
        if rest.width() >= w + 48.0
            && let Some(inside) = pane(&mut rest, w)
        {
            paint_truncated_text(painter, inside.left(), cy, inside.width().max(0.0), &text, font.clone(), p.foreground);
        }
    }
    if let Some(directory) = state.selected_directory() {
        let directory = home_relative(Path::new(directory));
        let w = text_w(&directory).min(widest * 1.5) + 2.0 * PAD;
        if rest.width() >= w + 48.0
            && let Some(inside) = pane(&mut rest, w)
        {
            paint_truncated_text(painter, inside.left(), cy, inside.width().max(0.0), &directory, font.clone(), p.foreground);
        }
    }
    if let Some(inside) = pane(&mut rest, f32::INFINITY) {
        paint_truncated_text(painter, inside.left(), cy, inside.width().max(0.0), &status(state), font, p.foreground);
    }
}

/// Paints the classic Windows XP dotted diagonal resize grip at the bottom-right status corner.
fn paint_xp_grip(painter: &Painter, corner: Pos2) {
    let ppp = painter.ctx().pixels_per_point();
    let w = winxp::line(ppp);
    let corner = corner.round_to_pixels(ppp);
    let dot = Vec2::splat((2.0 * w).max(1.5));
    let mut mesh = Mesh::default();
    for row in 0..3 {
        for col in 0..=(2 - row) {
            let at = Pos2::new(
                corner.x - 3.0 * w - (col as f32) * 4.0 * w,
                corner.y - 3.0 * w - (row as f32) * 4.0 * w,
            )
            .round_to_pixels(ppp);
            mesh.add_colored_rect(Rect::from_min_size(at, dot), winxp::BORDER_SOFT);
            mesh.add_colored_rect(
                Rect::from_min_size((at + Vec2::splat(w)).round_to_pixels(ppp), Vec2::splat(w)),
                winxp::WINDOW,
            );
        }
    }
    painter.add(Shape::mesh(mesh));
}

/// The edge or corner of `window` at `pos`, for a pointer on its Luna frame border.
fn edge_at(window: Rect, pos: Pos2) -> Option<ResizeDirection> {
    const CORNER: f32 = 18.0;
    if !window.contains(pos) || window.shrink(FRAME).contains(pos) {
        return None;
    }
    let north = pos.y < window.top() + CORNER;
    let south = pos.y > window.bottom() - CORNER;
    let west = pos.x < window.left() + CORNER;
    let east = pos.x > window.right() - CORNER;
    Some(match (north, south, west, east) {
        (true, _, true, _) => ResizeDirection::NorthWest,
        (true, _, _, true) => ResizeDirection::NorthEast,
        (_, true, true, _) => ResizeDirection::SouthWest,
        (_, true, _, true) => ResizeDirection::SouthEast,
        (true, ..) => ResizeDirection::North,
        (_, true, ..) => ResizeDirection::South,
        (_, _, true, _) => ResizeDirection::West,
        _ => ResizeDirection::East,
    })
}

fn resize_from_edges(ui: &Ui, window: Rect, has_status_grip: bool) {
    let id = ui.scope_id().with("winxp_frame");
    let inside = window.shrink(FRAME);
    let sides = [
        Some(window.with_max_y(inside.top())),
        Some(window.with_min_y(inside.bottom())),
        Some(window.with_max_x(inside.left())),
        Some(window.with_min_x(inside.right())),
        has_status_grip.then(|| Rect::from_min_max(inside.max - Vec2::splat(16.0), inside.max)),
    ];
    for (i, side) in sides.into_iter().enumerate() {
        let Some(side) = side else { continue };
        let resp = ui.interact(side, id.with(i), Sense::DRAG);
        crate::render_cache::record_widget(&resp);
        let Some(pos) = resp.interact_pointer_pos().or_else(|| resp.hover_pos()) else {
            continue;
        };
        let direction = edge_at(window, pos).unwrap_or(ResizeDirection::SouthEast);
        ui.ctx().set_cursor_icon(titlebar::cursor_for_resize(direction));
        if resp.drag_started_by(egui::PointerButton::Primary) {
            titlebar::begin_window_resize(ui.ctx(), direction);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn luna_frame_resizes_edges_and_corners() {
        let window = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        for (at, direction) in [
            ((400.0, 1.0), ResizeDirection::North),
            ((400.0, 599.0), ResizeDirection::South),
            ((1.0, 300.0), ResizeDirection::West),
            ((799.0, 300.0), ResizeDirection::East),
            ((10.0, 1.0), ResizeDirection::NorthWest),
            ((1.0, 10.0), ResizeDirection::NorthWest),
            ((790.0, 1.0), ResizeDirection::NorthEast),
            ((1.0, 590.0), ResizeDirection::SouthWest),
            ((799.0, 590.0), ResizeDirection::SouthEast),
        ] {
            assert_eq!(edge_at(window, at.into()), Some(direction), "{at:?}");
        }
        assert_eq!(edge_at(window, Pos2::new(6.0, 300.0)), None);
        assert_eq!(edge_at(window, Pos2::new(-1.0, 300.0)), None);
    }

    #[test]
    fn xp_grip_batches_into_single_mesh() {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            paint_xp_grip(ui.painter(), Pos2::new(100.0, 100.0));
        });
        out.textures_delta.clear();
        assert_eq!(out.shapes.len(), 1, "XP resize grip must batch into one mesh");
        let Shape::Mesh(mesh) = &out.shapes[0].shape else {
            panic!("expected batched mesh");
        };
        assert!(mesh.is_valid() && !mesh.is_empty());
    }

    #[test]
    fn xp_dialog_caption_respects_active_theme() {
        let ctx = egui::Context::default();
        winxp::set_active(false);
        let mut closed = true;
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            closed = dialog_caption(ui, "Test", 12.0);
        });
        assert!(!closed);

        winxp::set_active(true);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            closed = dialog_caption(ui, "A very long Windows XP Luna dialog title that truncates cleanly", 12.0);
        });
        winxp::set_active(false);
        out.textures_delta.clear();
        assert!(!closed);
        assert!(!out.shapes.is_empty());
    }
}
