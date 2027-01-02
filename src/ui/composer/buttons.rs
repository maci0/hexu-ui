use super::DISC;
use crate::high_contrast;
use crate::icons::Icon;
use crate::keybindings::ShortcutAction;
use crate::state::AppState;
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::widgets::{
    IconButton, Tone, cached_no_wrap_galley, hover_fill, neutral_fill, paint_focus_ring,
    paint_icon, paint_spinner, paint_truncated_text, paint_win2k_icon, tooltip,
};
use crate::nextstep;
use crate::win2k::{self, Edge, Win2kIcon};
use crate::{flow, motion};
use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use fastframe_fonts::Weight;
use std::borrow::Cow;

/// Voice dictation toggle button beside the send disc.
pub fn dictation_disc(
    ui: &Ui,
    state: &AppState,
    p: &Palette,
    center: Pos2,
    id: egui::Id,
) -> bool {
    let recording = state.dictation.is_recording();
    let transcribing = state.dictation.is_transcribing();
    if (p.win2k || p.nextstep) && !transcribing {
        let label = if recording { "Finish dictation" } else { "Dictate" };
        let keys = state.config.keybindings.display_for(ShortcutAction::ToggleDictation);
        let button = IconButton::new(Icon::MicVocal, label).shortcut(&keys).active(recording);
        return button.show_at(ui, p, center, id.with("dictate")).clicked();
    }
    let rect = Rect::from_center_size(center, Vec2::splat(DISC));
    let mut resp = ui.interact(
        rect,
        id.with("dictate"),
        if transcribing { Sense::hover() } else { Sense::click() },
    );
    if !transcribing {
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }

    if recording {
        let (pulse, energy) = if motion::is_calm() {
            (0.5, 0.0)
        } else {
            crate::ui::widgets::keep_animated();
            (0.5 + 0.5 * (ui.input(|i| i.time) * 5.0).sin() as f32, state.dictation.energy)
        };
        let halo_r = DISC * 0.5 + 3.0 + energy * 4.5 + pulse * 1.5;
        ui.painter().circle_filled(
            center,
            halo_r,
            p.destructive.gamma_multiply(0.18 + energy * 0.22),
        );
        let on_destructive = p.on_accent(p.destructive);
        let fill = if resp.hovered() || resp.has_focus() {
            p.destructive.lerp_to_gamma(on_destructive, 0.12)
        } else {
            p.destructive
        };
        ui.painter().circle(center, DISC * 0.5, fill, high_contrast::disc_edge(p));
        paint_icon(ui, Icon::MicVocal, center, 15.0, p.on_accent(fill));
    } else if transcribing {
        ui.painter().circle(center, DISC * 0.5, neutral_fill(p), high_contrast::disc_edge(p));
        paint_spinner(
            ui.painter(),
            center,
            7.0,
            p.accent_bright,
            ui.input(|i| i.time),
        );
    } else {
        let glow = motion::hover(resp.id, resp.hovered() || resp.has_focus());
        ui.painter().circle_filled(center, DISC * 0.5, hover_fill(p).gamma_multiply(glow));
        let tint = p.foreground_muted.lerp_to_gamma(p.foreground, glow);
        paint_icon(ui, Icon::MicVocal, center, 15.0, tint);
    }
    if resp.has_focus() {
        ui.painter().circle_stroke(center, DISC * 0.5 + 1.5, Stroke::new(1.5, p.border_focus));
    }

    let label = if recording {
        "Finish dictation"
    } else if transcribing {
        "Transcribing speech"
    } else {
        "Dictate"
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, !transcribing, label));
    let keys = state.config.keybindings.display_for(ShortcutAction::ToggleDictation);
    tooltip(resp, p, label, (!transcribing).then_some(&keys)).clicked() && !transcribing
}

/// What [`show_dictation_strip`] says before the first word where Enter ends the recording.
fn listening_text(state: &AppState) -> String {
    match state.config.keybindings.display_for(ShortcutAction::ToggleDictation).as_str() {
        "" => "Listening. Press Enter to insert the text.".to_owned(),
        keys => format!("Listening. Press Enter or {keys} to insert the text."),
    }
}

/// The end of `text` that fits `width`, so that the words just said are in view.
fn live_tail<'a>(ui: &Ui, text: &'a str, width: f32) -> &'a str {
    let full = cached_no_wrap_galley(ui.painter(), text, ui_font(Weight::Regular, 12.5), Color32::PLACEHOLDER).size().x;
    if full <= width {
        return text;
    }
    // Letters differ in width, so some room is left.
    let keep = (text.len() as f32 * width / full * 0.92) as usize;
    let from = text.ceil_char_boundary(text.len().saturating_sub(keep));
    text[from..].split_once(' ').map_or(&text[from..], |(_, tail)| tail)
}

/// Live audio-reactive dictation status and partial transcript strip above a message field.
/// `listening` stands in it until the first word instead of [`listening_text`], and `escape` says
/// whether Escape cancels it.
pub fn show_dictation_strip(ui: &mut Ui, state: &mut AppState, p: &Palette, listening: Option<&str>, escape: bool) {
    let recording = state.dictation.is_recording();
    let transcribing = state.dictation.is_transcribing();
    if !recording && !transcribing {
        return;
    }

    let mut finish = false;
    let mut cancel = false;
    let border = if recording && !p.win2k && !p.nextstep {
        p.destructive.gamma_multiply(0.45)
    } else {
        p.border_accent
    };
    let hold_hint = state.space_dictation_hint();
    let partial = state.dictation.partial_text.trim().to_owned();
    let bands = state.dictation.bands;
    let now = ui.input(|i| i.time);

    let strip_radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(12)
    };
    let bar_radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(2)
    };
    egui::Frame::new()
        .fill(p.surface1)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(strip_radius)
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let row_h = ui_row(24.0);
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::empty());
            let cy = rect.center().y;

            // Left: 10 live audio-reactive mini bars (or spinner while transcribing).
            let bars_left = rect.left() + 2.0;
            let bars_w = 42.0;
            if recording {
                if !motion::is_calm() {
                    crate::ui::widgets::keep_animated();
                }
                for i in 0..10usize {
                    let level = bands[(i * 2).min(bands.len() - 1)];
                    let sway = if motion::is_calm() { 0.0 } else { (now * 5.5 + i as f64 * 0.7).sin() as f32 };
                    let wave = 0.2 + 0.15 * sway.abs();
                    let h = (3.0 + (level * 15.0).max(wave * 4.0)).min(row_h - 4.0);
                    let x = bars_left + i as f32 * 4.0;
                    let bar_rect =
                        Rect::from_center_size(Pos2::new(x + 1.0, cy), Vec2::new(2.2, h));
                    let color = p.destructive.lerp_to_gamma(p.accent_bright, i as f32 / 9.0);
                    ui.painter().rect_filled(bar_rect, bar_radius, color);
                }
            } else {
                paint_spinner(
                    ui.painter(),
                    Pos2::new(bars_left + 12.0, cy),
                    6.5,
                    p.accent_bright,
                    now,
                );
            }

            // Right: confirm (Enter) and cancel (Esc) controls.
            let mut right_x = rect.right() - 12.0;
            let id = egui::Id::unique("paseo_dictation_strip").with(ui.layer_id());
            let mut stop = IconButton::new(Icon::X, "Cancel dictation").small();
            if escape {
                stop = stop.shortcut("Esc");
            }
            cancel |= stop.show_at(ui, p, Pos2::new(right_x, cy), id.with("cancel")).clicked();
            right_x -= 26.0;
            if recording {
                if IconButton::new(Icon::Check, "Insert dictation")
                    .small()
                    .accent(!p.win2k)
                    .shortcut("Enter")
                    .show_at(ui, p, Pos2::new(right_x, cy), id.with("finish"))
                    .clicked()
                {
                    finish = true;
                }
                right_x -= 26.0;
            }

            // Middle: live partial transcription or calm status text.
            let text_left = bars_left + bars_w + 6.0;
            let text_w = (right_x + 8.0 - text_left).max(0.0);
            let status = match listening.or(hold_hint) {
                _ if !recording => Cow::Borrowed("Transcribing"),
                Some(text) => Cow::Borrowed(text),
                None => Cow::Owned(listening_text(state)),
            };
            let (display, color) = if partial.is_empty() {
                (&*status, p.foreground_muted)
            } else {
                (live_tail(ui, &partial, text_w), p.foreground)
            };
            if text_w > 0.0 {
                paint_truncated_text(
                    ui.painter(),
                    text_left,
                    cy,
                    text_w,
                    display,
                    ui_font(Weight::Regular, 12.5),
                    color,
                );
            }
            if !partial.is_empty() && let Some(hint) = hold_hint {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(hint)
                            .font(ui_font(Weight::Regular, 12.5))
                            .color(p.foreground_muted),
                    )
                    .wrap(),
                );
            }
            let limit_status = if state.dictation.reached_recording_limit() {
                Some(Cow::Borrowed("Recording limit reached. Finishing transcript."))
            } else {
                state.dictation.recording_limit_warning().map(|seconds| {
                    Cow::Owned(format!("{seconds}s left before the 30-minute recording limit"))
                })
            };
            if let Some(status) = limit_status {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(status)
                            .font(ui_font(Weight::Medium, 12.5))
                            .color(Tone::Warning.color(p)),
                    )
                    .wrap(),
                );
            }
        });
    ui.add_space(6.0);

    let ctx = ui.ctx().clone();
    if cancel {
        state.cancel_dictation(&ctx);
    } else if finish {
        state.finish_dictation(&ctx);
    }
}

/// The round button that sends the message. `label` says what it does.
pub fn send_disc(
    ui: &Ui,
    p: &Palette,
    center: Pos2,
    id: egui::Id,
    label: &str,
    keys: &str,
    enabled: bool,
) -> bool {
    send_action_disc(ui, p, center, id, (Icon::ArrowUp, label), keys, enabled)
}

pub(super) fn send_action_disc(
    ui: &Ui,
    p: &Palette,
    center: Pos2,
    id: egui::Id,
    (icon, label): (Icon, &str),
    keys: &str,
    enabled: bool,
) -> bool {
    let rect = Rect::from_center_size(center, Vec2::splat(DISC));
    let mut resp = ui.interact(
        rect,
        id.with("send"),
        if enabled { Sense::click() } else { Sense::hover() },
    );
    if enabled {
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    if p.win2k {
        paint_push_button(ui, p, rect, &resp, enabled, Win2kIcon::Send);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
        return tooltip(resp, p, label, Some(keys)).clicked() && enabled;
    }
    if p.nextstep {
        nextstep::button(ui.painter(), rect, &resp, false, false);
        paint_icon(ui, icon, center, 16.0, if enabled { p.foreground } else { nextstep::DARK });
        paint_focus_ring(ui, p, rect, &resp);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
        return tooltip(resp, p, label, Some(keys)).clicked() && enabled;
    }
    let glow = motion::hover(resp.id, enabled && (resp.hovered() || resp.has_focus()));
    let ready = flow::presence(resp.id.with("ready"), enabled);
    let accent = p.accent.lerp_to_gamma(p.accent_hover, glow);
    let fill = neutral_fill(p).lerp_to_gamma(accent, ready);
    let tint = p.foreground_extra_muted.lerp_to_gamma(p.on_accent(accent), ready);
    let paint = || {
        if let Some(g) = p.glass {
            crate::ui::glass::paint_glass_orb(ui.painter(), center, DISC * 0.5, fill, g, glow.max(ready * 0.4));
        } else {
            ui.painter().circle(center, DISC * 0.5, fill, high_contrast::disc_edge(p));
        }
        paint_icon(ui, icon, center, 16.0, tint);
        if resp.has_focus() {
            ui.painter().circle_stroke(center, DISC * 0.5 + 1.5, Stroke::new(1.5, p.border_focus));
        }
    };
    if enabled {
        motion::pressable(ui, &resp, paint);
    } else {
        paint();
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    tooltip(resp, p, label, Some(keys)).clicked() && enabled
}

/// Paints a raised button with an icon, which is faint while the button does nothing.
fn paint_push_button(ui: &Ui, p: &Palette, rect: Rect, resp: &egui::Response, enabled: bool, icon: Win2kIcon) {
    let held = enabled && resp.is_pointer_button_down_on() && resp.hovered();
    let edge = if held { Edge::Pressed } else { Edge::Raised };
    win2k::paint_bevel(ui.painter(), rect, win2k::FACE, edge);
    let shift = if held { win2k::line(ui.pixels_per_point()) } else { 0.0 };
    let alpha = if enabled { 255 } else { 90 };
    paint_win2k_icon(ui.painter(), icon, rect.center() + Vec2::splat(shift), 16.0, alpha);
    if resp.has_focus() {
        win2k::paint_focus(ui.painter(), rect.shrink(4.0), p.on_own_surface().foreground);
    }
}

pub(super) fn stop_disc(ui: &Ui, p: &Palette, center: Pos2, id: egui::Id) -> bool {
    let rect = Rect::from_center_size(center, Vec2::splat(DISC));
    let resp = ui
        .interact(rect, id.with("stop"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if p.win2k {
        paint_push_button(ui, p, rect, &resp, true, Win2kIcon::Stop);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Stop"));
        return tooltip(resp, p, "Stop", Some("Esc")).clicked();
    }
    if p.nextstep {
        nextstep::button(ui.painter(), rect, &resp, false, false);
        ui.painter().rect_filled(Rect::from_center_size(center, Vec2::splat(10.0)), 0, p.foreground);
        paint_focus_ring(ui, p, rect, &resp);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Stop"));
        return tooltip(resp, p, "Stop", Some("Esc")).clicked();
    }
    let glow = motion::hover(resp.id, resp.hovered() || resp.has_focus());
    let fill = p.surface3.lerp_to_gamma(p.destructive, glow);
    let tint = p.foreground.lerp_to_gamma(p.on_accent(p.destructive), glow);
    motion::pressable(ui, &resp, || {
        if let Some(g) = p.glass {
            crate::ui::glass::paint_glass_orb(ui.painter(), center, DISC * 0.5, fill, g, glow);
        } else {
            ui.painter().circle(center, DISC * 0.5, fill, high_contrast::disc_edge(p));
        }
        let square = Rect::from_center_size(center, Vec2::splat(10.0));
        ui.painter().rect_filled(square, CornerRadius::same(2), tint);
        if resp.has_focus() {
            ui.painter().circle_stroke(center, DISC * 0.5 + 1.5, Stroke::new(1.5, p.border_focus));
        }
    });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Stop"));
    tooltip(resp, p, "Stop", Some("Esc")).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybindings::KeyChord;

    #[test]
    fn the_dictation_strip_names_the_keys_of_the_user() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let keys = |state: &mut AppState, chord: &str| {
            let chord = KeyChord::parse(chord).unwrap();
            state.config.keybindings.set_binding(ShortcutAction::ToggleDictation, chord);
            listening_text(state)
        };
        assert_eq!(keys(&mut state, "Alt+M"), "Listening. Press Enter or Alt+M to insert the text.");
        assert_eq!(keys(&mut state, ""), "Listening. Press Enter to insert the text.");
    }
}
