use super::Pill;
use crate::display::{model_name, provider_name};
use crate::icons::Icon;
use crate::protocol::{AgentProfile, ProviderSnapshotEntry, thinking_label};
use crate::state::AppState;
use crate::theme::Palette;
use crate::ui::widgets::{MenuRow, menu_filter, menu_message, menu_row, menu_row_height, menu_separator};
use egui::Ui;

impl AgentProfile {
    pub(crate) fn summary(&self, providers: &[ProviderSnapshotEntry]) -> String {
        let mut parts = vec![provider_name(providers, &self.provider)];
        if let Some(id) = self.model.as_deref().filter(|s| !s.is_empty()) {
            parts.push(model_name(providers, &self.provider, id).into_owned());
        }
        if let Some(id) = &self.mode_id {
            let mode = providers
                .iter()
                .find(|e| e.provider == self.provider)
                .and_then(|e| e.modes.as_ref()?.iter().find(|m| m.id == *id));
            parts.push(mode.map_or(id, |m| &m.label).clone());
        }
        if let Some(id) = &self.thinking_option_id {
            let options = providers
                .iter()
                .find(|e| e.provider == self.provider)
                .and_then(|e| e.models.as_ref()?.iter().find(|m| Some(&m.id) == self.model.as_ref()))
                .and_then(|m| m.thinking_options.as_deref())
                .unwrap_or_default();
            let option = options.iter().find(|option| option.id == *id);
            parts.push(option.map_or_else(|| thinking_label(id), |option| option.label.clone()));
        }
        parts.join(" · ")
    }

    pub(crate) fn tint(&self, p: &Palette) -> egui::Color32 {
        self.color.as_deref().and_then(|name| p.profile_color(name)).unwrap_or(p.foreground_muted)
    }

    pub(crate) fn icon(&self) -> Icon {
        Self::icon_named(self.icon.as_deref().unwrap_or_default())
    }

    /// The drawing for an icon of Paseo, some of which share one here.
    pub(crate) fn icon_named(id: &str) -> Icon {
        match id {
            "code" | "terminal" => Icon::SquareTerminal,
            "bug" => Icon::Bug,
            "flask" | "testTube" => Icon::Activity,
            "rocket" => Icon::Zap,
            "package" | "boxes" => Icon::Blocks,
            "layers" => Icon::Rows2,
            "compass" => Icon::Route,
            "wrench" | "hammer" => Icon::Wrench,
            "search" | "microscope" => Icon::Search,
            "eye" => Icon::Eye,
            "palette" => Icon::Palette,
            "feather" | "pencil" => Icon::Pencil,
            "fileText" => Icon::FileText,
            "book" => Icon::BookOpen,
            "server" => Icon::Server,
            "database" => Icon::Database,
            "cpu" => Icon::Cpu,
            "cloud" => Icon::Cloud,
            "globe" => Icon::Globe,
            "gitBranch" => Icon::GitBranch,
            "brain" => Icon::Brain,
            "sparkles" => Icon::Sparkles,
            "shield" => Icon::ShieldCheck,
            _ => Icon::Bot,
        }
    }
}

pub(in crate::ui) enum Pick {
    Profile(String),
    Clear,
    Manage,
}

pub(in crate::ui) fn draft_pill(state: &AppState, p: &Palette) -> Option<Pill<'static>> {
    let selected = state.new_workspace.profile.as_ref();
    if selected.is_none() && (!state.supports_profiles() || state.daemon_config.is_none()) {
        return None;
    }
    let name = selected.map_or("Profile", |profile| profile.name.as_str());
    Some(Pill {
        icon: Icon::Bot,
        brand: None,
        text: name.to_owned().into(),
        tooltip: selected.map_or_else(
            || "Choose an agent profile".into(),
            |s| format!("Launch profile: {}", s.name),
        ),
        tint: selected.map(|_| p.accent_text()),
        gauge: None,
    })
}

pub(in crate::ui) fn profile_menu(ui: &mut Ui, state: &AppState, p: &Palette, live: Option<&str>) -> Option<Pick> {
    let mut picked = None;
    let selected = state.new_workspace.profile.as_ref().filter(|_| live.is_none());
    if selected.is_some() {
        let row = MenuRow {
            icon: Some(Icon::Undo2),
            label: "Clear profile",
            ..Default::default()
        };
        if menu_row(ui, p, row).clicked() {
            picked = Some(Pick::Clear);
        }
        menu_separator(ui, p);
    }
    let filter = state
        .daemon_config
        .as_ref()
        .is_some_and(|c| c.agent_profiles.len() > 7)
        .then(|| menu_filter(ui, p, "Filter profiles"));
    let profiles: Vec<_> = state
        .available_profiles()
        .filter(|(_, provider)| {
            live.is_none_or(|current| current == provider.provider || state.supports_provider_switching())
        })
        .filter(|(profile, _)| filter.as_ref().is_none_or(|query| query.matches(&profile.name)))
        .collect();
    if profiles.is_empty() {
        let is_new = state.daemon_config.as_ref().is_none_or(|c| c.agent_profiles.is_empty());
        menu_message(ui, p, if is_new { "No profiles yet" } else { "No matching profiles for available providers" });
    } else {
        if filter.is_some_and(|query| query.entered)
            && let Some((profile, _)) = profiles.first()
        {
            picked = Some(Pick::Profile(profile.id.clone()));
            ui.close();
        }
        let height = (ui.ctx().viewport_rect().height() - 160.0).clamp(menu_row_height(), 280.0);
        egui::ScrollArea::vertical()
            .id_salt("profiles")
            .max_height(height)
            .show_rows(ui, menu_row_height(), profiles.len(), |ui, visible| {
                for (profile, _) in &profiles[visible] {
                    let row = MenuRow {
                        icon: Some(profile.icon()),
                        icon_tint: Some(profile.tint(p)),
                        label: &profile.name,
                        detail: &profile.summary(&state.providers),
                        selected: selected.is_some_and(|s| s.id == profile.id),
                        ..Default::default()
                    };
                    if menu_row(ui, p, row).clicked() {
                        picked = Some(Pick::Profile(profile.id.clone()));
                    }
                }
            });
    }
    menu_separator(ui, p);
    let manage = MenuRow {
        icon: Some(Icon::Settings),
        label: "Manage agent profiles",
        ..Default::default()
    };
    if menu_row(ui, p, manage).clicked() {
        picked = Some(Pick::Manage);
    }
    picked
}

pub(in crate::ui) fn manage(state: &mut AppState) {
    crate::ui::settings::open_section_for_target("settings.agent_profiles", &mut state.config.settings_level);
    state.open_view(crate::state::ActiveView::Settings);
}
