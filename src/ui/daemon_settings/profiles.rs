use super::*;
use crate::display::{capitalize, model_name, plural, provider_name, single_line_summary};
use crate::icons::BrandIcon;
use crate::protocol::{AgentProfile, ProviderControlsKey};
use crate::state::CachedProviderControls;
use crate::theme::{PROFILE_COLORS, ui_font, ui_row};
use crate::ui::widgets::{
    CONTROL_HEIGHT, FxHasher, IconButton, busy_button, cached_no_wrap_galley, confirm_dialog,
    fold_row, menu_separator, model_menu, model_menu_width, paint_hairline, paint_icon,
    paint_truncated_text, pointer_in, search_field, tooltip,
};
use egui::{Align, Color32, Layout, Pos2, Rect, RichText, ScrollArea, Vec2};
use fastframe_fonts::Weight;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// How many profiles the page lists before the rest has to be asked for.
const LISTED: usize = 8;

#[derive(Clone, Debug)]
struct ProfileFilterCache {
    key: u64,
    query: String,
    profile_count: usize,
    indices: Arc<[usize]>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Profiles {
    query: String,
    /// Whether the list goes past [`LISTED`].
    all: bool,
    editor: Option<Editor>,
    removing: Option<AgentProfile>,
    error: Option<String>,
    filter_cache: Option<ProfileFilterCache>,
    #[cfg(test)]
    cache_hits: usize,
    pub(crate) saving: bool,
}

#[derive(Clone, Debug)]
struct Editor {
    original: Option<AgentProfile>,
    draft: AgentProfile,
    options: String,
    /// Whether the icon, the color and the provider options show.
    more: bool,
}

impl Editor {
    fn new(mut draft: AgentProfile, copy: bool) -> Self {
        let original = (!draft.id.is_empty()).then(|| draft.clone());
        if copy {
            draft.name.push_str(" copy");
        }
        if copy || original.is_none() {
            draft.id = crate::browser::new_uuid_v4();
        }
        draft.options = Some(draft.options.take().or(draft.feature_values.take()).unwrap_or_default());
        let options = draft
            .options()
            .filter(|map| !map.is_empty())
            .map(|map| serde_json::to_string_pretty(map).unwrap())
            .unwrap_or_default();
        Self {
            original,
            draft,
            options,
            more: false,
        }
    }

    fn title(&self) -> String {
        match &self.original {
            None => "New profile".into(),
            Some(original) if original.id == self.draft.id => {
                format!("Edit “{}”", single_line_summary(&original.name, 80))
            }
            Some(original) => format!("Copy of “{}”", single_line_summary(&original.name, 80)),
        }
    }

    fn value(&self) -> Result<AgentProfile, String> {
        let mut profile = self.draft.clone();
        profile.name = profile.name.trim().to_owned();
        if profile.name.is_empty() || profile.provider.is_empty() {
            return Err("Enter a name and choose a provider.".into());
        }
        profile.notes = profile.notes.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        // The daemon preserves an omitted prompt or option map on edits.
        profile.system_prompt = Some(profile.system_prompt.unwrap_or_default().trim().to_owned());
        profile.options = Some(if self.options.trim().is_empty() {
            Default::default()
        } else {
            serde_json::from_str(&self.options).map_err(|e| format!("Enter provider options as a JSON object. {e}"))?
        });
        profile.feature_values = None;
        Ok(profile)
    }

    fn controls_key(&self) -> ProviderControlsKey {
        ProviderControlsKey {
            provider: self.draft.provider.clone(),
            cwd: String::new(),
            model: self.draft.model.clone(),
            mode_id: self.draft.mode_id.clone(),
            thinking_option_id: self.draft.thinking_option_id.clone(),
        }
    }

    fn controls(&mut self, ui: &mut Ui, p: &Palette, controls: &CachedProviderControls) {
        let mut options = controls.default_options.clone();
        if let Some(overrides) = self.draft.options() {
            options.extend(overrides.clone());
        }
        ui.horizontal_wrapped(|ui| {
            let provider = &self.draft.provider;
            let model = self.draft.model.as_deref().unwrap_or_default();
            for control in &controls.controls {
                let Some(pill) = crate::ui::composer::option_control_pill(p, provider, model, control, &options) else {
                    continue;
                };
                let picked = crate::ui::composer::show_option_control(
                    ui,
                    p,
                    "profile_option",
                    provider,
                    model,
                    control,
                    &options,
                    &pill,
                    ui_row(180.0),
                    true,
                );
                if let Some((key, _, value)) = picked {
                    let overrides = self.draft.options.get_or_insert_default();
                    if value.is_null() {
                        overrides.remove(&key);
                    } else {
                        overrides.insert(key, value);
                    }
                    if overrides.is_empty() {
                        self.options.clear();
                    } else {
                        self.options = serde_json::to_string_pretty(overrides).unwrap();
                    }
                }
            }
        });
    }

    fn fields(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        providers: &[ProviderSnapshotEntry],
        controls: Option<&CachedProviderControls>,
    ) {
        let title = RichText::new(self.title()).font(crate::theme::ui_font(Weight::SemiBold, 14.0));
        ui.add(egui::Label::new(title.color(p.foreground)).truncate());
        ui.add_space(14.0);
        let key = self.controls_key();
        let draft = &mut self.draft;
        let width = ui.available_width();
        field_label(ui, p, "Name");
        text_field(
            ui,
            p,
            "name",
            &mut draft.name,
            "Profile name",
            width,
            FieldStyle::default(),
        );
        ui.add_space(14.0);
        field_label(ui, p, "Description");
        growing_field(
            ui,
            p,
            "notes",
            draft.notes.get_or_insert_default(),
            "When to use this profile. Shared with agents.",
            width,
        );
        ui.add_space(14.0);
        let style = |menu_width| SelectStyle {
            width: Some(width.min(ui_row(240.0))),
            menu_width,
            ..Default::default()
        };
        setting_row(ui, p, "Provider", "", |ui| {
            let label = if draft.provider.is_empty() {
                "Choose provider".into()
            } else {
                provider_name(providers, &draft.provider)
            };
            let style = SelectStyle { brand: BrandIcon::for_provider(&draft.provider), ..style(ui_row(260.0)) };
            select(ui, p, "provider", &label, style, |ui| {
                if let Some(provider) = crate::ui::new_workspace::provider_menu(ui, p, providers, &draft.provider) {
                    draft.provider = provider;
                    draft.model = None;
                    draft.thinking_option_id = None;
                    draft.mode_id = None;
                    self.options.clear();
                    draft.options = Some(Default::default());
                }
            });
        });
        ui.add_space(10.0);
        let entry = providers.iter().find(|entry| entry.provider == draft.provider);
        let models = entry.and_then(|e| e.models.as_deref()).unwrap_or_default();
        setting_row(ui, p, "Model", "", |ui| {
            let name = draft
                .model
                .as_deref()
                .map(|id| model_name(providers, &draft.provider, id).into_owned());
            let style = style(model_menu_width(ui, &draft.provider, models, true));
            select(
                ui,
                p,
                "model",
                name.as_deref().unwrap_or("Provider default"),
                style,
                |ui| {
                    if let Some(model) = model_menu(ui, p, &draft.provider, models, draft.model.as_deref(), true, 0.0)
                        && model != draft.model
                    {
                        draft.model = model;
                        draft.thinking_option_id = None;
                    }
                },
            );
        });
        let modes = entry.and_then(|e| e.modes.as_deref()).unwrap_or_default();
        if !modes.is_empty() || draft.mode_id.is_some() {
            ui.add_space(10.0);
            choice(
                ui,
                p,
                "Mode",
                &mut draft.mode_id,
                Look::Text,
                modes.iter().map(|m| (m.id.as_str(), m.label.as_str(), Look::Text)),
            );
        }
        let model = match &draft.model {
            Some(id) => models.iter().find(|m| m.id == *id),
            None => models
                .iter()
                .find(|m| m.is_default == Some(true))
                .or_else(|| models.first()),
        };
        let levels = model.and_then(|m| m.thinking_options.as_deref()).unwrap_or_default();
        if !levels.is_empty() || draft.thinking_option_id.is_some() {
            ui.add_space(10.0);
            choice(
                ui,
                p,
                "Thinking",
                &mut draft.thinking_option_id,
                Look::Text,
                levels.iter().map(|m| (m.id.as_str(), m.label.as_str(), Look::Text)),
            );
        }
        ui.add_space(14.0);
        let mut cua_enabled = draft.cua_enabled();
        setting_row(ui, p, "Computer Use", "Allow the configured target for new sessions from this profile.", |ui| {
            if crate::ui::widgets::toggle_switch(ui, p, &mut cua_enabled, "Computer Use") {
                draft.extra.insert(crate::protocol::CUA_PROFILE_KEY.into(), json!(cua_enabled));
            }
        });
        ui.add_space(14.0);
        field_label(ui, p, "System prompt");
        growing_field(
            ui,
            p,
            "system",
            draft.system_prompt.get_or_insert_default(),
            "Instructions for new agents only",
            width,
        );
        ui.add_space(10.0);
        fold_row(ui, p, "Appearance and provider options", &mut self.more, |_| {});
        if self.more {
            ui.add_space(8.0);
            // Additional icon IDs from older configs map onto one of these icons.
            let icons = [
                "terminal", "bug", "wrench", "search", "eye", "palette", "pencil", "fileText", "book", "server",
                "database", "cpu", "cloud", "globe", "gitBranch", "brain", "sparkles", "shield",
            ];
            let names = icons.map(icon_name);
            let choices = icons.iter().zip(&names).map(|(id, name)| (*id, name.as_str(), Look::Icon(AgentProfile::icon_named(id))));
            choice(ui, p, "Icon", &mut draft.icon, Look::Icon(Icon::Bot), choices);
            ui.add_space(10.0);
            let colors = PROFILE_COLORS.map(|(id, ..)| (id, capitalize(id), p.profile_color(id).unwrap_or_default()));
            let choices = colors.iter().map(|(id, name, color)| (*id, name.as_str(), Look::Dot(*color)));
            choice(ui, p, "Color", &mut draft.color, Look::Dot(p.foreground_muted), choices);
            ui.add_space(12.0);
            field_label(ui, p, "Provider options (JSON)");
            if growing_field(ui, p, "options", &mut self.options, "{}", ui.available_width()).changed() {
                draft.options = if self.options.trim().is_empty() {
                    Some(Default::default())
                } else {
                    serde_json::from_str(&self.options).ok()
                };
            }
            if !self.options.trim().is_empty() && draft.options.is_none() {
                ui.add_space(6.0);
                let danger = p.status_text(Tone::Danger.color(p), p.surface1);
                ui.add(
                    egui::Label::new(
                        muted(p, "Enter provider options as a valid JSON object.")
                            .color(danger),
                    )
                    .wrap(),
                );
            }
        }
        if let Some(controls) = controls.filter(|c| c.error.is_none() && !c.controls.is_empty())
            && self.draft.options.is_some()
            && self.controls_key() == key
        {
            ui.add_space(8.0);
            self.controls(ui, p, controls);
        }
    }
}

/// What a choice shows before its name.
#[derive(Clone, Copy)]
enum Look {
    Text,
    Icon(Icon),
    Dot(Color32),
}

impl Look {
    fn icon(self) -> Option<Icon> {
        if let Self::Icon(icon) = self { Some(icon) } else { None }
    }

    fn dot(self) -> Option<Color32> {
        if let Self::Dot(color) = self { Some(color) } else { None }
    }
}

/// "fileText" as "File text".
fn icon_name(id: &str) -> String {
    let mut name = String::new();
    for c in id.chars() {
        if c.is_uppercase() {
            name.push(' ');
        }
        name.extend(c.to_lowercase());
    }
    capitalize(&name)
}

fn choice<'a>(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    value: &mut Option<String>,
    default: Look,
    choices: impl Iterator<Item = (&'a str, &'a str, Look)> + Clone,
) {
    if choices.clone().next().is_none() && value.is_none() {
        return;
    }
    let current = value.as_deref().and_then(|v| choices.clone().find(|(id, ..)| *id == v));
    let label = match (&current, value.as_deref()) {
        (Some((_, name, _)), _) => (*name).to_owned(),
        // One that is only offered elsewhere.
        (None, Some(id)) => icon_name(id),
        (None, None) => "Default".to_owned(),
    };
    let look = match current {
        Some((.., look)) => look,
        None if value.is_none() => default,
        None => Look::Text,
    };
    setting_row(ui, p, title, "", |ui| {
        let style = SelectStyle {
            width: Some(ui.available_width().min(ui_row(240.0))),
            menu_width: ui_row(260.0),
            icon: look.icon(),
            dot: look.dot(),
            ..Default::default()
        };
        select(ui, p, title, &label, style, |ui| {
            let default = (None, "Default", default);
            for (id, name, look) in std::iter::once(default).chain(choices.map(|(id, name, look)| (Some(id), name, look))) {
                let row = MenuRow {
                    label: name,
                    icon: look.icon(),
                    dot: look.dot(),
                    selected: value.as_deref() == id,
                    ..Default::default()
                };
                if menu_row(ui, p, row).clicked() {
                    *value = id.map(str::to_owned);
                }
            }
        });
    });
}

impl Profiles {
    pub(crate) fn controls_key(&self) -> Option<ProviderControlsKey> {
        self.editor.as_ref().map(Editor::controls_key)
    }

    pub(crate) fn finish(&mut self, error: Option<String>) {
        self.saving = false;
        if error.is_none() {
            self.editor = None;
        }
        self.error = error;
    }

    fn patch(
        &mut self,
        profiles: &[AgentProfile],
        original: Option<&AgentProfile>,
        value: Option<AgentProfile>,
    ) -> Option<Value> {
        let mut next = profiles.to_vec();
        if let Some(original) = original {
            let Some(i) = next.iter().position(|p| p == original) else {
                self.error = Some("This profile changed on the daemon. Reopen it before saving.".into());
                return None;
            };
            if let Some(value) = value {
                if original.id == value.id {
                    next[i] = value;
                } else {
                    next.insert(i + 1, value);
                }
            } else {
                next.remove(i);
            }
        } else if let Some(value) = value {
            next.push(value);
        }
        self.error = None;
        Some(json!({ "agentProfiles": next }))
    }

    fn row_detail(profile: &AgentProfile, providers: &[ProviderSnapshotEntry], multiline: bool) -> String {
        let mut detail = profile.summary(providers);
        if profile.system_prompt.as_deref().is_some_and(|text| !text.trim().is_empty()) {
            detail.push_str(" · Own instructions");
        }
        if let Some(notes) = profile.notes.as_deref().map(str::trim).filter(|text| !text.is_empty()) {
            detail.push_str(if multiline { "\n" } else { " · " });
            detail.push_str(&single_line_summary(notes, 160));
        }
        detail
    }

    fn row(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        profile: &AgentProfile,
        providers: &[ProviderSnapshotEntry],
        order: Option<(usize, &[AgentProfile])>,
        patch: &mut Option<Value>,
    ) {
        row_rule(ui, p);
        let detail = Self::row_detail(profile, providers, true);
        let area = ui.available_rect_before_wrap();
        let min_x = (area.left() + 28.0).min(area.right());
        let area = area.with_min_x(min_x);
        let row = ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
            setting_row_with(ui, p, (&profile.name, &detail, p.foreground_muted), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                self.more_menu(ui, p, profile, order, patch);
                if TextButton::new(ButtonKind::Secondary, "Edit").show(ui, p).clicked() {
                    self.edit(profile, false);
                }
            })
        });
        let at = Pos2::new(area.left() - 19.0, row.inner.center().y);
        paint_icon(ui, profile.icon(), at, 18.0, profile.tint(p));
    }

    #[allow(clippy::too_many_arguments)]
    fn virtual_row(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        profile: &AgentProfile,
        providers: &[ProviderSnapshotEntry],
        order: Option<(usize, &[AgentProfile])>,
        patch: &mut Option<Value>,
        row_height: f32,
        top_rule: bool,
    ) {
        let display_name = single_line_summary(&profile.name, 120);
        let detail = Self::row_detail(profile, providers, false);
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, row_height), egui::Sense::hover());
        if top_rule {
            paint_hairline(ui, p, Rect::from_min_size(rect.min, Vec2::new(width, 1.0)));
        }
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::right_to_left(Align::Center)),
        );
        child.spacing_mut().item_spacing.x = 4.0;
        self.more_menu(&mut child, p, profile, order, patch);
        if TextButton::new(ButtonKind::Secondary, "Edit").show(&mut child, p).clicked() {
            self.edit(profile, false);
        }
        let text_right = child.min_rect().left() - 12.0;
        let cy = rect.center().y;
        paint_icon(ui, profile.icon(), Pos2::new(rect.left() + 9.0, cy), 18.0, profile.tint(p));
        let text_left = rect.left() + 28.0;
        let text_w = (text_right - text_left).max(0.0);
        let name_font = ui_font(Weight::Medium, 13.0);
        let detail_font = ui_font(Weight::Regular, 12.0);
        paint_truncated_text(
            ui.painter(),
            text_left,
            cy - ui_row(9.0),
            text_w,
            &display_name,
            name_font.clone(),
            p.foreground,
        );
        paint_truncated_text(
            ui.painter(),
            text_left,
            cy + ui_row(9.0),
            text_w,
            &detail,
            detail_font.clone(),
            p.foreground_muted,
        );
        let text_rect = Rect::from_min_max(Pos2::new(text_left, rect.top()), Pos2::new(text_right.max(text_left), rect.bottom()));
        if text_w > 0.0 && pointer_in(ui, text_rect) {
            let name_cut = cached_no_wrap_galley(ui.painter(), &display_name, name_font, p.foreground).size().x > text_w + 1.0;
            let detail_cut = !detail.is_empty()
                && cached_no_wrap_galley(ui.painter(), &detail, detail_font, p.foreground_muted).size().x > text_w + 1.0;
            if name_cut || detail_cut {
                let tip = if detail.is_empty() {
                    display_name
                } else {
                    format!("{display_name}\n{detail}")
                };
                let resp = ui.interact(text_rect, ui.make_persistent_id(("profile_tip", &profile.id)), egui::Sense::hover());
                tooltip(resp, p, &tip, None);
            }
        }
    }

    fn filtered_indices(
        &mut self,
        query: &str,
        profiles: &[AgentProfile],
        providers: &[ProviderSnapshotEntry],
    ) -> Arc<[usize]> {
        let mut hasher = FxHasher::default();
        query.hash(&mut hasher);
        profiles.len().hash(&mut hasher);
        for profile in profiles {
            profile.id.hash(&mut hasher);
            profile.name.hash(&mut hasher);
            profile.provider.hash(&mut hasher);
        }
        providers.len().hash(&mut hasher);
        for provider in providers {
            provider.provider.hash(&mut hasher);
            provider.label.hash(&mut hasher);
        }
        let key = hasher.finish();
        if let Some(cache) = &self.filter_cache
            && cache.key == key
            && cache.profile_count == profiles.len()
            && cache.query == query
        {
            #[cfg(test)]
            {
                self.cache_hits += 1;
            }
            return Arc::clone(&cache.indices);
        }
        let indices: Arc<[usize]> = profiles
            .iter()
            .enumerate()
            .filter_map(|(idx, profile)| {
                let matches = profile.name.to_lowercase().contains(query)
                    || provider_name(providers, &profile.provider)
                        .to_lowercase()
                        .contains(query);
                matches.then_some(idx)
            })
            .collect();
        self.filter_cache = Some(ProfileFilterCache {
            key,
            query: query.to_owned(),
            profile_count: profiles.len(),
            indices: Arc::clone(&indices),
        });
        indices
    }

    fn edit(&mut self, profile: &AgentProfile, copy: bool) {
        self.editor = Some(Editor::new(profile.clone(), copy));
        self.error = None;
    }

    fn more_menu(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        profile: &AgentProfile,
        order: Option<(usize, &[AgentProfile])>,
        patch: &mut Option<Value>,
    ) {
        let tip = format!("More actions for {}", profile.name);
        let button = IconButton::new(Icon::Ellipsis, &tip).show(ui, p);
        egui::Popup::menu(&button).gap(4.0).align(egui::RectAlign::BOTTOM_END).show(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let row = |label, icon| MenuRow { label, icon: Some(icon), ..Default::default() };
            if menu_row(ui, p, row("Duplicate", Icon::Copy)).clicked() {
                self.edit(profile, true);
            }
            if let Some((i, profiles)) = order.filter(|(_, entries)| entries.len() > 1) {
                menu_separator(ui, p);
                for (label, icon, target) in [
                    ("Move to top", Icon::CircleArrowUp, 0),
                    ("Move up", Icon::ChevronUp, i.saturating_sub(1)),
                    ("Move down", Icon::ChevronDown, i + 1),
                ] {
                    // The second profile gets to the top by moving up.
                    if target == i || target >= profiles.len() || label == "Move to top" && i == 1 {
                        continue;
                    }
                    if menu_row(ui, p, row(label, icon)).clicked() {
                        let mut next = profiles.to_vec();
                        let moved = next.remove(i);
                        next.insert(target, moved);
                        *patch = Some(json!({ "agentProfiles": next }));
                    }
                }
            }
            menu_separator(ui, p);
            if menu_row(ui, p, MenuRow { danger: true, ..row("Delete", Icon::Trash) }).clicked() {
                self.removing = Some(profile.clone());
            }
        });
    }

    fn list(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        profiles: &[AgentProfile],
        providers: &[ProviderSnapshotEntry],
        patch: &mut Option<Value>,
    ) {
        let (title, detail) = if profiles.is_empty() {
            ("No profiles yet".to_owned(), "A profile keeps a provider, a model, a mode and instructions under one name.")
        } else {
            (plural(profiles.len(), "profile"), "Pick one in a new conversation or from the command palette.")
        };
        setting_row(ui, p, &title, detail, |ui| {
            let button = busy_button(TextButton::new(ButtonKind::Secondary, "New profile").icon(Icon::Plus), self.saving);
            if button.show(ui, p).clicked() {
                let provider = providers.iter().find(|e| e.enabled != Some(false) && e.error.is_none());
                let provider = provider.map(|e| e.provider.clone()).unwrap_or_default();
                self.edit(&AgentProfile { provider, ..Default::default() }, false);
            }
        });
        if profiles.len() > LISTED {
            ui.add_space(12.0);
            search_field(ui, p, "find_profiles", &mut self.query, "Filter profiles", ui.available_width());
        } else {
            self.query.clear();
        }
        let query = self.query.trim().to_lowercase();
        let filtered = if query.is_empty() {
            self.filter_cache = None;
            None
        } else {
            Some(self.filtered_indices(&query, profiles, providers))
        };
        let total = filtered.as_deref().map_or(profiles.len(), <[usize]>::len);
        if total == 0 && !profiles.is_empty() {
            ui.add_space(12.0);
            ui.add(egui::Label::new(muted(p, "No matching profiles.")).wrap());
        }
        let shown = if self.all { total } else { total.min(LISTED) };
        if self.all && total > LISTED {
            row_rule(ui, p);
            let row_height = ui_row(CONTROL_HEIGHT.max(36.0)) + 16.0;
            ScrollArea::vertical()
                .id_salt("agent_profiles_list")
                .max_height(ui_row(420.0))
                .show_rows(ui, row_height, total, |ui, rows| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let first = rows.start;
                    for (offset, pos) in rows.enumerate() {
                        let index = filtered.as_ref().map_or(pos, |indices| indices[pos]);
                        let profile = &profiles[index];
                        let order = query.is_empty().then_some((index, profiles));
                        ui.push_id(&profile.id, |ui| {
                            self.virtual_row(
                                ui,
                                p,
                                profile,
                                providers,
                                order,
                                patch,
                                row_height,
                                first + offset > 0,
                            );
                        });
                    }
                });
        } else {
            for pos in 0..shown {
                let index = filtered.as_ref().map_or(pos, |indices| indices[pos]);
                let profile = &profiles[index];
                // A place in the whole list says nothing about what is next to it in a filtered one.
                let order = query.is_empty().then_some((index, profiles));
                ui.push_id(&profile.id, |ui| self.row(ui, p, profile, providers, order, patch));
            }
        }
        if total > LISTED {
            row_rule(ui, p);
            let label = if self.all {
                "Show fewer".to_owned()
            } else {
                format!("Show all {} profiles", total)
            };
            self.all ^= TextButton::new(ButtonKind::Secondary, &label).show(ui, p).clicked();
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        profiles: &[AgentProfile],
        providers: &[ProviderSnapshotEntry],
        controls: Option<&CachedProviderControls>,
    ) -> Option<Value> {
        crate::ui::settings::group_heading(
            ui,
            p,
            Icon::SlidersHorizontal,
            "Agent profiles",
            "Save launch settings and instructions for everyone on this daemon.",
        );
        let error = |ui: &mut Ui, error: &Option<String>| {
            if let Some(error) = error {
                notice(ui, p, Icon::CircleAlert, Tone::Danger, error);
                ui.add_space(12.0);
            }
        };
        let mut patch = None;
        ui.add_enabled_ui(!self.saving, |ui| {
            if self.editor.is_none() {
                error(ui, &self.error);
            }
            card(ui, p, |ui| {
                let Some(editor) = &mut self.editor else {
                    self.list(ui, p, profiles, providers, &mut patch);
                    return;
                };
                ui.push_id(editor.draft.id.clone(), |ui| editor.fields(ui, p, providers, controls));
                ui.add_space(16.0);
                error(ui, &self.error);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let save = busy_button(TextButton::new(ButtonKind::Primary, "Save profile"), self.saving);
                    if save.show(ui, p).clicked() {
                        let editor = self.editor.as_ref().unwrap();
                        match editor.value() {
                            Ok(value) => patch = self.patch(profiles, editor.original.clone().as_ref(), Some(value)),
                            Err(error) => self.error = Some(error),
                        }
                    }
                    if TextButton::new(ButtonKind::Secondary, "Cancel").show(ui, p).clicked() {
                        self.finish(None);
                    }
                });
            });
        });
        if let Some(profile) = &self.removing {
            let name = single_line_summary(&profile.name, 80);
            let content = |ui: &mut Ui| {
                ui.add(
                    egui::Label::new(muted(
                        p,
                        format!(
                            "Remove “{name}” from this daemon? Existing agents keep their settings."
                        ),
                    ))
                    .wrap(),
                );
            };
            let confirm = TextButton::new(ButtonKind::Danger, "Delete profile");
            if let Some(accepted) = confirm_dialog(
                ui.ctx(),
                p,
                "remove_profile",
                ui_row(420.0),
                "Delete agent profile?",
                content,
                confirm,
            ) {
                let original = self.removing.take();
                if accepted {
                    patch = self.patch(profiles, original.as_ref(), None);
                }
            }
        }
        patch
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_creation_edits_and_conflicts_keep_typed_fields() {
        let mut editor = Editor::new(
            AgentProfile {
                provider: "local".into(),
                ..Default::default()
            },
            false,
        );
        assert!(editor.value().is_err());
        editor.draft.name = " Review ".into();
        editor.draft.system_prompt = Some("  ".into());
        editor.options = "[".into();
        assert!(editor.value().is_err());
        editor.options = "{}".into();
        let value = editor.value().unwrap();
        let mut profiles = Profiles::default();
        let patch = profiles.patch(&[], None, Some(value.clone())).unwrap();
        let row = &patch["agentProfiles"][0];
        assert_eq!(row["name"], "Review");
        assert_eq!(row["systemPrompt"], "");
        assert_eq!(row["options"], json!({}));
        assert!(!value.id.is_empty());
        assert!(profiles.patch(&[], Some(&value), Some(value.clone())).is_none());
        assert!(profiles.error.is_some());
        assert_eq!(editor.draft.name, " Review ");
    }

    #[test]
    fn profile_filter_cache_hits_on_repeat_and_invalidates_on_change() {
        let mut profiles = Profiles::default();
        let list: Vec<AgentProfile> = (0..20)
            .map(|i| AgentProfile {
                id: format!("id-{i}"),
                name: format!("Profile {i}"),
                provider: if i % 2 == 0 { "codex".into() } else { "claude".into() },
                ..Default::default()
            })
            .collect();
        let providers = vec![
            ProviderSnapshotEntry {
                provider: "codex".into(),
                label: Some("Codex".into()),
                ..Default::default()
            },
            ProviderSnapshotEntry {
                provider: "claude".into(),
                label: Some("Claude".into()),
                ..Default::default()
            },
        ];

        let first = profiles.filtered_indices("codex", &list, &providers);
        assert_eq!(first.len(), 10);
        assert_eq!(profiles.cache_hits, 0);

        let second = profiles.filtered_indices("codex", &list, &providers);
        assert_eq!(second, first);
        assert_eq!(profiles.cache_hits, 1);

        let third = profiles.filtered_indices("profile 1", &list, &providers);
        assert!(third.contains(&1) && third.contains(&10));
        assert_eq!(profiles.cache_hits, 1);

        let mut updated = list.clone();
        updated[1].name = "Renamed".into();
        let fourth = profiles.filtered_indices("profile 1", &updated, &providers);
        assert!(!fourth.contains(&1));
        assert_eq!(profiles.cache_hits, 1);
    }

    #[test]
    fn expanded_large_profile_list_virtualizes_visible_rows() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut profiles = Profiles { all: true, ..Default::default() };
        let list: Vec<AgentProfile> = (0..50)
            .map(|i| AgentProfile {
                id: format!("id-{i}"),
                name: format!("Profile {i}"),
                provider: "codex".into(),
                ..Default::default()
            })
            .collect();
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(680.0, 600.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            ui.set_width(640.0);
            profiles.show(ui, &p, &list, &[], None);
        });
        let update = output.platform_output.accesskit_update.take().unwrap();
        let edit_buttons = update
            .nodes
            .iter()
            .filter_map(|(_, node)| node.label().or_else(|| node.value()))
            .filter(|label| *label == "Edit")
            .count();
        assert!(
            edit_buttons > 0 && edit_buttons < 20,
            "expected virtualized profile rows, got {edit_buttons}"
        );
        output.drop_without_applying_deltas();
    }
}
