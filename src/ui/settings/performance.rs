use super::{card, group_heading, notice, ping_row, row_rule, section_gap, section_heading, setting_row, toggle_switch};
use crate::config::AppConfig;
use crate::icons::Icon;
use crate::theme::Palette;
use crate::ui::widgets::Tone;
use egui::Ui;

/// How often the window is drawn, and the display that measures it. Returns whether a setting changed.
pub(super) fn show(ui: &mut Ui, config: &mut AppConfig, p: &Palette) -> bool {
    let mut changed = false;
    group_heading(ui, p, Icon::Monitor, "Frame rate", "How often the window is drawn while something moves.");
    card(ui, p, |ui| {
        let title = "VSync";
        let detail = "Match the refresh rate of the display. Off draws as many frames as possible, which uses more power and may tear.";
        ping_row(ui, "settings.vsync", |ui| {
            setting_row(ui, p, title, detail, |ui| changed |= toggle_switch(ui, p, &mut config.vsync, title));
        });
        row_rule(ui, p);
        let title = "Adaptive Sync";
        let detail = "Request variable refresh rate (VRR) on supported Windows DirectX 12 surfaces. Enable VRR in your display and system settings. Tearing may occur when VRR is inactive.";
        ping_row(ui, "settings.adaptive_sync", |ui| {
            setting_row(ui, p, title, detail, |ui| changed |= toggle_switch(ui, p, &mut config.adaptive_sync, title));
        });
        row_rule(ui, p);
        changed |= ping_row(ui, "settings.max_fps", |ui| super::show_max_fps_rows(ui, p, config));
        let refresh_hz = ui
            .input(|i| i.viewport().monitor_refresh_rate)
            .filter(|rate| rate.is_finite() && *rate > 0.0)
            .map(|rate| rate.round() as u32);
        let fixed_sync = config.vsync && !(cfg!(windows) && config.adaptive_sync);
        if let Some(hint) = super::vsync_cap_hint(fixed_sync, config.effective_max_fps(), refresh_hz) {
            ui.add_space(10.0);
            notice(ui, p, Icon::Info, Tone::Neutral, &hint);
        }
    });
    section_gap(ui);
    section_heading(ui, p, "Diagnostics", "Monitor rendering performance.");
    card(ui, p, |ui| {
        let title = "Frame timing";
        let detail = "CPU time per frame, in the bottom right corner. Hover it for graphs.";
        ping_row(ui, "settings.fps_hud", |ui| {
            setting_row(ui, p, title, detail, |ui| changed |= toggle_switch(ui, p, &mut config.show_fps_hud, title));
        });
    });
    changed
}
