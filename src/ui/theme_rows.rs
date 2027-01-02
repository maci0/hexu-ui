//! The menu of themes, and a small picture of the app in the colours of a theme.
use super::command_center::paint_inline_pill;
use super::widgets::{
    Tone, menu_caption, menu_filter, menu_message, menu_scroll, paint_hover, paint_icon, paint_truncated_text,
};
use crate::icons::Icon;
use crate::theme::{Palette, ThemeKind, icon_px, ui_font, ui_row};
use crate::theme_list::{ThemeChoice, ThemeGroups, ThemeRef};
use egui::emath::GuiRounding as _;
use egui::{Align, CornerRadius, FocusDirection, Key, Modifiers, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;

/// What the pointer and the keys do in a theme menu.
#[derive(Default)]
pub(super) struct Pointed {
    pub picked: Option<ThemeChoice>,
    pub hovered: Option<ThemeChoice>,
    pub focused: Option<ThemeChoice>,
}

/// The filter and the rows under it. The arrow keys go from the filter through every group.
/// `find` lists the themes for what is typed, and `auto` gives the colours of Auto.
pub(super) fn theme_menu<'a>(
    ui: &mut Ui,
    p: &Palette,
    find: impl FnOnce(&str) -> ThemeGroups<'a>,
    is_selected: impl Fn(ThemeRef<'a>) -> bool,
    auto: impl Fn() -> [Palette; 2],
) -> Pointed {
    let p = &p.on_own_surface();
    let mut pointed = Pointed::default();
    let filter = menu_filter(ui, p, "Filter themes");
    let groups = find(&filter.query);
    let Some(&(first, _)) = groups.iter().flat_map(|(_, themes)| themes.iter()).next() else {
        menu_message(ui, p, "No theme matches");
        return pointed;
    };
    if filter.entered {
        pointed.picked = Some(first.choice());
        ui.close();
        return pointed;
    }
    let had_focus = ui.memory(|m| m.focused());
    let (down, up) = ui.input_mut(|i| {
        let mut pressed = |key| had_focus.is_some() && i.consume_key(Modifiers::NONE, key);
        (pressed(Key::ArrowDown), pressed(Key::ArrowUp))
    });
    // egui would look for the nearest widget, also in the panels behind the menu.
    let focus = |row: &Response| {
        row.ctx.memory_mut(|m| {
            m.move_focus(FocusDirection::None);
            m.request_focus(row.id);
        });
        row.scroll_to_me(None);
    };
    let room = ui.available_height();
    menu_scroll(ui, p, room, |ui| {
        if filter.changed {
            ui.scroll_to_cursor(Some(Align::TOP));
        }
        let mut before: Option<Response> = None;
        let mut is_next = down && had_focus == Some(filter.field);
        for (group, themes) in &groups {
            if themes.is_empty() {
                continue;
            }
            if let Some(group) = group {
                menu_caption(ui, p, group.label());
            }
            for &(theme, _) in themes {
                let selected = is_selected(theme);
                let paint = |painter: &egui::Painter, rect, outline| match theme {
                    ThemeRef::Builtin(ThemeKind::Auto) => paint_sample(painter, rect, &auto(), outline),
                    _ => paint_sample(painter, rect, &[theme.palette()], outline),
                };
                let resp = ui.push_id(theme.key(), |ui| theme_row(ui, p, theme, selected, paint)).inner;
                if filter.opened && selected {
                    // At once: a scroll still under way drops the one a key press asks for.
                    resp.scroll_to_me_animation(Some(Align::Center), egui::style::ScrollAnimation::none());
                }
                if std::mem::take(&mut is_next) {
                    focus(&resp);
                } else if had_focus == Some(resp.id) {
                    is_next = down;
                    if up {
                        match &before {
                            Some(row) => focus(row),
                            None => ui.memory_mut(|m| {
                                m.move_focus(FocusDirection::None);
                                m.request_focus(filter.field);
                            }),
                        }
                    }
                }
                if resp.clicked() {
                    pointed.picked = Some(theme.choice());
                    ui.close();
                } else {
                    if resp.hovered() {
                        pointed.hovered = Some(theme.choice());
                    }
                    if resp.has_focus() {
                        pointed.focused = Some(theme.choice());
                    }
                }
                before = Some(resp);
            }
        }
        // On the last row, there is nowhere further down to go.
        if is_next {
            ui.memory_mut(|m| m.move_focus(FocusDirection::None));
        }
    });
    pointed
}

/// A row of a theme menu. `paint` draws the picture, and only for a row that is in view.
fn theme_row(
    ui: &mut Ui,
    p: &Palette,
    theme: ThemeRef,
    selected: bool,
    paint: impl FnOnce(&egui::Painter, Rect, egui::Color32),
) -> Response {
    let size = Vec2::new(ui.available_width(), ui_row(34.0));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), selected, theme.full_name())
    });
    if resp.gained_focus() {
        resp.scroll_to_me(None);
    }
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let hot = resp.hovered() || resp.has_focus();
    if p.classic_controls() && hot {
        let radius = if p.winxp { CornerRadius::same(2) } else { CornerRadius::ZERO };
        ui.painter().rect_filled(rect, radius, p.surface_selected);
    } else {
        paint_hover(ui, p, resp.id, rect, CornerRadius::same(6), hot);
        if resp.has_focus() {
            ui.painter().rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, p.border_focus), StrokeKind::Inside);
        }
    }
    let p = &if p.classic_controls() && hot { p.on_selection() } else { *p };
    let outline = if p.classic_controls() && hot { p.foreground_extra_muted } else { p.border_accent };
    let cy = rect.center().y;
    let sample = Rect::from_center_size(Pos2::new(rect.left() + 32.0, cy), Vec2::new(48.0, 26.0))
        .round_to_pixels(ui.pixels_per_point());
    paint(ui.painter(), sample, outline);
    let left = sample.right() + 12.0;
    let weight = if selected { Weight::Medium } else { Weight::Regular };
    let check_size = icon_px(14.0);
    let check_x = rect.right() - 8.0 - check_size * 0.5;
    let mut right = check_x - check_size * 0.5 - 7.0;
    if let ThemeRef::Plugin(_) = theme
        && right - left >= 52.0
    {
        right = paint_inline_pill(ui, p, right, cy, Tone::Neutral, "Plugin");
    }
    paint_truncated_text(ui.painter(), left, cy, right - left, theme.name(), ui_font(weight, 13.0), p.foreground);
    if selected {
        let at = Pos2::new(check_x, cy);
        paint_icon(ui, Icon::Check, at, 14.0, p.accent_text());
    }
    resp
}

/// A picture of the app: sidebar, canvas with two lines of text, and a raised card with the accent.
/// Several themes share it side by side.
pub(super) fn paint_sample(painter: &egui::Painter, rect: Rect, colors: &[Palette], outline: egui::Color32) {
    const RADIUS: u8 = 4;
    if colors.is_empty() || !rect.is_positive() {
        return;
    }
    let share = rect.width() / colors.len() as f32;
    for (index, t) in colors.iter().enumerate() {
        let left = rect.left() + share * index as f32;
        let part = Rect::from_min_size(Pos2::new(left, rect.top()), Vec2::new(share, rect.height()));
        let painter = painter.with_clip_rect(painter.clip_rect().intersect(part));
        // The whole picture, so that only its outer corners are round.
        let radius = CornerRadius::same(RADIUS);
        if let Some(g) = t.glass {
            super::glass::paint_preview_aurora(&painter, rect, radius, g);
            let [r, g_, b, _] = t.surface0.to_array();
            let canvas = egui::Color32::from_rgba_unmultiplied(r, g_, b, g.card_alpha);
            painter.rect_filled(rect, radius, canvas);
        } else {
            painter.rect_filled(rect, radius, t.surface0);
        }
        let side = (share * 0.24).round();
        let at_edge = if index == 0 { radius } else { CornerRadius::ZERO };
        let sidebar = Rect::from_min_size(part.min, Vec2::new(side, part.height()));
        painter.rect_filled(sidebar, CornerRadius { ne: 0, se: 0, ..at_edge }, t.surface_sidebar);

        let (left, width) = (sidebar.right() + 3.0, (share - side - 6.0).max(0.0));
        let block = |x: f32, y: f32, w: f32, h: f32, color| {
            if w > 0.0 && h > 0.0 {
                let block = Rect::from_min_size(Pos2::new(left + x, part.top() + y), Vec2::new(w, h));
                painter.rect_filled(block, 1.0, color);
            }
        };
        block(0.0, 4.0, (width * 0.85).round(), 2.0, t.foreground);
        block(0.0, 8.0, (width * 0.55).round(), 2.0, t.foreground_muted);
        let card = (part.height() - 16.0).max(0.0);
        block(0.0, 13.0, width, card, t.surface2);
        let accent = (width * 0.45).round();
        block((width - accent - 2.0).max(0.0), 15.0, accent, (card - 4.0).max(0.0), t.accent);
        if index > 0 {
            painter.vline(part.left(), part.y_range(), Stroke::new(1.0, outline));
        }
    }
    painter.rect_stroke(rect, RADIUS, Stroke::new(1.0, outline), StrokeKind::Inside);
}
