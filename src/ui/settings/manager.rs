use super::{
    FieldStyle, PluginsView, SettingsAction, SettingsLevel, card, group_heading, ping_row, row_rule, setting_row,
    text_field, toggle_switch,
};
use crate::config::AppConfig;
use crate::icons::Icon;
use crate::theme::{Palette, ui_row};
use crate::ui::plugin_settings;
use egui::Ui;

pub(super) fn show(ui: &mut Ui, config: &mut AppConfig, p: &Palette, plugins: PluginsView<'_>, action: &mut SettingsAction) {
    let keys = crate::ui::manager_dictation::shortcut_label();
    group_heading(ui, p, Icon::Route, "Manager", "The assistant that knows your workspaces and directs agents for you.");
    plugin_settings::show_manager_install(ui, p, plugins, action);
    card(ui, p, |ui| {
        ping_row(ui, "settings.manager_name", |ui| {
            let title = "Manager name";
            setting_row(ui, p, title, "Leave blank to use Manager.", |ui| {
                let name = &mut config.manager_name;
                let width = ui_row(176.0).min(ui.available_width());
                let field = text_field(ui, p, "settings_manager_name", name, "Manager", width, FieldStyle::default());
                field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, ui.is_enabled(), title));
                if field.changed() {
                    action.config_changed = true;
                    action.manager_name_changed = true;
                }
            });
        });
        row_rule(ui, p);
        let title = "Instant commands";
        let detail = format!("{keys} carries out interface commands like “turn on Vibe Mode, but not fullscreen” right away. Everything else goes to the Manager.");
        setting_row(ui, p, title, &detail, |ui| {
            action.config_changed |= toggle_switch(ui, p, &mut config.instant_manager_commands, title);
        });
        if config.settings_level < SettingsLevel::Expert {
            return;
        }
        row_rule(ui, p);
        let title = "Log Manager requests";
        let detail = "Keeps what you ask the Manager and how long each step took in a private file on this computer. “hexu-ui --manager-log” lists slow and failed requests.";
        setting_row(ui, p, title, detail, |ui| {
            action.config_changed |= toggle_switch(ui, p, &mut config.log_manager_requests, title);
        });
    });
}
