use super::Pill;
use crate::icons::Icon;
use crate::plugins::DaybreakState;
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::widgets::{
    CONTROL_HEIGHT, Tone, hover_fill, menu_row_height, paint_icon, paint_truncated_text, tooltip,
};
use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DaybreakColors {
    dot: Color32,
    pub(super) text: Color32,
    bg: Color32,
    hover_bg: Color32,
    row_bg: Color32,
    border: Color32,
}

fn daybreak_tone(db: DaybreakState<'_>) -> Tone {
    if db.blocked.is_some() || db.pending || db.error.is_some() {
        Tone::Warning
    } else if db.enabled() {
        Tone::Info
    } else {
        Tone::Danger
    }
}

pub(super) fn daybreak_colors(p: &Palette, db: DaybreakState<'_>) -> DaybreakColors {
    let tone = daybreak_tone(db);
    let dot = tone.fill(p);
    let text = tone.color(p);
    DaybreakColors {
        dot,
        text,
        bg: dot.gamma_multiply(0.16),
        hover_bg: dot.gamma_multiply(0.24),
        row_bg: dot.gamma_multiply(0.10),
        border: dot.gamma_multiply(0.55),
    }
}

pub(super) fn daybreak_tooltip(db: DaybreakState<'_>) -> String {
    if let Some(reason) = db.blocked {
        if db.requested {
            format!("{reason} Click to turn off the saved preference.")
        } else {
            db.error.unwrap_or(reason).to_owned()
        }
    } else if db.pending {
        "Daybreak change queued for the next turn".to_owned()
    } else if let Some(err) = db.error {
        err.to_owned()
    } else if db.enabled() {
        "Daybreak is on for this Codex chat (click to turn off)".to_owned()
    } else {
        "Daybreak is off for this Codex chat (click to turn on)".to_owned()
    }
}

pub(super) fn daybreak_status(daybreak: Option<DaybreakState<'_>>) -> &'static str {
    match daybreak {
        Some(db) if db.blocked.is_some() => "Daybreak unavailable",
        Some(db) if db.pending => "Daybreak (next turn)",
        Some(db) if db.error.is_some() => "Daybreak (unconfirmed)",
        Some(db) if db.enabled() => "Daybreak on",
        _ => "Daybreak off",
    }
}

fn daybreak_unavailable_reason(db: DaybreakState<'_>) -> &str {
    db.blocked.unwrap_or("Daybreak is unavailable for this session.")
}

pub(super) fn daybreak_unavailable_mode_row(ui: &mut Ui, p: &Palette, db: DaybreakState<'_>) -> egui::Response {
    let p = &p.on_own_surface();
    let label = daybreak_status(Some(db));
    let reason = daybreak_unavailable_reason(db);
    let font = ui_font(Weight::Regular, 13.0);
    let label_w = crate::ui::widgets::cached_no_wrap_galley(
        ui.painter(),
        label,
        font.clone(),
        Color32::PLACEHOLDER,
    )
    .size()
    .x;
    let width = if ui.is_sizing_pass() {
        (8.0 + 14.0 + 8.0 + label_w + 8.0 + 14.0 + 8.0).ceil()
    } else {
        ui.available_width().ceil()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, menu_row_height()), Sense::hover());
    let hot = resp.hovered();
    let cy = rect.center().y;
    let left = rect.left() + 8.0;
    let right = rect.right() - 8.0;
    paint_icon(ui, Icon::Sunrise, Pos2::new(left + 7.0, cy), 14.0, p.foreground_extra_muted);
    let info_tint = if hot { p.foreground } else { p.foreground_muted };
    paint_icon(ui, Icon::Info, Pos2::new(right - 7.0, cy), 14.0, info_tint);
    let text_left = left + 22.0;
    let text_room = (right - 22.0 - text_left).max(0.0);
    paint_truncated_text(ui.painter(), text_left, cy, text_room, label, font, p.foreground_muted);

    let spoken = format!("{label}: {reason}");
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, false, &spoken));
    tooltip(resp, p, reason, None)
}

pub(super) fn daybreak_mode_row(ui: &mut Ui, p: &Palette, db: DaybreakState<'_>) -> egui::Response {
    let p = &p.on_own_surface();
    let label = daybreak_status(Some(db));
    let font = ui_font(Weight::Medium, 13.0);
    let label_w = crate::ui::widgets::cached_no_wrap_galley(
        ui.painter(),
        label,
        font.clone(),
        Color32::PLACEHOLDER,
    )
    .size()
    .x;
    let width = if ui.is_sizing_pass() {
        (8.0 + 7.0 + 5.0 + 14.0 + 6.0 + label_w + 10.0 + 28.0 + 8.0).ceil()
    } else {
        ui.available_width().ceil()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, menu_row_height()), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hot = resp.hovered() || resp.has_focus();
    let row_p = if p.classic_controls() && hot {
        p.on_selection()
    } else {
        p.in_row_on(hot, ui.stack().bg_color().blend(hover_fill(p)))
    };
    let colors = daybreak_colors(&row_p, db);
    let radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(2)
    } else {
        CornerRadius::same(5)
    };
    if p.classic_controls() && hot {
        ui.painter().rect_filled(rect, radius, p.surface_selected);
        if resp.has_focus() {
            if p.win2k {
                crate::win2k::paint_focus(ui.painter(), rect.shrink(1.0), p.on_selection().foreground);
            } else {
                ui.painter().rect_stroke(
                    rect,
                    radius,
                    Stroke::new(1.0, p.border_focus),
                    StrokeKind::Inside,
                );
            }
        }
    } else {
        let fill = if hot { colors.hover_bg } else { colors.row_bg };
        ui.painter().rect_filled(rect, radius, fill);
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, p.border_focus),
                StrokeKind::Inside,
            );
        }
    }
    let cy = rect.center().y;
    let left = rect.left() + 8.0;
    let right = rect.right() - 8.0;
    let dot_color = if p.classic_controls() && hot { colors.text } else { colors.dot };
    ui.painter().circle_filled(Pos2::new(left + 3.5, cy), 3.5, dot_color);
    paint_icon(ui, Icon::Sunrise, Pos2::new(left + 19.0, cy), 14.0, colors.text);
    let track = Rect::from_center_size(Pos2::new(right - 14.0, cy), Vec2::new(28.0, 16.0));
    ui.painter().rect_filled(track, CornerRadius::same(8), dot_color);
    if hot {
        ui.painter().rect_stroke(
            track,
            CornerRadius::same(8),
            Stroke::new(1.0, p.hover_border()),
            StrokeKind::Inside,
        );
    }
    let knob_x = if db.enabled() { track.right() - 8.0 } else { track.left() + 8.0 };
    ui.painter().circle_filled(Pos2::new(knob_x, cy), 5.5, row_p.on_accent(dot_color));
    let text_left = left + 31.0;
    let text_room = (track.left() - 8.0 - text_left).max(0.0);
    paint_truncated_text(ui.painter(), text_left, cy, text_room, label, font, colors.text);

    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), db.enabled(), label)
    });
    if resp.clicked() {
        ui.close();
    }
    tooltip(resp, p, &daybreak_tooltip(db), None)
}

pub(in crate::ui) fn daybreak_pill(
    ui: &mut Ui,
    p: &Palette,
    pill: &Pill<'_>,
    max_text_width: f32,
    db: DaybreakState<'_>,
) -> egui::Response {
    let active = db.enabled();
    let interactive = db.can_toggle();
    let colors = daybreak_colors(p, db);
    let font = ui_font(Weight::Regular, 13.0);
    let label = if max_text_width > 0.0 {
        pill.text.as_ref()
    } else {
        ""
    };
    let text_w = if label.is_empty() {
        0.0
    } else {
        let galley = crate::ui::widgets::cached_no_wrap_galley(
            ui.painter(),
            label,
            font.clone(),
            Color32::PLACEHOLDER,
        );
        galley.size().x.min(max_text_width)
    };
    let width = if label.is_empty() {
        ui_row(CONTROL_HEIGHT)
    } else {
        (8.0 + 7.0 + 5.0 + 14.0 + 5.0 + text_w + 8.0).ceil()
    };
    let (rect, mut resp) = ui.allocate_exact_size(
        Vec2::new(width, ui_row(CONTROL_HEIGHT)),
        if interactive { Sense::click() } else { Sense::hover() },
    );
    if interactive {
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    resp.widget_info(|| {
        if db.blocked.is_none() {
            egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), active, pill.text.as_ref())
        } else {
            let role = if interactive { egui::Role::Button } else { egui::Role::Label };
            egui::WidgetInfo::labeled(role, interactive && ui.is_enabled(), &pill.tooltip)
        }
    });
    let hot = interactive && (resp.hovered() || resp.has_focus());
    let bg = if hot { colors.hover_bg } else { colors.bg };
    let border = if interactive && resp.has_focus() {
        p.border_focus
    } else if hot {
        p.hover_border()
    } else {
        colors.border
    };
    let pill_radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same((rect.height() * 0.5) as u8)
    };
    ui.painter().rect_filled(rect, pill_radius, bg);
    ui.painter().rect_stroke(
        rect,
        pill_radius,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    let cy = rect.center().y;
    if label.is_empty() {
        paint_icon(ui, pill.icon, Pos2::new(rect.center().x - 2.0, cy), 14.0, colors.text);
        ui.painter().circle_filled(Pos2::new(rect.right() - 6.0, rect.top() + 7.0), 3.0, colors.dot);
    } else {
        ui.painter().circle_filled(Pos2::new(rect.left() + 11.5, cy), 3.5, colors.dot);
        paint_icon(ui, pill.icon, Pos2::new(rect.left() + 27.0, cy), 14.0, colors.text);
        paint_truncated_text(
            ui.painter(),
            rect.left() + 38.0,
            cy,
            text_w + 2.0,
            label,
            font,
            colors.text,
        );
    }
    tooltip(resp.clone(), p, &pill.tooltip, None);
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::daybreak_state;
    use serde_json::json;

    #[test]
    fn daybreak_pill_never_offers_to_enable_an_unconfirmed_session() {
        let mut agent = crate::protocol::AgentSnapshot::default();
        agent.metadata.insert(crate::plugins::DAYBREAK_PENDING_KEY.into(), json!(true));
        agent.metadata.insert(crate::plugins::DAYBREAK_ERROR_KEY.into(), json!("Sign in again"));
        for requested in [false, true] {
            agent.metadata.insert(crate::plugins::DAYBREAK_KEY.into(), json!(requested));
            let db = daybreak_state(&agent);
            assert_eq!(daybreak_status(Some(db)), "Daybreak unavailable");
            assert!(!db.eligible());
            assert!(!db.enabled());
            assert_eq!(db.can_toggle(), requested);
        }
    }

    #[test]
    fn daybreak_colors_use_palette_blue_vs_red_and_warning_across_all_themes() {
        for kind in crate::theme::ThemeKind::ALL {
            let p = crate::theme::Palette::for_theme(kind);
            let on = DaybreakState { requested: true, blocked: None, pending: false, error: None };
            let off = DaybreakState { requested: false, blocked: None, pending: false, error: None };
            let pending = DaybreakState { requested: true, blocked: None, pending: true, error: None };
            let err = DaybreakState { requested: false, blocked: None, pending: false, error: Some("unconfirmed") };

            let c_on = daybreak_colors(&p, on);
            let c_off = daybreak_colors(&p, off);
            let c_pending = daybreak_colors(&p, pending);
            let c_err = daybreak_colors(&p, err);

            assert_eq!(c_on.dot, Tone::Info.fill(&p), "{kind:?} ON dot must use Info blue");
            assert_eq!(c_on.text, Tone::Info.color(&p), "{kind:?} ON text must use Info blue");
            assert_eq!(c_off.dot, Tone::Danger.fill(&p), "{kind:?} OFF dot must use Danger red");
            assert_eq!(c_off.text, Tone::Danger.color(&p), "{kind:?} OFF text must use Danger red");
            assert_ne!(c_on.dot, c_off.dot, "{kind:?} ON and OFF indicators must differ");
            assert_eq!(c_pending.dot, Tone::Warning.fill(&p), "{kind:?} pending dot must use Warning");
            assert_eq!(c_err.dot, Tone::Warning.fill(&p), "{kind:?} error dot must use Warning");
        }
    }
}
