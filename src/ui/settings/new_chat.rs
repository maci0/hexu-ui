use super::{SelectStyle, card, group_heading, ping_row, row_rule, select, setting_row};
use crate::arena::ModelChoice;
use crate::display::{model_name, provider_name};
use crate::icons::{BrandIcon, Icon};
use crate::protocol::ProviderSnapshotEntry;
use crate::theme::{Palette, ui_row};
use crate::ui::new_workspace::provider_menu;
use crate::ui::widgets::{model_menu, model_menu_width};
use egui::{Role, Ui, WidgetInfo};

const WIDTH: f32 = 190.0;

/// The agent and model that new chats start with. The New workspace page changes the same choice.
pub(super) fn show(ui: &mut Ui, p: &Palette, providers: &[ProviderSnapshotEntry], choice: &mut ModelChoice) {
    group_heading(ui, p, Icon::MessageSquare, "New chats", "What a new chat starts with. Choosing something else there changes it here.");
    card(ui, p, |ui| {
        let mut picked = None;
        let name = match choice.provider.as_str() {
            "" => "Choose an agent".to_owned(),
            id => provider_name(providers, id),
        };
        ping_row(ui, "settings.default_agent", |ui| {
            setting_row(ui, p, "Default agent", "The coding agent that answers.", |ui| {
                let brand = BrandIcon::for_provider(&choice.provider);
                let icon = brand.is_none().then_some(Icon::Bot);
                let style = SelectStyle {
                    icon,
                    brand,
                    width: Some(ui_row(WIDTH).min(ui.available_width())),
                    menu_width: ui_row(260.0),
                    ..Default::default()
                };
                let button = select(ui, p, "default_agent", &name, style, |ui| {
                    picked = provider_menu(ui, p, providers, &choice.provider);
                });
                button.widget_info(|| WidgetInfo::labeled(Role::ComboBox, ui.is_enabled(), format!("Default agent: {name}")));
            });
        });
        if let Some(provider) = picked.filter(|provider| *provider != choice.provider) {
            *choice = ModelChoice { provider, ..Default::default() };
        }
        row_rule(ui, p);
        let mut picked = None;
        let entry = providers.iter().find(|entry| entry.provider == choice.provider);
        let models = entry.and_then(|entry| entry.models.as_deref()).unwrap_or_default();
        let name = match choice.model.as_deref() {
            Some(id) => model_name(providers, &choice.provider, id).into_owned(),
            None => "Provider default".to_owned(),
        };
        setting_row(ui, p, "Default model", "The agent decides unless you choose one.", |ui| {
            let menu_width = model_menu_width(ui, &choice.provider, models, true);
            let style = SelectStyle {
                width: Some(ui_row(WIDTH).min(ui.available_width())),
                menu_width,
                ..Default::default()
            };
            let button = select(ui, p, "default_model", &name, style, |ui| {
                picked = model_menu(ui, p, &choice.provider, models, choice.model.as_deref(), true, 0.0);
            });
            button.widget_info(|| WidgetInfo::labeled(Role::ComboBox, ui.is_enabled(), format!("Default model: {name}")));
        });
        if let Some(model) = picked.filter(|model| *model != choice.model) {
            choice.model = model;
            choice.thinking_option_id = None;
        }
    });
}
