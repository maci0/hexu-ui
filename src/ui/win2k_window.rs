//! The window of the Windows 2000 theme: its frame, caption, menu bar and status bar.

use crate::display::home_relative;
use crate::icons::Icon;
use crate::keybindings::ShortcutAction;
use crate::protocol::AgentStatus;
use crate::state::{ActiveView, AppState, CommandScope, ConnectionState};
use crate::theme::{Palette, icon_px, ui_font, ui_row};
use crate::ui::command_center::{self, Menu};
use crate::ui::titlebar::{self, WindowLook};
use crate::ui::widgets::{
    MenuRow, cached_no_wrap_galley, context_menu, menu_row, menu_separator, paint_truncated_text,
    paint_win2k_icon, tooltip,
};
use crate::win2k::{self, Edge, Glyph, Win2kIcon};
use egui::emath::GuiRounding as _;
use egui::{Painter, Pos2, Rect, ResizeDirection, Sense, Shape, Ui, Vec2, ViewportCommand};
use fastframe_fonts::Weight;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::path::Path;

/// Width of the frame that resizes the window.
const FRAME: f32 = 4.0;
const CAPTION: f32 = 20.0;
const MENU_BAR: f32 = 22.0;
const STATUS_BAR: f32 = 22.0;
/// Width of the pane of the status bar that holds the frame counter.
const COUNTER_PANE: f32 = 168.0;

thread_local! {
    static COUNTER: Cell<Option<Pos2>> = const { Cell::new(None) };
}

/// The middle of the right edge of the frame counter, while the status bar has a pane for it.
pub fn counter_anchor() -> Option<Pos2> {
    COUNTER.get()
}

/// Forgets the pane of the frame counter in a theme that has no status bar.
pub fn hide() {
    COUNTER.set(None);
}

/// Draws the window around its content and returns the part of it that is left.
pub fn show(ui: &mut Ui, state: &mut AppState) -> Ui {
    let look = titlebar::look();
    let p = state.palette;
    let window = ui.max_rect();
    let mut area = window;
    if look.can_resize() {
        win2k::paint_bevel(ui.painter(), window, win2k::FACE, Edge::Window);
        area = window.shrink(FRAME);
    } else {
        ui.painter().rect_filled(window, 0.0, win2k::FACE);
    }
    if look.bare && !look.fullscreen {
        let caption = area.with_max_y(area.top() + ui_row(CAPTION));
        show_caption(ui, state, &p, caption, look);
        area.min.y = caption.bottom() + 1.0;
    }
    COUNTER.set(None);
    let show_bars = !state.focus_mode && !state.vibe.active;
    if show_bars {
        let menu_bar = area.with_max_y(area.top() + ui_row(MENU_BAR));
        show_menu_bar(ui, state, &p, menu_bar);
        area.min.y = menu_bar.bottom();
        let status_bar = area.with_min_y(area.bottom() - ui_row(STATUS_BAR));
        show_status_bar(ui, state, &p, status_bar, look);
        area.max.y = status_bar.top() - 2.0;
    }
    if look.can_resize() {
        resize_from_edges(ui, window, show_bars);
    }
    ui.new_child(egui::UiBuilder::new().id_salt("win2k_client").max_rect(area))
}

/// Formats the window caption into a bounded thread-local buffer to avoid per-frame allocation.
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

fn show_caption(ui: &Ui, state: &AppState, p: &Palette, bar: Rect, look: WindowLook) {
    let ctx = ui.ctx();
    let id = ui.scope_id().with("win2k_caption");
    let (colors, text) = if look.focused {
        (win2k::CAPTION, win2k::HILIGHT)
    } else {
        (win2k::IDLE_CAPTION, win2k::FACE)
    };
    win2k::paint_caption(ui.painter(), bar, colors);
    let cy = bar.center().y;
    let mark_size = icon_px(16.0).min((bar.height() - 2.0).max(12.0));
    let mark = Rect::from_center_size(Pos2::new(bar.left() + 2.0 + mark_size * 0.5, cy), Vec2::splat(mark_size));
    super::home::paint_logo(ui.painter(), mark.center(), mark.width(), 0.0, mark.center(), true);

    let toggle_size = ViewportCommand::Maximized(!look.maximized);
    let size = Vec2::new((bar.height() - 2.0).max(12.0), (bar.height() - 4.0).max(10.0));
    let mut right = bar.right() - 2.0;
    let (resize, resize_glyph) =
        if look.maximized { ("Restore", Glyph::Restore) } else { ("Maximize", Glyph::Maximize) };
    let button_specs = [
        ("Close", Glyph::Cross, ViewportCommand::Close, 2.0),
        (resize, resize_glyph, toggle_size.clone(), 0.0),
        ("Minimize", Glyph::Minimize, ViewportCommand::Minimized(true), 0.0),
    ];
    let mut buttons = Vec::with_capacity(button_specs.len());
    for (name, glyph, command, gap) in button_specs {
        let button = Rect::from_min_size(Pos2::new(right - size.x, bar.top() + 2.0), size);
        right = button.left() - gap;
        buttons.push((name, glyph, command, button));
    }

    // Keep the drag strip disjoint from the caption buttons so pressing or jittering on Close /
    // Maximize / Minimize never initiates a window drag.
    let drag_rect = Rect::from_min_max(
        bar.min,
        Pos2::new((right - 2.0).max(bar.left()), bar.bottom()),
    );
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

    for (name, glyph, command, button) in buttons {
        let resp = caption_button(ui, button, id.with(name), glyph, name);
        crate::render_cache::record_widget(&resp);
        if tooltip(resp, p, name, None).clicked() {
            ctx.send_viewport_cmd(command);
        }
    }

    let left = mark.right() + 4.0;
    let font = ui_font(Weight::SemiBold, 13.0);
    let max_w = (right - 6.0 - left).max(0.0);
    if max_w > 0.0 {
        with_title(state, |title| {
            paint_truncated_text(ui.painter(), left, cy, max_w, title, font, text);
        });
    }
}

/// Draws the caption of a dialog in its frame, whose content keeps `pad` from the border. Returns
/// whether its button closes the dialog. The other themes have none.
pub fn dialog_caption(ui: &mut Ui, title: &str, pad: f32) -> bool {
    /// Space between the outline that egui lays out and the inside of the window edge.
    const EDGE: f32 = 2.0;
    if crate::winxp::is_active() {
        return super::winxp_window::dialog_caption(ui, title, pad);
    }
    if !win2k::is_active() {
        return false;
    }
    let height = ui_row(18.0);
    let size = Vec2::new(ui.available_width().max(0.0), height + EDGE);
    let (slot, _) = ui.allocate_exact_size(size, Sense::hover());
    let top = slot.top() - pad + EDGE;
    let bar = Rect::from_x_y_ranges(
        slot.left() - pad + EDGE..=slot.right() + pad - EDGE,
        top..=top + height,
    );
    win2k::paint_caption(ui.painter(), bar, win2k::CAPTION);
    let button = Rect::from_min_size(
        bar.right_top() + Vec2::new(-height, 2.0),
        Vec2::new((height - 2.0).max(12.0), (height - 4.0).max(10.0)),
    );
    let close = caption_button(ui, button, ui.scope_id().with("caption_close"), Glyph::Cross, "Close");
    let left = bar.left() + 5.0;
    let font = ui_font(Weight::SemiBold, 13.0);
    let width = (button.left() - 6.0 - left).max(0.0);
    if width > 0.0 {
        paint_truncated_text(ui.painter(), left, bar.center().y, width, title, font, win2k::HILIGHT);
    }
    close.clicked()
}

fn caption_button(ui: &Ui, rect: Rect, id: egui::Id, glyph: Glyph, name: &str) -> egui::Response {
    let ppp = ui.pixels_per_point();
    let rect = rect.round_to_pixels(ppp);
    let resp = ui.interact(rect, id, Sense::click());
    let held = resp.is_pointer_button_down_on() && resp.hovered();
    let edge = if held { Edge::Pressed } else { Edge::Raised };
    let fill = if resp.hovered() && !held {
        win2k::FACE.lerp_to_gamma(win2k::HILIGHT, 0.35)
    } else {
        win2k::FACE
    };
    win2k::paint_bevel(ui.painter(), rect, fill, edge);
    let pixel = win2k::line(ppp);
    let shift = if held { pixel } else { 0.0 };
    if resp.has_focus() {
        win2k::paint_focus(ui.painter(), rect.shrink(2.0 * pixel), win2k::INK);
    }
    let at = rect.center() + Vec2::splat(shift);
    win2k::paint_glyph(ui.painter(), glyph, at, win2k::INK);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    resp
}

fn show_menu_bar(ui: &Ui, state: &mut AppState, p: &Palette, bar: Rect) {
    const PAD: f32 = 7.0;
    let ctx = ui.ctx().clone();
    let ppp = ui.pixels_per_point();
    let pixel = win2k::line(ppp);
    let id = |menu: Menu| ui.scope_id().with(("win2k_menu", menu.label()));
    let one_is_open =
        Menu::ALL.into_iter().any(|menu| egui::Popup::is_id_open(&ctx, id(menu).with("popup")));
    let mut x = bar.left() + 2.0;
    for menu in Menu::ALL {
        let font = ui_font(Weight::Regular, 13.0);
        let galley = cached_no_wrap_galley(ui.painter(), menu.label(), font, p.foreground);
        let width = (galley.size().x + 2.0 * PAD).ceil();
        if x + width > bar.right() - 2.0 {
            break;
        }
        let rect = Rect::from_min_size(Pos2::new(x, bar.top() + 1.0), Vec2::new(width, bar.height() - 2.0))
            .round_to_pixels(ppp);
        x = rect.right();
        let resp = ui.interact(rect, id(menu), Sense::click());
        crate::render_cache::record_widget(&resp);
        let popup = id(menu).with("popup");
        // With one menu open the pointer opens the others.
        if one_is_open && resp.hovered() && !egui::Popup::is_id_open(&ctx, popup) {
            egui::Popup::open_id(&ctx, popup);
        }
        egui::Popup::menu(&resp).id(popup).align(egui::RectAlign::BOTTOM_START).gap(0.0).show(|ui| {
            ui.set_width(ui_row(250.0));
            ui.spacing_mut().item_spacing.y = 0.0;
            show_menu(ui, state, p, menu);
        });
        let open = egui::Popup::is_id_open(&ctx, popup);
        if open || resp.hovered() || resp.has_focus() {
            let edge = if open { Edge::SunkenThin } else { Edge::RaisedThin };
            win2k::paint_bevel(ui.painter(), rect, win2k::FACE, edge);
        }
        if resp.has_focus() && !open {
            win2k::paint_focus(ui.painter(), rect.shrink(2.0 * pixel), win2k::INK);
        }
        let shift = if open { pixel } else { 0.0 };
        let at = (rect.center() - galley.size() * 0.5 + Vec2::splat(shift)).round_to_pixels(ppp);
        ui.painter().galley(at, galley, p.foreground);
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
    const PAD: f32 = 6.0;
    let painter = ui.painter();
    let font = ui_font(Weight::Regular, 12.0);
    let cy = bar.center().y;
    let mut rest = bar;
    if look.can_resize() {
        paint_grip(painter, bar.max);
        rest.max.x -= 16.0;
    }
    // Takes a pane from the right end of `rest` and returns its inside, if space remains.
    let pane = |rest: &mut Rect, width: f32| -> Option<Rect> {
        if rest.width() < 12.0 {
            return None;
        }
        let rect = rest.with_min_x((rest.right() - width).max(rest.left()));
        rest.max.x = (rect.left() - 2.0).max(rest.left());
        win2k::paint_bevel(painter, rect, win2k::FACE, Edge::SunkenThin);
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
    let (icon, host) = match &state.connection {
        ConnectionState::Connected(info) if info.hostname.is_empty() => (Win2kIcon::Computer, "local"),
        ConnectionState::Connected(info) => (Win2kIcon::Computer, info.hostname.as_str()),
        ConnectionState::Connecting(_) => (Win2kIcon::NetworkConnection, "Connecting"),
        ConnectionState::Disconnected(_) => (Win2kIcon::Error, "Offline"),
    };
    let widest = bar.width() * 0.25;
    let icon_size = icon_px(16.0).min((bar.height() - 4.0).max(12.0));
    let icon_gap = icon_size + 4.0;
    let host_w = (text_w(host) + icon_gap).min(widest) + 2.0 * PAD;
    if rest.width() >= host_w + 48.0
        && let Some(inside) = pane(&mut rest, host_w)
    {
        paint_win2k_icon(painter, icon, Pos2::new(inside.left() + icon_size * 0.5, cy), icon_size, 255);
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

/// Paints the ridges at the corner that resizes the window.
fn paint_grip(painter: &Painter, corner: Pos2) {
    let ppp = painter.ctx().pixels_per_point();
    let w = win2k::line(ppp);
    let corner = corner.round_to_pixels(ppp);
    let mut lines = Vec::with_capacity(9);
    for i in 0..3 {
        let from = 3.0 + 4.0 * i as f32;
        for (offset, color) in [(0.0, win2k::SHADOW), (w, win2k::SHADOW), (2.0 * w, win2k::HILIGHT)] {
            let at = from + offset;
            let points = [corner - Vec2::new(at, w * 0.5), corner - Vec2::new(w * 0.5, at)];
            lines.push(Shape::line_segment(points, (w, color)));
        }
    }
    painter.add(Shape::Vec(lines));
}

/// The edge or corner of `window` at `pos`, for a pointer on its frame.
fn edge_at(window: Rect, pos: Pos2) -> Option<ResizeDirection> {
    /// How far a corner reaches along both of its edges.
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
    let id = ui.scope_id().with("win2k_frame");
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
    fn the_frame_resizes_the_edge_or_the_corner_under_the_pointer() {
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
        assert_eq!(edge_at(window, Pos2::new(5.0, 300.0)), None);
        assert_eq!(edge_at(window, Pos2::new(-1.0, 300.0)), None);
    }

    #[test]
    fn caption_button_focus_uses_high_contrast_ink_and_preserves_bevel_on_hover() {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(18.0, 16.0));
        let id = egui::Id::unique("win2k_cap_test");

        let run_state = |hover: bool, focus: bool| {
            let events = if hover { vec![egui::Event::PointerMoved(rect.center())] } else { vec![egui::Event::PointerGone] };
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::splat(100.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.memory_mut(|m| if focus { m.request_focus(id) } else { m.surrender_focus(id) });
                    caption_button(ui, rect, id, Glyph::Cross, "Close");
                },
            );
            out.textures_delta.clear();
            out.shapes
        };

        let _ = run_state(false, false);
        let idle = run_state(false, false);
        let hovered = run_state(true, false);
        let focused = run_state(false, true);

        assert_ne!(format!("{idle:?}"), format!("{hovered:?}"), "hover must change button appearance");
        assert_ne!(format!("{idle:?}"), format!("{focused:?}"), "focus must change button appearance");
        // Focus mesh must use high-contrast INK rather than low-contrast PEN_FOCUS.
        let has_ink_focus = focused.iter().any(|s| match &s.shape {
            Shape::Mesh(m) => m.texture_id != egui::TextureId::default() && m.vertices.iter().all(|v| v.color == win2k::INK),
            _ => false,
        });
        assert!(has_ink_focus, "caption focus frame must use high-contrast win2k::INK");
    }

    #[test]
    fn dialog_caption_respects_active_theme() {
        let ctx = egui::Context::default();
        win2k::set_active(false);
        crate::winxp::set_active(false);
        let mut closed = true;
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            closed = dialog_caption(ui, "Test", 12.0);
        });
        assert!(!closed);

        win2k::set_active(true);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            closed = dialog_caption(ui, "A very long Windows 2000 dialog title that truncates cleanly", 12.0);
        });
        win2k::set_active(false);
        out.textures_delta.clear();
        assert!(!closed);
        assert!(!out.shapes.is_empty());
    }
}
