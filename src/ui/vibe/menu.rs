use super::*;
use crate::ui::widgets::{
    model_menu, model_menu_width, permission_mode_icon, submenu_row, thinking_menu, thinking_menu_width,
};

pub(super) fn hud_open(ctx: &egui::Context) -> bool {
    egui::Popup::is_id_open(ctx, Id::unique("vibe_hud").with("minimize").with("popup"))
}

pub(in crate::ui) fn show(resp: &egui::Response, state: &mut AppState) {
    let ctx = &resp.ctx;
    let id = egui::Popup::default_response_id(resp);
    let keyboard = resp.has_focus() && ctx.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::F10));
    if keyboard {
        egui::Popup::open_id(ctx, id);
    } else if !resp.secondary_clicked() && !egui::Popup::is_id_open(ctx, id) {
        return;
    }
    if keyboard || resp.secondary_clicked() {
        // Keep targets in place while agents update under the pointer.
        let targets = recent_targets(state);
        ctx.data_mut(|d| d.insert_temp(id, targets));
    }
    egui::Popup::context_menu(resp).anchor(resp.rect).show(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.set_width(260.0);
        let p = &state.palette;
        let (icon, label) = if state.vibe.active {
            (Icon::Minimize2, "Minimize to orb")
        } else if state.vibe.minimized {
            (Icon::Maximize2, "Restore Vibe Mode (Fullscreen)")
        } else {
            (Icon::Disc3, "Start Vibe Mode (Fullscreen)")
        };
        let first = menu_row(ui, p, MenuRow { icon: Some(icon), label, ..Default::default() });
        if keyboard {
            first.request_focus();
        }
        if first.clicked() {
            if state.vibe.active {
                state.minimize_vibe_mode(ctx);
            } else {
                state.show_vibe_mode(ctx, VibeView::Fullscreen);
            }
            return;
        }
        if !state.vibe.active {
            let label = if state.vibe.minimized {
                "Restore Vibe Mode (Windowed)"
            } else {
                "Start Vibe Mode (Windowed)"
            };
            if choice(ui, p, Icon::Disc3, label, false) {
                state.show_vibe_mode(ctx, VibeView::Windowed);
                return;
            }
            if !state.vibe.minimized && choice(ui, p, Icon::Minimize2, "Start Vibe Mode (Background)", false) {
                state.dock_vibe_mode(ctx);
                return;
            }
        }
        options(ui, state, id);
    });
}

fn choice(ui: &mut Ui, p: &Palette, icon: Icon, label: &str, selected: bool) -> bool {
    menu_row(ui, p, MenuRow { icon: Some(icon), label, selected, ..Default::default() }).clicked()
}

fn options(ui: &mut Ui, state: &mut AppState, id: Id) {
    let ctx = &ui.ctx().clone();
    let palette = state.palette;
    let p = &palette;
    let running = state.vibe.is_running();
    let mut taste = preferences(state);
    let before = taste;
    if !state.dictation.is_transcribing() && !state.manager.dictation.open {
        let label = if state.dictation.is_active() { "Stop listening" } else { "Start listening" };
        if choice(ui, p, Icon::MicVocal, label, false) {
            state.vibe.held = None;
            state.vibe.ends = None;
            state.toggle_dictation(ctx);
            return;
        }
    }
    let (icon, label) = if taste.muted { (Icon::Volume2, "Unmute music") } else { (Icon::VolumeX, "Mute music") };
    if choice(ui, p, icon, label, false) {
        taste.muted = !taste.muted;
    }
    menu_separator(ui, p);
    submenu_row(ui, p, Icon::MicVocal, "Voice", |ui| {
        ui.set_width(280.0);
        crate::ui::widgets::menu_caption(ui, p, "Vibe Mode dictation");
        for (hands_free, label) in [(false, "Tap to talk"), (true, "Hands-free (send on pause)")] {
            if choice(ui, p, Icon::MicVocal, label, hands_free == taste.hands_free) {
                taste.hands_free = hands_free;
            }
        }
        menu_separator(ui, p);
        let mute = &mut state.config.mute_output_while_dictating;
        if choice(ui, p, Icon::VolumeX, "Mute output while dictating", *mute) {
            *mute = !*mute;
            state.dictation.set_mute_output_while_dictating(*mute);
            state.config.save();
        }
    });
    let targets = ui.data(|d| d.get_temp::<Arc<[String]>>(id)).unwrap_or_default();
    if state.manager_row_visible() || !targets.is_empty() {
        submenu_row(ui, p, Icon::Bot, "Agent", |ui| agents(ui, state, &targets));
    }
    submenu_row(ui, p, Icon::Palette, "Appearance", |ui| {
        for (layout, icon, label) in
            [(VibeLayout::Record, Icon::Disc3, "Record"), (VibeLayout::Stream, Icon::MessageSquare, "Conversation")]
        {
            if choice(ui, p, icon, label, taste.layout == layout) {
                taste.layout = layout;
            }
        }
        if !motion::is_calm() && choice(ui, p, Icon::Disc3, "Potato mode", taste.potato) {
            taste.potato = !taste.potato;
        }
        menu_separator(ui, p);
        for mood in [Mood::Aurora, Mood::Ember, Mood::Mono] {
            if choice(ui, p, Icon::Palette, mood.label(), taste.mood == mood) {
                taste.mood = mood;
            }
        }
    });
    submenu_row(ui, p, Icon::Disc3, "Sound style", |ui| {
        style_choices(ui, p, &mut taste);
    });
    if before != taste {
        apply_taste(ctx, state, before, taste);
    }
    menu_separator(ui, p);
    if choice(ui, p, Icon::Settings, "Open Voice & Vibe settings", false) {
        state.minimize_vibe_mode(ctx);
        crate::ui::settings::open_section_for_target("settings.voice", &mut state.config.settings_level);
        state.open_view(ActiveView::Settings);
    }
    if running
        && menu_row(ui, p, MenuRow { label: "Exit Vibe Mode", icon: Some(Icon::X), danger: true, ..Default::default() })
            .clicked()
    {
        state.exit_vibe_mode(ctx);
    }
}

fn apply_taste(ctx: &egui::Context, state: &mut AppState, before: Taste, taste: Taste) {
    if !state.vibe.is_running() {
        remember(TASTE, taste);
        return;
    }
    if before.random_style != taste.random_style || before.style != taste.style {
        if taste.random_style {
            choose_random_style(state, ctx.input(|i| i.time));
        } else {
            choose_style(state, taste.style, ctx.input(|i| i.time));
        }
    }
    if before.hands_free != taste.hands_free {
        if state.vibe.active {
            toggle_hands_free(ctx, state);
        } else {
            // Minimized dictation belongs to the composer. Arm the mic only on restore.
            state.dictation.listen_mode = state.dictation.listen_mode.toggle();
            keep_taste(state);
        }
    }
    if before.potato != taste.potato {
        toggle_potato(state);
    }
    if before.muted != taste.muted {
        set_sound(state, !taste.muted);
    }
    if before.layout != taste.layout {
        set_layout(state, taste.layout);
    }
    if before.mood != taste.mood {
        state.vibe.band.set_mood(taste.mood);
        keep_taste(state);
    }
    state.changes.pane(Pane::Sidebar);
    state.changes.pane(Pane::Tabs);
}

fn recent_targets(state: &AppState) -> Arc<[String]> {
    let pinned = state.manager_row_visible();
    let mut recent = Vec::with_capacity(7);
    for (id, agent) in &state.agents {
        if agent.snapshot.archived_at.is_some() || (pinned && state.manager.agent_id.as_ref() == Some(id)) {
            continue;
        }
        let key = (state.selected_agent_id.as_ref() != Some(id), std::cmp::Reverse(agent.updated_secs), id);
        let index = recent.partition_point(|other| other < &key);
        if index < 6 {
            recent.insert(index, key);
            recent.truncate(6);
        }
    }
    recent.into_iter().map(|(_, _, id)| id.clone()).collect()
}

fn agents(ui: &mut Ui, state: &mut AppState, targets: &[String]) {
    ui.set_width(244.0);
    let p = &state.palette;
    let pinned = state.manager_row_visible();
    if pinned && choice(ui, p, Icon::Bot, state.manager_display_name(), state.is_manager_chat_selected()) {
        state.open_manager_chat();
        return;
    }
    for id in targets {
        let Some(agent) = state.agents.get(id) else { continue };
        if choice(ui, p, Icon::Bot, agent.snapshot.display_title(), state.selected_agent_id.as_ref() == Some(id)) {
            state.select_agent(id.clone());
            return;
        }
    }
    let Some(id) = state.selected_agent_id.clone() else { return };
    let Some(agent) = state.agents.get(&id) else { return };
    let snap = &agent.snapshot;
    let models = state
        .providers
        .iter()
        .find(|e| e.provider == snap.provider)
        .and_then(|e| e.models.as_deref())
        .unwrap_or_default();
    let modes = snap.available_modes.as_deref().unwrap_or_default();
    if models.is_empty() && modes.is_empty() {
        return;
    }
    menu_separator(ui, p);
    let mut model = None;
    let mut thinking = None;
    let mut mode = None;
    if !models.is_empty() {
        submenu_row(ui, p, Icon::Sparkles, "Model", |ui| {
            ui.set_width(model_menu_width(ui, &snap.provider, models, false));
            model = model_menu(ui, p, &snap.provider, models, snap.model.as_deref(), false, 0.0);
        });
    }
    let current = models.iter().find(|m| snap.model.as_ref().map_or(m.is_default == Some(true), |id| id == &m.id));
    if let Some(current) = current
        && let Some(options) = current.thinking_options.as_deref().filter(|o| !o.is_empty())
    {
        submenu_row(ui, p, Icon::Brain, "Thinking", |ui| {
            ui.set_width(thinking_menu_width());
            let selected = snap.effective_thinking_option_id.as_deref().or(snap.thinking_option_id.as_deref());
            thinking = thinking_menu(ui, p, options, selected, &snap.provider, &current.id);
        });
    }
    if !modes.is_empty() {
        submenu_row(ui, p, Icon::Settings, "Mode", |ui| {
            for m in modes {
                if choice(ui, p, permission_mode_icon(&m.id), &m.label, snap.current_mode_id.as_ref() == Some(&m.id)) {
                    mode = Some(m.id.clone());
                }
            }
        });
    }
    if let Some(model) = model {
        state.request_set_model(&id, model, true);
    }
    if let Some(thinking) = thinking {
        state.request_set_thinking(&id, Some(thinking), true);
    }
    if let Some(mode) = mode {
        state.request_set_mode(&id, mode, true);
    }
}


fn preferences(state: &AppState) -> Taste {
    if state.vibe.is_running() {
        current_taste(state)
    } else {
        recall::<Taste>(TASTE).unwrap_or_else(|| Taste { muted: false, hands_free: false, ..current_taste(state) })
    }
}

fn style_choices(ui: &mut Ui, p: &Palette, taste: &mut Taste) {
    let room = (ui.ctx().viewport_rect().height() - 120.0).max(96.0);
    egui::ScrollArea::vertical().max_height(room).show(ui, |ui| {
        let random_label = if taste.random_style {
            format!("Random · {}", taste.style.label())
        } else {
            "Random".to_owned()
        };
        if choice(ui, p, Icon::Disc3, &random_label, taste.random_style) {
            taste.random_style = true;
        }
        menu_separator(ui, p);
        for style in SoundStyle::ALL {
            let label = if taste.random_style && taste.style == style {
                format!("{} (playing)", style.label())
            } else {
                style.label().to_owned()
            };
            if choice(ui, p, Icon::Disc3, &label, !taste.random_style && taste.style == style) {
                taste.random_style = false;
                taste.style = style;
            }
        }
    });
}

/// The settings panel and the disc menu edit the same saved and currently playing style.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::ui) struct Playback {
    running: bool,
    taste: Taste,
}

impl Playback {
    pub(in crate::ui) fn read(state: &AppState) -> Self {
        Self { running: state.vibe.is_running(), taste: preferences(state) }
    }

    pub(in crate::ui) fn show(mut self, ui: &mut Ui, p: &Palette) -> Option<Self> {
        use crate::ui::settings::{row_rule, section_heading, setting_row};
        use crate::ui::widgets::{ButtonKind, SelectStyle, TextButton, card, select};
        let before = self;
        section_heading(ui, p, "Vibe Mode", "Play music while you work. Background playback leaves your microphone alone.");
        card(ui, p, |ui| {
            setting_row(ui, p, "Sound style", "Choose Epic for brass, chimes and drums.", |ui| {
                let label = if self.taste.random_style { "Random" } else { self.taste.style.label() };
                select(ui, p, "vibe_style", label, SelectStyle::default(), |ui| {
                    style_choices(ui, p, &mut self.taste);
                });
            });
            row_rule(ui, p);
            setting_row(ui, p, "Background playback", "Keep your current tab open.", |ui| {
                let label = if self.running { "Stop Vibe Mode" } else { "Start in background" };
                if TextButton::new(ButtonKind::Secondary, label).show(ui, p).clicked() {
                    self.running = !self.running;
                    if self.running {
                        self.taste.muted = false;
                    }
                }
            });
        });
        (self != before).then_some(self)
    }

    pub(in crate::ui) fn apply(self, ctx: &egui::Context, state: &mut AppState) {
        let before = preferences(state);
        if before != self.taste {
            apply_taste(ctx, state, before, self.taste);
        }
        if self.running != state.vibe.is_running() {
            if self.running {
                state.dock_vibe_mode(ctx);
            } else {
                state.exit_vibe_mode(ctx);
            }
        }
    }
}
