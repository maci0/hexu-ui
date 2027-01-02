use crate::config::ContentWidthPreset;
use crate::state::AppState;
use crate::theme::Palette;
use crate::ui::{frame_stats, overview};
use crate::win2k;
use egui::{Color32, CornerRadius, Pos2, Rect, Stroke, Ui, Vec2};

pub fn panel_fill(p: &Palette) -> Color32 {
    if p.macos9 || p.nextstep {
        p.surface_sidebar
    } else if p.win2k {
        win2k::FACE
    } else if p.winxp {
        crate::winxp::FACE
    } else if p.glass.is_some() {
        Color32::TRANSPARENT
    } else {
        p.surface0
    }
}

pub fn toolbar_row(ui: &mut Ui) -> Rect {
    let height = DISC.max(crate::theme::ui_row(crate::ui::widgets::CONTROL_HEIGHT));
    ui.allocate_exact_size(Vec2::new(ui.available_width(), height), egui::Sense::hover()).0
}

pub fn settings_toolbar(ui: &mut Ui, bar: Rect, controls_start: f32) -> Ui {
    let left = bar.left() + DISC + 2.0;
    let settings = bar.with_min_x(left).with_max_x((controls_start - 14.0).max(left));
    let mut toolbar = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(settings)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    toolbar.spacing_mut().item_spacing.x = 2.0;
    toolbar
}

/// Send-disc diameter and minimum toolbar height.
pub const DISC: f32 = 28.0;
/// Side margin between the composer and its panel.
pub const SIDE_MARGIN: f32 = 16.0;

/// Space on each side of the conversation and of the message box. The classic Windows themes keep
/// the text off their wide scroll bar.
fn column_margin() -> f32 {
    if win2k::scroll_bar_room() > 0.0 { win2k::SCROLL_BAR + 8.0 } else { SIDE_MARGIN }
}

/// Narrow views, such as split panes and phones, give up their margins before the text.
const LEAST: f32 = 560.0;

/// How wide a conversation and its message box are in a view `avail_w` wide.
pub fn column_width(preset: ContentWidthPreset, avail_w: f32) -> f32 {
    // A narrow pane gives up its margins too, down to 8 points.
    let most = (avail_w - 2.0 * column_margin()).max((avail_w - 16.0).clamp(40.0, 200.0));
    (avail_w * preset.share()).max(LEAST).min(most).floor()
}

/// Where a conversation and its message box start in a view `avail_w` wide, and how wide they are.
/// They are in the middle, or next to the overview card if it would cover them there. The card
/// covers them only where it leaves too little room for text.
pub fn conversation_column(preset: ContentWidthPreset, avail_w: f32, overview: bool) -> (f32, f32) {
    let width = column_width(preset, avail_w);
    let left = ((avail_w - width) * 0.5).floor();
    let room = avail_w - overview::space();
    let beside = width.min(room - crate::ui::turn_rail::MARGIN).floor();
    if !overview || left + width <= room || beside < LEAST {
        return (left, width);
    }
    ((room - beside).floor(), beside)
}

/// Where the message box goes in the panel: in line with the conversation, and as wide.
pub fn composer_column(ui: &Ui, state: &AppState) -> Rect {
    let avail_w = ui.available_width();
    let overview = !state.is_split() && overview::is_shown(state, avail_w);
    let (side_pad, width) = conversation_column(state.config.content_width, avail_w, overview);
    let origin = ui.cursor().min;
    Rect::from_min_size(
        Pos2::new(origin.x + side_pad, origin.y + 4.0),
        Vec2::new(width, f32::INFINITY),
    )
}

/// The corner radius of the message box.
pub(super) const fn box_radius(p: &Palette) -> u8 {
    if p.macos9 { crate::macos9::RADIUS } else { 18 }
}

/// The rounded frame around the message and its toolbar, in a ring that lights up with the focus.
pub fn composer_frame(p: &Palette, focused: bool, pad_v: i8) -> egui::Frame {
    if p.win2k || p.nextstep {
        // The text has a well of its own, see [`composer_text_well`].
        return egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 6));
    }
    let border = if let Some(g) = p.glass {
        if focused {
            p.border_focus
        } else if g.kind == crate::theme::GlassKind::LiquidGlass {
            p.border_accent
        } else {
            g.rim_top.gamma_multiply(0.45)
        }
    } else if focused {
        p.border_focus
    } else {
        p.border_accent
    };
    let ring = if focused {
        p.accent_bright.gamma_multiply(if p.glass.is_some() {
            0.28
        } else if p.dark {
            0.20
        } else {
            0.16
        })
    } else {
        p.foreground.gamma_multiply(0.035)
    };
    let fill = if p.glass.is_some() {
        Color32::from_rgba_unmultiplied(p.surface1.r(), p.surface1.g(), p.surface1.b(), 224)
    } else {
        p.surface1
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(box_radius(p)))
        .shadow(p.shadow(egui::Shadow {
            offset: [0, 0],
            blur: if focused { 6 } else { 0 },
            spread: 4,
            color: ring,
        }))
        .inner_margin(egui::Margin {
            left: 8,
            right: 8,
            top: pad_v,
            bottom: 8,
        })
}

/// Lays the text of the message box out. The Windows 2000 and NeXTSTEP themes put it in a white field
/// above the buttons.
pub fn composer_text_well<R>(ui: &mut Ui, p: &Palette, content: impl FnOnce(&mut Ui) -> R) -> R {
    if !p.win2k && !p.nextstep {
        return content(ui);
    }
    let frame = egui::Frame::new()
        .fill(win2k::WINDOW)
        .stroke(Stroke::new(1.0, p.border))
        .inner_margin(egui::Margin { left: 5, right: 3, top: 5, bottom: 3 });
    frame.show(ui, content).inner
}

pub(in crate::ui) fn in_composer_column(
    ui: &mut Ui,
    state: &mut AppState,
    content: impl FnOnce(&mut Ui, &mut AppState),
) {
    let column = composer_column(ui, state);
    let layout = egui::Layout::top_down(egui::Align::Min);
    ui.scope_builder(egui::UiBuilder::new().max_rect(column).layout(layout), |ui| {
        ui.set_width(column.width());
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        content(ui, state);
    });
    space_below_composer(ui, state);
}

/// Space under the message box, more of it when the frame time counter sits there.
pub fn space_below_composer(ui: &mut Ui, state: &AppState) {
    ui.add_space(match frame_stats::strip(state) {
        0.0 if state.palette.win2k || state.palette.nextstep => 2.0,
        0.0 => SIDE_MARGIN,
        strip => strip,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conversation_takes_its_share_of_the_view() {
        let widths = |avail_w| ContentWidthPreset::ALL.map(|preset| column_width(preset, avail_w));
        assert_eq!(widths(2000.0), [900.0, 1200.0, 1600.0, 1968.0]);
        assert_eq!(widths(1000.0), [560.0, 600.0, 800.0, 968.0]);
        assert_eq!(widths(400.0), [368.0; 4]);
        // The start of the text stays in view in a pane of any width.
        for avail_w in [60.0, 120.0, 175.0, 215.0, 240.0] {
            for preset in ContentWidthPreset::ALL {
                let (left, width) = conversation_column(preset, avail_w, false);
                assert!(left >= 8.0 && left + width <= avail_w - 8.0, "{avail_w}: {left}, {width}");
            }
        }
    }

    #[test]
    fn a_conversation_makes_room_for_the_overview_card() {
        let columns = |avail_w| ContentWidthPreset::ALL.map(|preset| conversation_column(preset, avail_w, true));
        let rail = crate::ui::turn_rail::MARGIN;
        for avail_w in [900.0, 1152.0, 1632.0, 2400.0] {
            for (left, width) in columns(avail_w) {
                assert!(left + width <= avail_w - overview::space(), "{avail_w}: {left}, {width}");
                assert!(left >= rail && width >= LEAST, "{avail_w}: {left}, {width}");
            }
        }
        assert_eq!(columns(2400.0)[1], (480.0, 1440.0), "the middle is free");
        assert_eq!(columns(1152.0)[1], (165.0, 691.0));
        assert_eq!(columns(1152.0)[3], (rail, 816.0));
        for preset in ContentWidthPreset::ALL {
            let alone = conversation_column(preset, 1152.0, false);
            assert_eq!(alone.1, column_width(preset, 1152.0));
            // The card covers a conversation that has no width to give.
            assert_eq!(conversation_column(preset, 800.0, true), conversation_column(preset, 800.0, false));
        }
    }
}
