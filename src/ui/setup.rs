mod daemon;
mod install;
pub(super) mod preview;
mod speech;
mod tools;

use self::preview::{Feature, Scene};
use super::settings::{row_rule, section_heading, setting_row, setting_row_with, theme_card};
use super::widgets::{
    ButtonKind, TextButton, busy_button, cached_no_wrap_galley, card, hairline, key_cap, muted, neutral_fill,
    page_column, page_shifted, paint_focus_ring, paint_icon, paint_provider, paint_radio,
    paint_truncated_text, painted_fill, radio_row, segmented_control, toggle_switch, wrapped_galley,
};
use crate::config::{AlertMode, AppConfig, DensityPreset, OnboardingPreset, SendShortcut, SettingsLevel};
use crate::flow;
use crate::icons::Icon;
use crate::motion;
use crate::state::{ActiveView, AppState, ConnectionState};
use crate::theme::{Palette, ThemeKind, ui_font, ui_row};
use egui::{CornerRadius, Key, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;

/// Optional destination a user can open right after finishing the wizard or feature tour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum QuickLaunch {
    AgentGraph,
    Spydr,
    Arena,
    Browser,
    Sortie,
    Cua,
    VibeMode,
    Resources,
    Statistics,
    Manager,
}

impl QuickLaunch {
    const fn label(self) -> &'static str {
        match self {
            Self::AgentGraph => "Agent graph",
            Self::Spydr => "Hive",
            Self::Arena => "Agent Arena",
            Self::Browser => "Browser",
            Self::Sortie => "Sortie VMs",
            Self::Cua => "Computer Use",
            Self::VibeMode => "Vibe Mode",
            Self::Resources => "Resources",
            Self::Statistics => "Statistics",
            Self::Manager => "Manager chat",
        }
    }

    const fn icon(self) -> Icon {
        match self {
            Self::AgentGraph => Icon::Waypoints,
            Self::Spydr => Icon::Hive,
            Self::Arena => Icon::Swords,
            Self::Browser => Icon::Globe,
            Self::Sortie => Icon::Server,
            Self::Cua => Icon::Monitor,
            Self::VibeMode => Icon::Disc3,
            Self::Resources => Icon::Cpu,
            Self::Statistics => Icon::ChartColumn,
            Self::Manager => Icon::Sparkles,
        }
    }

    const fn feature(self) -> Feature {
        match self {
            Self::Browser => Feature::SplitPanes,
            Self::AgentGraph | Self::Spydr | Self::Arena => Feature::Orchestration,
            Self::Sortie | Self::Cua => Feature::ComputerUse,
            Self::VibeMode => Feature::VoiceVibe,
            Self::Resources | Self::Statistics => Feature::Observability,
            Self::Manager => Feature::Manager,
        }
    }

    fn is_available(self, state: &AppState) -> bool {
        match self {
            Self::AgentGraph => state.config.builtin_plugin_uis.use_agent_graph(),
            Self::Spydr => state.config.builtin_plugin_uis.use_spydr(),
            Self::Arena => state.config.builtin_plugin_uis.use_agent_arena(),
            Self::Browser => true,
            Self::Sortie => state.sortie_available(),
            Self::Cua => state.cua_available(),
            Self::VibeMode => true,
            Self::Resources => state.config.builtin_plugin_uis.use_resources(),
            Self::Statistics => state.config.builtin_plugin_uis.use_statistics(),
            Self::Manager => state.manager_available(),
        }
    }

    fn open(self, ctx: &egui::Context, state: &mut AppState) {
        match self {
            Self::AgentGraph => state.open_view(ActiveView::AgentGraph),
            Self::Spydr => state.open_view(ActiveView::Spydr),
            Self::Arena => state.open_view(ActiveView::Arena),
            Self::Browser => {
                state.open_browser_view();
                if state.browser.handle.is_some() {
                    state.open_in_paseo_browser("https://hexu.ai/".to_owned());
                }
            }
            Self::Sortie => {
                state.open_view(ActiveView::Conversation);
                state.open_sortie_explorer();
            }
            Self::Cua => {
                state.open_view(ActiveView::Conversation);
                state.open_cua_explorer();
            }
            Self::VibeMode => {
                if !state.vibe.active {
                    state.toggle_vibe_mode(ctx);
                }
            }
            Self::Resources => state.open_view(ActiveView::Processes),
            Self::Statistics => state.open_view(ActiveView::Statistics),
            Self::Manager => state.open_manager_chat(),
        }
    }
}

/// The themes to try in the tour.
const TOUR_THEMES: [ThemeKind; 6] = [
    ThemeKind::Light,
    ThemeKind::VistaAero,
    ThemeKind::WinXp,
    ThemeKind::PaseoDark,
    ThemeKind::LiquidGlass,
    ThemeKind::Windows2000,
];

/// [`TOUR_THEMES`] with the theme `own` of the window in the place of the plain light or dark one.
fn tour_themes(own: ThemeKind) -> [ThemeKind; 6] {
    let mut themes = TOUR_THEMES;
    if !themes.contains(&own) {
        let plain = if own.is_dark() { ThemeKind::PaseoDark } else { ThemeKind::Light };
        themes = themes.map(|kind| if kind == plain { own } else { kind });
    }
    themes
}

const fn feature_launches(feature: Feature) -> &'static [QuickLaunch] {
    match feature {
        Feature::Themes => &[],
        Feature::SplitPanes => &[QuickLaunch::Browser],
        Feature::Orchestration => &[QuickLaunch::AgentGraph, QuickLaunch::Spydr, QuickLaunch::Arena],
        Feature::ComputerUse => &[QuickLaunch::Cua, QuickLaunch::Sortie],
        Feature::VoiceVibe => &[QuickLaunch::VibeMode],
        Feature::Observability => &[QuickLaunch::Resources, QuickLaunch::Statistics],
        Feature::Manager => &[QuickLaunch::Manager],
    }
}

pub(crate) struct Wizard {
    step: Step,
    draft: AppConfig,
    /// What [`AppConfig::playful_extras`] were before the answer Playful or Calm changed.
    other_extras: Option<[bool; 2]>,
    /// Whether the dictation step shows all settings.
    advanced: bool,
    import: bool,
    editing: bool,
    /// True when opened directly as the standalone feature tour.
    tour_only: bool,
    daemon: daemon::Daemon,
    tools: tools::Tools,
    /// What the preview shows of the layout: the part that the pointer was last on the options of.
    scene: Scene,
    /// Currently highlighted capability on the Explore showcase step.
    feature: Feature,
    /// Optional view queued to open after completing onboarding.
    launch_after: Option<QuickLaunch>,
    /// True once the user explicitly picks a preset card during this wizard session.
    preset_changed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Start,
    /// Starter feature preset (Focused, Standard, Everything).
    Features,
    /// Interactive showcase of hexu's standout features.
    Explore,
    Daemon,
    Tools,
    Layout,
    Messages,
    Dictation,
    Sessions,
    Review,
}

impl Step {
    const ALL: [Self; 9] = [
        Self::Start,
        Self::Features,
        Self::Daemon,
        Self::Tools,
        Self::Layout,
        Self::Messages,
        Self::Dictation,
        Self::Sessions,
        Self::Review,
    ];

    const fn id(self) -> &'static str {
        match self {
            Self::Start => "setup-start",
            Self::Features => "setup-features",
            Self::Explore => "setup-explore",
            Self::Daemon => "setup-daemon",
            Self::Tools => "setup-tools",
            Self::Layout => "setup-layout",
            Self::Messages => "setup-chat",
            Self::Dictation => "setup-voice",
            Self::Sessions => "setup-sessions",
            Self::Review => "setup-review",
        }
    }

    /// The title and what the step is about.
    fn text(self, tour_only: bool) -> (&'static str, String) {
        let (title, hint) = match self {
            Self::Start => (
                "Welcome to hexu",
                "How much would you like to see in Settings? You can change this at any time.",
            ),
            Self::Features => (
                "How do you use AI?",
                "Pick what describes you best, and we’ll match your workspace to how you work. You can turn any tool on or off anytime in Settings → Plugins.",
            ),
            Self::Explore if tour_only => (
                "Explore hexu",
                "What the app can do. Try its themes or open one of its pages.",
            ),
            Self::Explore => (
                "Explore hexu",
                "What the app can do. Try its themes, or continue with your settings.",
            ),
            Self::Daemon => (
                "Where should your agents run?",
                "Run coding tools here or connect to a computer that already has them.",
            ),
            Self::Tools => (
                "Which accounts would you like to add?",
                "Choose a sign-in for each tool. Skipped tools stay as they are.",
            ),
            Self::Layout => (
                "Make room for your work",
                "Choose a theme and decide what stays visible beside your conversation.",
            ),
            Self::Messages => (
                "Messages and notifications",
                "Choose how to send messages and when to get desktop alerts.",
            ),
            Self::Dictation => (
                "Speak your prompts",
                "Dictation turns speech into editable text. You can keep typing and set this up later in Settings → Voice.",
            ),
            Self::Sessions => (
                "Bring in past conversations?",
                "Continue sessions you started in a terminal or another app. You decide which sessions to import from the list.",
            ),
            Self::Review => (
                "Review your workspace",
                "Finish saves your preferences. You can run setup again from Settings or Help.",
            ),
        };
        (title, hint.to_owned())
    }
}

/// The width of the column that the steps are in.
const COLUMN: f32 = 680.0;
/// The room between the column and the preview, and to the edge of the window.
const GAP: f32 = 24.0;

/// The options with the preview on their right.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Beside {
    /// The width of the options.
    column: f32,
    preview: f32,
    /// How far the options move to the left so that both are in the middle of the window.
    shift: f32,
}

/// `None` where the preview has to be above the options in a window `avail` wide.
fn beside(avail: f32) -> Option<Beside> {
    let room = (avail - 3.0 * GAP).floor();
    // Less cuts names in the preview.
    let preview = (room - COLUMN).clamp(470.0, 520.0);
    let column = (room - preview).min(COLUMN);
    (column >= 600.0).then(|| Beside { column, preview, shift: ((preview + GAP) * 0.5).round() })
}

/// Opens the wizard with the settings as they are.
pub(crate) fn open(state: &mut AppState) {
    state.setup = Some(Box::new(Wizard::new(&state.config)));
}

/// Opens the interactive feature tour directly at the Explore step.
pub(crate) fn open_tour(state: &mut AppState) {
    state.setup = Some(Box::new(Wizard::new_tour(&state.config)));
}

impl Wizard {
    pub(crate) fn new(config: &AppConfig) -> Self {
        Self {
            step: Step::Start,
            draft: config.clone(),
            other_extras: None,
            advanced: false,
            import: false,
            editing: false,
            tour_only: false,
            daemon: daemon::Daemon::default(),
            tools: tools::Tools::default(),
            scene: Scene::Conversation,
            feature: Feature::Themes,
            launch_after: None,
            preset_changed: false,
        }
    }

    pub(crate) fn new_tour(config: &AppConfig) -> Self {
        Self {
            step: Step::Explore,
            tour_only: true,
            ..Self::new(config)
        }
    }

    /// The steps that apply here, in their order.
    fn steps(&self, state: &AppState) -> Vec<Step> {
        if !self.tour_only && matches!(self.step, Step::Features | Step::Daemon)
            && matches!(self.draft.active_interface_preset(), Some(OnboardingPreset::Focused | OnboardingPreset::Standard))
        {
            let mut steps = vec![Step::Features];
            if self.step == Step::Daemon || !matches!(state.connection, ConnectionState::Connected(_)) {
                steps.push(Step::Daemon);
            }
            return steps;
        }
        Step::ALL.into_iter()
            .filter(|step| match step {
                Step::Dictation => self.step == *step || state.features().speech_settings,
                Step::Sessions => state.config.builtin_plugin_uis.enabled || state.live_cli.visible(true) || self.step == *step,
                _ => true,
            })
            .collect()
    }

    /// The colors of the theme that is chosen.
    fn palette(&self, ctx: &egui::Context, state: &AppState) -> Palette {
        let d = &self.draft;
        if d.active_plugin_theme.is_some() || d.theme == state.config.theme && state.config.active_plugin_theme.is_none() {
            return state.palette;
        }
        state.drawn_theme(d.theme, ctx.system_theme() != Some(egui::Theme::Light)).palette()
    }

    fn select_preset(&mut self, preset: OnboardingPreset) {
        if matches!(preset, OnboardingPreset::Focused | OnboardingPreset::Standard) {
            self.import = false;
            self.editing = false;
            self.launch_after = None;
            self.connectors_touched = false;
            self.open_connectors_after = false;
        }
        self.draft.apply_onboarding_preset(preset);
        self.preset_changed = true;
    }

    fn has_custom_tools(&self) -> bool {
        let mut expected = self.draft.clone();
        expected.apply_onboarding_preset(self.draft.onboarding_preset);
        expected.builtin_plugin_uis != self.draft.builtin_plugin_uis
            || expected.disabled_plugin_uis != self.draft.disabled_plugin_uis
            || expected.show_fps_hud != self.draft.show_fps_hud
            || expected.experimental_aot_plugins != self.draft.experimental_aot_plugins
            || expected.experimental_plugin_catalog != self.draft.experimental_plugin_catalog
            || expected.experimental_resource_qos != self.draft.experimental_resource_qos
            || expected.microvm.enabled != self.draft.microvm.enabled
    }

    fn handle_preset_keys(&mut self, ui: &Ui) {
        if ui.ctx().egui_wants_keyboard_input() {
            return;
        }
        let current = OnboardingPreset::ALL
            .iter()
            .position(|preset| *preset == self.draft.onboarding_preset)
            .unwrap_or(1);
        let mut chosen = None;
        ui.input(|i| {
            if i.modifiers.any() {
                return;
            }
            if i.key_pressed(Key::ArrowDown) || i.key_pressed(Key::ArrowRight) {
                let next = (current + 1) % OnboardingPreset::ALL.len();
                chosen = Some(OnboardingPreset::ALL[next]);
            } else if i.key_pressed(Key::ArrowUp) || i.key_pressed(Key::ArrowLeft) {
                let prev = (current + OnboardingPreset::ALL.len() - 1) % OnboardingPreset::ALL.len();
                chosen = Some(OnboardingPreset::ALL[prev]);
            } else if i.key_pressed(Key::Num1) {
                chosen = Some(OnboardingPreset::Focused);
            } else if i.key_pressed(Key::Num2) {
                chosen = Some(OnboardingPreset::Standard);
            } else if i.key_pressed(Key::Num3) {
                chosen = Some(OnboardingPreset::Everything);
            } else if i.key_pressed(Key::Num4) {
                chosen = Some(OnboardingPreset::Daredevil);
            }
        });
        if let Some(preset) = chosen {
            self.select_preset(preset);
        }
    }

    fn finish(&self, ui: &Ui, state: &mut AppState) {
        let d = &self.draft;
        state.config.apply_setup_with_preset(d, self.preset_changed);
        if self.preset_changed {
            state.frame_stats.show_hud = state.config.show_fps_hud;
            state.sync_compiled_plugin_uis();
            state.enforce_active_view_enabled();
        }
        if state.config.theme != d.theme || state.config.active_plugin_theme != d.active_plugin_theme {
            state.set_theme(ui.ctx(), d.theme);
        }
        state.rebuild_sorted_agents();
        state.rebuild_sorted_workspaces();
        state.sidebar_tree.mark_dirty();
        if self.import && state.config.builtin_plugin_uis.enabled {
            state.config.builtin_plugin_uis.import_sessions = true;
            state.config.import_temporary = d.import_temporary;
            state.open_view(ActiveView::ImportSessions);
        } else if let Some(launch) = self.launch_after.filter(|l| l.is_available(state)) {
            launch.open(ui.ctx(), state);
        } else if !matches!(state.connection, ConnectionState::Connected(_)) {
            super::settings::open_connection_section();
            state.open_view(ActiveView::Settings);
        }
    }

    /// Applies any theme chosen during the standalone feature tour and optionally opens a tool.
    fn finish_tour(&self, ui: &Ui, state: &mut AppState, immediate: Option<QuickLaunch>) {
        let d = &self.draft;
        if state.config.theme != d.theme || state.config.active_plugin_theme != d.active_plugin_theme {
            state.set_theme(ui.ctx(), d.theme);
        }
        if let Some(launch) = immediate.or(self.launch_after).filter(|l| l.is_available(state)) {
            launch.open(ui.ctx(), state);
        }
    }

    fn handle_explore_keys(&mut self, ui: &Ui) -> bool {
        if ui.ctx().egui_wants_keyboard_input() {
            return false;
        }
        let mut close = false;
        ui.input(|i| {
            if i.modifiers.any() {
                return;
            }
            if i.key_pressed(Key::ArrowRight) || i.key_pressed(Key::ArrowDown) {
                self.feature = self.feature.step(1);
            } else if i.key_pressed(Key::ArrowLeft) || i.key_pressed(Key::ArrowUp) {
                self.feature = self.feature.step(-1);
            } else if self.tour_only && i.key_pressed(Key::Escape) {
                close = true;
            } else {
                for (idx, key) in [
                    Key::Num1,
                    Key::Num2,
                    Key::Num3,
                    Key::Num4,
                    Key::Num5,
                    Key::Num6,
                    Key::Num7,
                ]
                    .into_iter()
                    .enumerate()
                {
                    if i.key_pressed(key) {
                        self.feature = Feature::ALL[idx];
                        break;
                    }
                }
            }
        });
        close
    }

    pub(super) fn show(&mut self, ui: &mut Ui, state: &mut AppState) -> bool {
        if !self.tour_only {
            self.daemon.poll(ui.ctx(), state);
            state.scan_live(false);
            if let Some(id) = state.live_cli.focus.take() {
                self.import = false;
                self.launch_after = None;
                self.finish(ui, state);
                state.select_agent(id);
                state.config.setup_pending = false;
                state.config.save();
                state.changes.everything();
                return true;
            }
            self.tools.poll(ui.ctx(), state);
        }
        // Steps are pages of controls, whose bevels need the gray of a panel in NeXTSTEP.
        let palette = if state.palette.nextstep { state.palette.on_face() } else { state.palette };
        let p = &palette;
        let mut close = false;
        let prev_feature = self.feature;
        if self.step == Step::Explore {
            close |= self.handle_explore_keys(ui);
        } else if self.step == Step::Features {
            self.handle_preset_keys(ui);
        }
        let step = self.step;
        let steps = self.steps(state);
        let index = steps.iter().position(|at| *at == step).unwrap_or(0);
        let (title, hint) = if step == Step::Tools && self.tools.empty() {
            ("Choose a coding agent to install", "We didn’t find a coding tool on this computer. Pick one to get started or skip for now.".into())
        } else {
            step.text(self.tour_only)
        };
        let area = ui.max_rect();
        ui.painter().rect_filled(area, 0, p.surface0);
        let footer = if area.width() < 480.0 { ui_row(94.0) } else { ui_row(66.0) };
        let body = area.with_max_y(area.bottom() - footer);
        let mut content = ui.new_child(egui::UiBuilder::new().max_rect(body).ui_stack_info(painted_fill(p.surface0)));
        content.set_clip_rect(body.intersect(ui.clip_rect()));
        let scene = match step {
            Step::Features => Some(Scene::Presets),
            Step::Explore => Some(Scene::Feature(self.feature)),
            Step::Layout => Some(self.scene),
            Step::Messages => Some(Scene::Messages),
            _ => None,
        };
        let place = scene.and_then(|_| beside(area.width()));
        let shift = flow::toward(egui::Id::unique("setup_shift"), place.map_or(0.0, |place| place.shift), 0.5).round();
        let column = place.map_or(COLUMN, |place| place.column);
        let mut top = area.top();
        page_shifted(&mut content, step.id(), column, shift, |ui| {
            if ui.ctx().content_rect().height() >= 770.0 {
                ui.add_space(12.0);
            }
            if self.tour_only {
                ui.label(muted(
                    p,
                    format!(
                        "hexu   /   Feature tour     {} of {}",
                        self.feature.index() + 1,
                        Feature::ALL.len()
                    ),
                ));
                ui.add_space(8.0);
                paint_progress(ui, p, self.feature.index(), Feature::ALL.len());
            } else {
                ui.label(muted(p, format!("hexu   /   Setup     {} of {}", index + 1, steps.len())));
                ui.add_space(8.0);
                paint_progress(ui, p, index, steps.len());
            }
            ui.add_space(24.0);
            if step == Step::Start && !crate::motion::is_calm() && ui.ctx().content_rect().height() >= 770.0 && ui.available_width() >= 430.0 {
                self.show_hero(ui, p);
            }
            section_heading(ui, p, title, &hint);
            if !self.tour_only && (step == Step::Start || step == Step::Daemon && !self.daemon.busy()) {
                super::settings::updates::show_install(ui, &mut state.config, p, &mut state.hexu_updates);
            }
            top = ui.cursor().top();
            if let Some(scene) = scene.filter(|_| place.is_none() && (self.tour_only || ui.available_width() >= 500.0 && body.height() > 820.0)) {
                let size = Vec2::new(ui.available_width(), ui_row(preview::HEIGHT_ABOVE));
                let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                preview::show(ui, p, &self.palette(ui.ctx(), state), &self.draft, scene, rect);
                ui.add_space(14.0);
            }
            ui.push_id(step.id(), |ui| match step {
                Step::Start => self.start(ui, p, state.config.settings_level == SettingsLevel::Experimental),
                Step::Features => self.features_step(ui, p),
                Step::Explore => close |= self.explore(ui, p, state),
                Step::Daemon => self.daemon.show(ui, p, state),
                Step::Tools => self.tools.show(ui, p, state),
                Step::Layout => {
                    theme(ui, p, &mut self.draft, state);
                    layout(ui, p, &mut self.draft, &mut self.other_extras, &mut self.scene);
                }
                Step::Messages => messages(ui, p, &mut self.draft),
                Step::Dictation => {
                    let computer = self.daemon.computer(state);
                    speech::show(ui, p, state, &computer, &mut self.advanced);
                }
                Step::Sessions => self.sessions(ui, p, state),
                Step::Review => self.review(ui, p, state, &steps),
            });
        });
        let left = area.left() + ((area.width() - page_column(area.width(), column)) * 0.5).floor() - shift;
        let controls = Rect::from_min_max(
            Pos2::new(left, body.bottom() + 14.0),
            Pos2::new(left + page_column(area.width(), column), area.bottom()),
        );
        ui.painter().hline(controls.x_range(), body.bottom(), Stroke::new(1.0, p.border));
        ui.scope_builder(egui::UiBuilder::new().max_rect(controls), |ui| {
            if self.step == step {
                close |= self.buttons(ui, p, state, &steps, index);
            }
        });
        if let (Some(scene), Some(place)) = (scene, place) {
            let left = area.left() + ((area.width() - page_column(area.width(), column)) * 0.5).floor() - shift + column + GAP;
            // It stays in view while the options scroll.
            let at = Pos2::new(left, top.max(area.top() + GAP));
            let rect = Rect::from_min_size(at, Vec2::new(place.preview, ui_row(preview::HEIGHT)));
            preview::show(ui, p, &self.palette(ui.ctx(), state), &self.draft, scene, rect);
        }
        if close {
            if !self.tour_only {
                state.config.setup_pending = false;
                state.config.save();
            }
            state.changes.everything();
        }
        if close || self.step != step || self.feature != prev_feature {
            ui.ctx().request_repaint();
        }
        close
    }

    fn show_hero(&self, ui: &mut Ui, p: &Palette) {
        let (hero, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 176.0), egui::Sense::hover());
        if ui.is_rect_visible(hero) {
            let animate = crate::motion::is_on()
                && self.draft.animate_home
                && self.draft.animate_interface
                && self.draft.animation_effects.ambient_motion;
            super::home::show_hero(ui, p, hero, hero.center(), animate);
        }
        ui.add_space(16.0);
    }

    pub(crate) fn import_answered(&mut self, call: u64, added: bool) {
        self.tools.answered(call, added);
    }

    fn start(&mut self, ui: &mut Ui, p: &Palette, experimental: bool) {
        card(ui, p, |ui| {
            for level in SettingsLevel::ALL {
                if level == SettingsLevel::Experimental && !experimental {
                    continue;
                }
                if level != SettingsLevel::Simple { row_rule(ui, p); }
                if radio_row(ui, p, self.draft.settings_level == level, None, level.label(), level.description()).clicked() {
                    self.draft.settings_level = level;
                }
            }
        });
        ui.add_space(14.0);
        ui.add(
            egui::Label::new(muted(
                p,
                "This changes which settings you see. Your agent permissions stay the same.",
            ))
            .wrap(),
        );
    }

    fn features_step(&mut self, ui: &mut Ui, p: &Palette) {
        let mut clicked = None;
        for (idx, preset) in OnboardingPreset::ALL.into_iter().enumerate() {
            if idx > 0 {
                ui.add_space(10.0);
            }
            let selected = self.draft.onboarding_preset == preset;
            if preset_choice_card(ui, p, preset, selected).clicked() {
                clicked = Some(preset);
            }
        }
        if let Some(preset) = clicked {
            self.select_preset(preset);
        }
        ui.add_space(12.0);
        if !self.preset_changed && self.has_custom_tools() {
            ui.add(
                egui::Label::new(muted(
                    p,
                    "Your current tool customizations stay as they are unless you pick an option above.",
                ))
                .wrap(),
            );
            ui.add_space(4.0);
        }
        ui.add(
            egui::Label::new(muted(
                p,
                "You can turn any tool on or off anytime in Settings → Plugins or the Command Palette.",
            ))
            .wrap(),
        );
    }

    /// Interactive showcase grid + detail panel. Returns whether a quick-try action closed tour mode.
    fn explore(&mut self, ui: &mut Ui, p: &Palette, state: &mut AppState) -> bool {
        let mut close = false;
        let avail = ui.available_width();
        let cols: usize = if avail >= 440.0 { 2 } else { 1 };
        let gap = 6.0;
        let left = |col: usize| ((avail + gap) * col as f32 / cols as f32).floor();
        ui.spacing_mut().item_spacing.y = 0.0;
        for row in Feature::ALL.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                // A card alone in the last row is as wide as the row.
                let span = if row.len() == 1 { cols } else { 1 };
                for (col, &feature) in row.iter().enumerate() {
                    let card_w = left(col + span) - left(col) - gap;
                    let selected = self.feature == feature;
                    let queued = self.launch_after.is_some_and(|l| l.feature() == feature);
                    if feature_card(ui, p, feature, selected, queued, card_w).clicked() {
                        self.feature = feature;
                    }
                }
            });
            ui.add_space(gap);
        }

        ui.add_space(8.0);
        let active = self.feature;
        card(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(ui_row(20.0)), Sense::hover());
                paint_icon(ui, active.icon(), icon_rect.center(), 15.0, p.accent_text());
                ui.label(
                    RichText::new(active.title())
                        .font(ui_font(Weight::SemiBold, 14.0))
                        .color(p.foreground),
                );
            });
            ui.add_space(6.0);
            let desc = wrapped_galley(
                ui,
                &active.description(&self.draft.keybindings),
                ui_font(Weight::Regular, 13.0),
                p.foreground_muted,
                ui.available_width(),
            );
            ui.label(desc);
            ui.add_space(8.0);
            if active == Feature::VoiceVibe {
                voice_dictation_examples(ui, p, &self.draft.keybindings);
            } else {
                for line in active.highlights(&self.draft.keybindings) {
                    bullet_row(ui, p, &line);
                }
            }

            if active == Feature::Themes {
                let current = self.draft.active_plugin_theme.is_none().then_some(self.draft.theme);
                if let Some(kind) = super::settings::theme_grid(ui, p, &tour_themes(state.config.theme), current) {
                    self.draft.theme = kind;
                    self.draft.active_plugin_theme = None;
                }
                let keep = if self.tour_only { "Done" } else { "Finish" };
                ui.add(
                    egui::Label::new(muted(
                        p,
                        format!("{keep} keeps the theme you pick. Settings → Appearance has more."),
                    ))
                    .wrap(),
                );
            } else {
                let launches: Vec<QuickLaunch> = feature_launches(active)
                    .iter()
                    .copied()
                    .filter(|l| l.is_available(state))
                    .collect();
                let has_voice_jump = !self.tour_only && active == Feature::VoiceVibe;
                let has_voice_settings = self.tour_only && active == Feature::VoiceVibe;
                if !launches.is_empty() || has_voice_jump || has_voice_settings {
                    row_rule(ui, p);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                        for launch in launches {
                            let is_queued = self.launch_after == Some(launch);
                            let (label, icon) = if self.tour_only {
                                (format!("Open {}", launch.label()), launch.icon())
                            } else if is_queued {
                                (format!("{} opens after setup", launch.label()), Icon::Check)
                            } else {
                                (format!("Open {} after setup", launch.label()), launch.icon())
                            };
                            let btn = TextButton::new(ButtonKind::Secondary, &label).icon(icon).show(ui, p);
                            if btn.clicked() {
                                if self.tour_only {
                                    self.finish_tour(ui, state, Some(launch));
                                    close = true;
                                } else {
                                    self.launch_after = (!is_queued).then_some(launch);
                                }
                            }
                        }
                        if has_voice_settings
                            && TextButton::new(ButtonKind::Secondary, "Voice settings")
                                .icon(Icon::MicVocal)
                                .show(ui, p)
                                .clicked()
                        {
                            open_voice_settings_from_tour(self, ui, state);
                            close = true;
                        }
                        if has_voice_jump
                            && TextButton::new(ButtonKind::Secondary, "Set up dictation")
                                .icon(Icon::MicVocal)
                                .show(ui, p)
                                .clicked()
                        {
                            self.step = Step::Dictation;
                        }
                    });
                }
            }
        });
        ui.add_space(10.0);
        ui.add(
            egui::Label::new(muted(
                p,
                "Arrow keys and 1 to 7 switch cards. Help and Settings open this tour again.",
            ))
            .wrap(),
        );
        close
    }

    /// The buttons below a step. Returns whether the wizard closes.
    fn buttons(&mut self, ui: &mut Ui, p: &Palette, state: &mut AppState, steps: &[Step], index: usize) -> bool {
        let mut close = false;
        if self.tour_only {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let done = TextButton::new(ButtonKind::Primary, "Done").show(ui, p);
                if done.clicked() || takes_enter(ui.ctx()) {
                    self.finish_tour(ui, state, None);
                    close = true;
                }
                if TextButton::new(ButtonKind::Secondary, "Full setup wizard").show(ui, p).clicked() {
                    self.tour_only = false;
                    self.step = Step::Start;
                }
                let theme_dirty = self.draft.theme != state.config.theme
                    || self.draft.active_plugin_theme != state.config.active_plugin_theme;
                let dismiss = if theme_dirty { "Discard theme" } else { "Close" };
                if TextButton::new(ButtonKind::Ghost, dismiss).show(ui, p).clicked() {
                    close = true;
                }
            });
            return close;
        }
        let first = index == 0;
        let last = index + 1 == steps.len();
        let action = match self.step {
            Step::Daemon => self.daemon.primary(),
            Step::Tools => self.tools.primary(),
            _ => None,
        };
        let busy = self.step == Step::Daemon && self.daemon.busy() || self.tools.busy();
        let next = action.unwrap_or(if last { "Finish" } else if self.editing || steps.get(index + 1) == Some(&Step::Review) {
            "Review"
        } else {
            "Continue"
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            let mut advance = false;
            let enabled = !(busy || self.step == Step::Tools && self.tools.installing());
            let works = self.tools.busy() || self.tools.installing() || self.step == Step::Daemon && self.daemon.working();
            let button = busy_button(TextButton::new(ButtonKind::Primary, next), works).enabled(enabled).show(ui, p);
            if enabled && (button.clicked() || takes_enter(ui.ctx())) {
                if action.is_some() {
                    if self.step == Step::Daemon {
                        self.daemon.run(ui.ctx(), state);
                    } else {
                        self.tools.begin(ui.ctx(), state);
                    }
                } else {
                    advance = true;
                }
            }
            if !first && !self.editing && TextButton::new(ButtonKind::Secondary, "Back").enabled(!busy).show(ui, p).clicked() {
                self.step = steps[index - 1];
            }
            if action.is_some() {
                let can_skip = !self.tools.busy() && (self.step != Step::Daemon || self.daemon.can_skip());
                if TextButton::new(ButtonKind::Ghost, "Skip for now").enabled(can_skip).show(ui, p).clicked() {
                    if self.step == Step::Tools { self.tools.skip(); }
                    advance = true;
                }
            } else {
                let label = if first { "Skip setup" } else { "Leave without saving" };
                close |= TextButton::new(ButtonKind::Ghost, label).enabled(!busy).show(ui, p).clicked();
            }
            if advance {
                if last {
                    self.finish(ui, state);
                    close = true;
                } else if self.editing {
                    self.step = Step::Review;
                    self.editing = false;
                } else {
                    self.step = steps[index + 1];
                }
            }
        });
        close
    }

    fn sessions(&mut self, ui: &mut Ui, p: &Palette, state: &mut AppState) {
        super::session_import::live::show(ui, p, state, true);
        if !state.config.builtin_plugin_uis.enabled {
            ui.add(
                egui::Label::new(muted(
                    p,
                    "Built-in pages are disabled. Enable them in Settings → Plugins to use Import sessions.",
                ))
                .wrap(),
            );
            return;
        }
        if !matches!(state.connection, ConnectionState::Connected(_)) {
            ui.add(
                egui::Label::new(muted(
                    p,
                    "You’re offline. After you connect, open Tools → Import sessions to choose conversations.",
                ))
                .wrap(),
            );
            return;
        }
        card(ui, p, |ui| {
            setting_row(
                ui,
                p,
                "After setup",
                "Choose sessions now, or start fresh and import later.",
                |ui| {
                    if let Some(choice) = segmented_control(
                        ui,
                        p,
                        &[(false, "Start fresh"), (true, "Choose sessions")],
                        self.import,
                    ) {
                        self.import = choice;
                    }
                },
            );
            if self.import {
                toggle(
                    ui,
                    p,
                    "Include temporary folders",
                    "Also show sessions from temporary projects, scripts and tests.",
                    &mut self.draft.import_temporary,
                );
            }
        });
        ui.add_space(16.0);
        if self.import {
            if !state.config.builtin_plugin_uis.import_sessions {
                ui.add(egui::Label::new(muted(p, "Finish will enable the Import sessions page.")).wrap());
            }
            let source = match &state.connection {
                ConnectionState::Connected(info) if !info.hostname.is_empty() =>
                    format!("The session picker will search enabled providers on {}.", info.hostname),
                ConnectionState::Connected(_) => "The session picker will search your connected computer.".into(),
                _ => "Connect to the computer where you worked to see its sessions.".into(),
            };
            ui.add(egui::Label::new(muted(p, source)).wrap());
        } else {
            ui.add(
                egui::Label::new(muted(
                    p,
                    "Your existing conversations stay where they are. To bring them in later, open Tools → Import sessions.",
                ))
                .wrap(),
            );
        }
    }

    fn review(&mut self, ui: &mut Ui, p: &Palette, state: &AppState, steps: &[Step]) {
        let d = &self.draft;
        let mut visible = vec![];
        for (on, label) in [
            (d.sidebar_show_agents, "Agents"),
            (d.sidebar_show_agents && d.list_subagents, "Subagents"),
            (d.show_cpu_use, "CPU activity"),
            (d.show_overview, "Overview"),
        ] {
            if on {
                visible.push(label);
            }
        }
        let speech = if !state.features().speech_settings {
            "Unavailable on this connection".into()
        } else if let Some(features) = state
            .daemon_config
            .as_ref()
            .and_then(|c| c.features.as_ref())
        {
            let site = &features.dictation;
            if !site.enabled {
                "Off".into()
            } else if site.stt.provider == "local" {
                super::voice_settings::local_model(&state.voice_models.models, &site.stt).map_or_else(
                    || "Local · Check model in Settings → Voice".into(),
                    |m| format!("{} · {}", m.label, m.status.replace('_', " ")),
                )
            } else {
                site.stt.provider.clone()
            }
        } else {
            "Waiting for voice settings".into()
        };
        let mut is_first = true;
        card(ui, p, |ui| {
            for (step, name, value) in [
                (Step::Start, "Settings", d.settings_level.label().to_owned()),
                (
                    Step::Features,
                    "Workflow",
                    if d.onboarding_preset.enables_experimental() {
                        format!(
                            "{} · CPU {} · FPS HUD {} · Experimental on",
                            d.onboarding_preset.label(),
                            on_off(d.show_cpu_use),
                            on_off(d.show_fps_hud)
                        )
                    } else {
                        format!(
                            "{} · CPU {} · FPS HUD {}",
                            d.onboarding_preset.label(),
                            on_off(d.show_cpu_use),
                            on_off(d.show_fps_hud)
                        )
                    },
                ),
                (Step::Daemon, "Connection", self.daemon.summary()),
                (Step::Tools, "Subscriptions", self.tools.summary()),
                (
                    Step::Layout,
                    "Appearance",
                    format!(
                        "{} · {} · Motion {} · Tabs {}",
                        theme_name(d.theme, d.active_plugin_theme.as_deref()),
                        d.density.label(),
                        on_off(d.animate_interface),
                        if d.tabs_on_left { "on the left" } else { "on top" }
                    ),
                ),
                (
                    Step::Layout,
                    "Feel",
                    format!(
                        "{} · Arena duel {} · Home animation {}",
                        if d.setup_calm { "Calm" } else { "Playful" },
                        on_off(d.arena_visualizations),
                        on_off(d.animate_interface && d.animate_home)
                    ),
                ),
                (
                    Step::Layout,
                    "Workspace",
                    if visible.is_empty() {
                        "Conversation only".into()
                    } else {
                        visible.join(" · ")
                    },
                ),
                (
                    Step::Messages,
                    "Messages",
                    format!(
                        "{} to send · Reasoning {} · Alerts: {} · Sound {}",
                        d.send_shortcut.label(),
                        if d.auto_expand_reasoning { "expanded" } else { "folded" },
                        d.alert_mode().label(),
                        on_off(d.desktop_alerts && d.alerts.sound)
                    ),
                ),
                (Step::Dictation, "Dictation", speech),
                (
                    Step::Sessions,
                    "Past conversations",
                    if !self.import {
                        "Start fresh"
                    } else if d.import_temporary {
                        "Choose sessions, including temporary folders"
                    } else {
                        "Choose sessions, excluding temporary folders"
                    }
                    .into(),
                ),
            ] {
                if !steps.contains(&step) {
                    continue;
                }
                if !std::mem::take(&mut is_first) {
                    compact_rule(ui, p);
                }
                setting_row(ui, p, name, &value, |ui| {
                    if TextButton::new(ButtonKind::Secondary, "Edit")
                        .show(ui, p)
                        .clicked()
                    {
                        self.step = step;
                        self.editing = true;
                    }
                });
            }
            if let Some(launch) = self.launch_after.filter(|l| !self.import && l.is_available(state)) {
                if !std::mem::take(&mut is_first) {
                    compact_rule(ui, p);
                }
                setting_row(ui, p, "Open after setup", launch.label(), |ui| {
                    if TextButton::new(ButtonKind::Secondary, "Edit")
                        .show(ui, p)
                        .clicked()
                    {
                        self.feature = launch.feature();
                        self.step = Step::Explore;
                        self.editing = true;
                    }
                });
            }
        });
        ui.add_space(10.0);
        let footer = if self.import {
            "Finish opens the session picker. You decide which sessions to import.".to_owned()
        } else if let Some(launch) = self.launch_after.filter(|l| l.is_available(state)) {
            format!("Finish saves your preferences and opens {}.", launch.label())
        } else if matches!(state.connection, ConnectionState::Connected(_)) {
            "Next, open a workspace and start a conversation.".to_owned()
        } else {
            "Offline · Finish to open Settings → Connection.".to_owned()
        };
        ui.add(egui::Label::new(muted(p, footer)).wrap());
    }
}

/// Whether Enter was pressed for the page itself, and not for a control, a menu or a question.
fn takes_enter(ctx: &egui::Context) -> bool {
    let is_free = ctx.memory(|m| m.focused().is_none() && m.top_modal_layer().is_none());
    // A key held down must not go through every page.
    let pressed = |e: &egui::Event| {
        matches!(e, egui::Event::Key { key: egui::Key::Enter, pressed: true, repeat: false, modifiers, .. } if modifiers.is_none())
    };
    is_free && !egui::Popup::is_any_open(ctx) && ctx.input(|i| i.events.iter().any(pressed))
}

fn bullet_row(ui: &mut Ui, p: &Palette, line: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (dot_r, _) = ui.allocate_exact_size(Vec2::new(8.0, ui_row(18.0)), Sense::hover());
        ui.painter().circle_filled(dot_r.center(), 2.5, p.accent_bright);
        let galley = wrapped_galley(
            ui,
            line,
            ui_font(Weight::Regular, 12.5),
            p.foreground,
            (ui.available_width() - 4.0).max(60.0),
        );
        ui.label(galley);
    });
    ui.add_space(2.0);
}

fn open_voice_settings_from_tour(wizard: &Wizard, ui: &Ui, state: &mut AppState) {
    wizard.finish_tour(ui, state, None);
    super::settings::open_section_for_target("settings.voice", &mut state.config.settings_level);
    state.open_view(ActiveView::Settings);
}

/// Structured shortcut reference and spoken usage examples for the Voice dictation tour card.
fn voice_dictation_examples(ui: &mut Ui, p: &Palette, keys: &crate::keybindings::KeybindingsConfig) {
    let manager_key = super::manager_dictation::shortcut_label();
    let toggle_key = preview::voice_toggle_key(keys);
    let toggle_label = toggle_key.as_deref().unwrap_or("Mic button");

    let shortcuts: [(&str, &str, &str); 3] = [
        (
            "Hold Space",
            "In a normal chat with an empty draft",
            "Speak and release to send directly without pressing Enter.",
        ),
        (
            manager_key,
            "From anywhere, including Vibe Mode",
            "Talk to Manager with current UI context attached; release to send automatically.",
        ),
        (
            toggle_label,
            "In a normal chat",
            "Toggle dictation to insert text into the message box for editing before pressing Enter.",
        ),
    ];

    for (idx, (shortcut, context, detail)) in shortcuts.into_iter().enumerate() {
        if idx > 0 {
            ui.add_space(7.0);
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 2.0);
            key_cap(ui, p, shortcut);
            let ctx_galley = wrapped_galley(
                ui,
                context,
                ui_font(Weight::Medium, 12.0),
                p.foreground,
                ui.available_width().max(80.0),
            );
            ui.label(ctx_galley);
        });
        ui.add_space(2.0);
        let desc = wrapped_galley(
            ui,
            detail,
            ui_font(Weight::Regular, 12.0),
            p.foreground_muted,
            ui.available_width().max(80.0),
        );
        ui.label(desc);
    }

    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 2.0);
        key_cap(ui, p, "Esc");
        let note = wrapped_galley(
            ui,
            "Cancels anytime before sending. Settings → Voice → Review before sending lets you inspect before auto-sending.",
            ui_font(Weight::Regular, 12.0),
            p.foreground_muted,
            ui.available_width().max(80.0),
        );
        ui.label(note);
    });

    row_rule(ui, p);
    ui.label(
        RichText::new("Try saying")
            .font(ui_font(Weight::SemiBold, 12.5))
            .color(p.foreground),
    );
    ui.add_space(6.0);

    let manager_heading = format!("To Manager ({manager_key})");
    let chat_heading = match toggle_key.as_deref() {
        Some(key) => format!("In a chat (Hold Space or {key})"),
        None => "In a chat (Hold Space or Mic button)".to_owned(),
    };

    let avail = ui.available_width();
    let col_gap = 12.0;
    if avail >= 460.0 {
        let col_w = ((avail - col_gap) * 0.5).floor();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = col_gap;
            ui.vertical(|ui| {
                ui.set_width(col_w);
                example_group(ui, p, &manager_heading, &preview::MANAGER_DICTATION_EXAMPLES);
            });
            ui.vertical(|ui| {
                ui.set_width(col_w);
                example_group(ui, p, &chat_heading, &preview::CHAT_DICTATION_EXAMPLES);
            });
        });
    } else {
        example_group(ui, p, &manager_heading, &preview::MANAGER_DICTATION_EXAMPLES);
        ui.add_space(8.0);
        example_group(ui, p, &chat_heading, &preview::CHAT_DICTATION_EXAMPLES);
    }

    ui.add_space(8.0);
    for note in preview::voice_vibe_notes(keys) {
        bullet_row(ui, p, &note);
    }
}

fn example_group(ui: &mut Ui, p: &Palette, heading: &str, examples: &[&str]) {
    let head = wrapped_galley(
        ui,
        heading,
        ui_font(Weight::Medium, 12.0),
        p.accent_text(),
        ui.available_width().max(80.0),
    );
    ui.label(head);
    ui.add_space(4.0);
    let radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(6)
    };
    for (idx, phrase) in examples.iter().enumerate() {
        if idx > 0 {
            ui.add_space(4.0);
        }
        let quoted = format!("\"{phrase}\"");
        egui::Frame::new()
            .fill(p.surface2)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(radius)
            .inner_margin(egui::Margin::symmetric(8, 5))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let galley = wrapped_galley(
                    ui,
                    &quoted,
                    ui_font(Weight::Regular, 12.0),
                    p.foreground,
                    ui.available_width().max(60.0),
                );
                let resp = ui.label(galley);
                resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), quoted.clone())
                });
            });
    }
}

const fn preset_icon(preset: OnboardingPreset) -> Icon {
    match preset {
        OnboardingPreset::Focused => Icon::MessageSquare,
        OnboardingPreset::Standard => Icon::SlidersHorizontal,
        OnboardingPreset::Everything => Icon::Zap,
        OnboardingPreset::Daredevil => Icon::Sparkles,
    }
}

fn paint_chip_row(ui: &mut Ui, p: &Palette, heading: &str, items: &[&str], muted_chip: bool) {
    if items.is_empty() {
        return;
    }
    let radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(3)
    } else {
        CornerRadius::same(5)
    };
    let fill = if muted_chip { p.surface0 } else { p.accent_tint(0.12) };
    let stroke = Stroke::new(1.0, if muted_chip { p.border } else { p.border_accent });
    let ink = if muted_chip { p.foreground_extra_muted } else { p.foreground_muted };
    let head_font = ui_font(Weight::Medium, 11.0);
    let chip_font = ui_font(Weight::Medium, 11.0);
    let head_galley = cached_no_wrap_galley(ui.painter(), heading, head_font, p.foreground_extra_muted);
    let chips: Vec<_> = items
        .iter()
        .map(|label| cached_no_wrap_galley(ui.painter(), label, chip_font.clone(), ink))
        .collect();
    let pad_x = 6.0;
    let pad_y = 2.0;
    let gap_x = 5.0;
    let gap_y = 4.0;
    let chip_h = chips
        .iter()
        .map(|g| g.size().y + pad_y * 2.0)
        .fold(head_galley.size().y, f32::max)
        .ceil();
    let max_w = ui.available_width().max(60.0);

    // First pass: measure wrapped height so we allocate the exact rect inside the card.
    let mut x = head_galley.size().x + gap_x;
    let mut rows = 1usize;
    for g in &chips {
        let w = (g.size().x + pad_x * 2.0).ceil();
        if x > 0.0 && x + w > max_w {
            rows += 1;
            x = 0.0;
        }
        x += w + gap_x;
    }
    let total_h = rows as f32 * chip_h + (rows - 1) as f32 * gap_y;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(max_w, total_h), Sense::hover());

    // Second pass: paint heading and chips strictly within rect.
    let head_w = head_galley.size().x;
    let mut cx = rect.left();
    let mut cy = rect.top();
    let head_y = cy + (chip_h - head_galley.size().y) * 0.5;
    ui.painter().galley(Pos2::new(cx, head_y), head_galley, p.foreground_extra_muted);
    cx += head_w + gap_x;
    for g in chips {
        let w = (g.size().x + pad_x * 2.0).ceil().min(rect.width());
        if cx > rect.left() && cx + w > rect.right() + 0.5 {
            cx = rect.left();
            cy += chip_h + gap_y;
        }
        let chip_rect = Rect::from_min_size(Pos2::new(cx, cy), Vec2::new(w, chip_h));
        ui.painter().rect(chip_rect, radius, fill, stroke, StrokeKind::Inside);
        let text_pos = Pos2::new(
            chip_rect.left() + pad_x,
            chip_rect.center().y - g.size().y * 0.5,
        );
        ui.painter().galley(text_pos, g, ink);
        cx += w + gap_x;
    }
}

fn preset_choice_card(
    ui: &mut Ui,
    p: &Palette,
    preset: OnboardingPreset,
    selected: bool,
) -> egui::Response {
    let radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(10)
    };
    let icon_radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(6)
    };
    let card_bg = if selected { p.surface2 } else { p.surface1 };
    let bg = ui.painter().add(egui::Shape::Noop);
    let inner = egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(ui_row(28.0)), Sense::hover());
                let icon_fill = if selected { p.accent_tint(0.18) } else { neutral_fill(p) };
                ui.painter().rect_filled(icon_rect, icon_radius, icon_fill);
                paint_icon(
                    ui,
                    preset_icon(preset),
                    icon_rect.center(),
                    14.0,
                    if selected { p.accent_text() } else { p.foreground_muted },
                );

                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_max_width((ui.available_width() - 28.0).max(60.0));
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(8.0, 2.0);
                                ui.label(
                                    RichText::new(preset.label())
                                        .font(ui_font(Weight::SemiBold, 14.0))
                                        .color(p.foreground),
                                );
                                ui.label(
                                    RichText::new(format!("{} settings", preset.settings_level().label()))
                                        .font(ui_font(Weight::Regular, 11.5))
                                        .color(if selected { p.accent_text() } else { p.foreground_extra_muted }),
                                );
                            });
                            let desc = wrapped_galley(
                                ui,
                                preset.description(),
                                ui_font(Weight::Regular, 12.5),
                                p.foreground_muted,
                                ui.available_width().max(60.0),
                            );
                            ui.label(desc);
                        });
                    });
                });
            });

            ui.add_space(8.0);
            paint_chip_row(ui, p, "Included", preset.included_labels(), false);
            let hidden = preset.hidden_labels();
            if !hidden.is_empty() {
                ui.add_space(4.0);
                paint_chip_row(ui, p, "Hidden", hidden, true);
            }
            if preset == OnboardingPreset::Daredevil {
                ui.add_space(6.0);
                let warn = p.status_text(p.status_warning, card_bg);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let (warn_rect, _) = ui.allocate_exact_size(Vec2::splat(ui_row(14.0)), Sense::hover());
                    paint_icon(ui, Icon::TriangleAlert, warn_rect.center(), 12.0, warn);
                    let note = wrapped_galley(
                        ui,
                        "Experimental features may change or have rough edges. YOLO auto-approval stays off until you turn it on.",
                        ui_font(Weight::Regular, 11.5),
                        warn,
                        ui.available_width().max(60.0),
                    );
                    ui.label(note);
                });
            }
        });

    let rect = inner.response.rect;
    let id = ui.scope_id().with(("onboarding_preset_card", preset.label()));
    let resp = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    crate::render_cache::record_widget(&resp);
    let hot = resp.hovered() || resp.has_focus();
    let glow = motion::hover(resp.id, hot);
    let fill = if selected {
        p.surface2
    } else {
        p.surface1.lerp_to_gamma(p.surface2, glow * 0.7)
    };
    let stroke = if selected {
        Stroke::new(2.0, p.accent_bright)
    } else if hot {
        Stroke::new(1.0, p.border_focus)
    } else {
        Stroke::new(1.0, p.border)
    };
    ui.painter().set(bg, egui::Shape::rect_filled(rect, radius, fill));
    ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    paint_focus_ring(ui, p, rect, &resp);

    let dot_center = Pos2::new(rect.right() - 18.0, rect.top() + 20.0);
    paint_radio(ui, p, dot_center, selected);

    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::RadioButton,
            ui.is_enabled(),
            selected,
            format!(
                "{}: {}. {} settings.",
                preset.label(),
                preset.description(),
                preset.settings_level().label()
            ),
        )
    });
    resp
}

fn feature_card(
    ui: &mut Ui,
    p: &Palette,
    feature: Feature,
    selected: bool,
    queued: bool,
    width: f32,
) -> egui::Response {
    let height = ui_row(48.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    crate::render_cache::record_widget(&resp);
    let hot = resp.hovered() || resp.has_focus();
    let glow = motion::hover(resp.id, hot);
    let radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(8)
    };
    let icon_radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(6)
    };
    let fill = if selected {
        p.surface2
    } else {
        p.surface1.lerp_to_gamma(p.surface2, glow * 0.7)
    };
    ui.painter().rect_filled(rect, radius, fill);
    let stroke = if selected {
        Stroke::new(2.0, p.accent_bright)
    } else if hot {
        Stroke::new(1.0, p.hover_border())
    } else {
        Stroke::new(1.0, p.border)
    };
    ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    paint_focus_ring(ui, p, rect, &resp);

    let icon_box = Rect::from_center_size(
        Pos2::new(rect.left() + 24.0, rect.center().y),
        Vec2::splat(ui_row(26.0)),
    );
    let icon_fill = if selected { p.accent_tint(0.18) } else { neutral_fill(p) };
    ui.painter().rect_filled(icon_box, icon_radius, icon_fill);
    paint_icon(
        ui,
        feature.icon(),
        icon_box.center(),
        14.0,
        if selected { p.accent_text() } else { p.foreground_muted },
    );

    let text_left = icon_box.right() + 10.0;
    let mut right = rect.right() - 12.0;
    if queued {
        paint_icon(ui, Icon::Check, Pos2::new(right - 7.0, rect.center().y), 14.0, p.accent_text());
        right -= 22.0;
    }
    let text_w = (right - text_left).max(20.0);
    paint_truncated_text(
        ui.painter(),
        text_left,
        rect.center().y - ui_row(9.0),
        text_w,
        feature.title(),
        ui_font(Weight::SemiBold, 13.0),
        if selected { p.foreground } else { p.foreground_muted },
    );
    paint_truncated_text(
        ui.painter(),
        text_left,
        rect.center().y + ui_row(10.0),
        text_w,
        feature.subtitle(),
        ui_font(Weight::Regular, 12.0),
        p.foreground_extra_muted,
    );
    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Tab,
            ui.is_enabled(),
            selected,
            format!("{}: {}{}", feature.title(), feature.subtitle(), if queued { ", opens after setup" } else { "" }),
        )
    });
    resp
}

/// Offers the presets, with the one that the choices match now.
fn preset_row(ui: &mut Ui, p: &Palette, d: &mut AppConfig) {
    let current = [false, true].into_iter().find(|&parallel| {
        let mut same = d.clone();
        apply_preset(&mut same, parallel);
        same == *d
    });
    let detail = match current {
        Some(false) => "Comfortable rows, only conversations, and alerts only for questions.",
        Some(true) => "Compact rows with agents, activity and overview, and standard alerts.",
        None => "Set spacing, sidebar, overview and alerts in one step.",
    };
    setting_row(ui, p, "Preset", detail, |ui| {
        let choices = [(Some(false), "Focus"), (Some(true), "Multi-agent")];
        if let Some(Some(parallel)) = segmented_control(ui, p, &choices, current) {
            apply_preset(d, parallel);
        }
    });
}

fn apply_preset(d: &mut AppConfig, parallel: bool) {
    d.sidebar_show_agents = parallel;
    d.list_subagents = parallel;
    d.show_cpu_use = parallel;
    d.show_overview = parallel;
    d.density = if parallel {
        DensityPreset::Compact
    } else {
        DensityPreset::Comfortable
    };
    d.set_alert_mode(if parallel {
        AlertMode::Standard
    } else {
        AlertMode::NeedsInput
    });
}

/// Answers Playful or Calm. A new answer sets the extras, and going back to the first one restores them.
fn set_calm(d: &mut AppConfig, other: &mut Option<[bool; 2]>, calm: bool) {
    if d.setup_calm == calm {
        return;
    }
    d.setup_calm = calm;
    let extras = d.playful_extras();
    let values = other.replace(extras.each_ref().map(|on| **on)).unwrap_or([!calm; 2]);
    for (extra, value) in extras.into_iter().zip(values) {
        *extra = value;
    }
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

/// A bar for each step, colored up to the one that shows.
fn paint_progress(ui: &mut Ui, p: &Palette, index: usize, count: usize) {
    let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 4.0), egui::Sense::hover());
    let left = |i: usize| (i as f32 * (bar.width() + 5.0) / count as f32).round();
    let radius = if p.win2k || p.macos9 || p.nextstep { 0 } else { 2 };
    for i in 0..count {
        let size = Vec2::new(left(i + 1) - left(i) - 5.0, 4.0);
        let part = Rect::from_min_size(bar.min + Vec2::new(left(i), 0.0), size);
        ui.painter().rect_filled(part, radius, if i <= index { p.accent } else { p.surface3 });
    }
}

/// The name of a theme, short enough for its card.
fn theme_name(kind: ThemeKind, plugin: Option<&str>) -> &'static str {
    match kind {
        _ if plugin.is_some() => "Plugin theme",
        ThemeKind::LiquidGlass => "Liquid Glass",
        ThemeKind::VistaAero => "Vista Aero",
        _ => kind.name(),
    }
}

fn theme(ui: &mut Ui, p: &Palette, d: &mut AppConfig, state: &AppState) {
    let light = Palette::for_theme(ThemeKind::Light);
    let dark = Palette::for_theme(ThemeKind::PaseoDark);
    let mut themes: Vec<(ThemeKind, Option<String>, Vec<Palette>)> = vec![
        (ThemeKind::Auto, None, state.auto_palettes().to_vec()),
        (ThemeKind::Light, None, vec![light]),
        (ThemeKind::PaseoDark, None, vec![dark]),
    ];
    // Another theme is only there if the window has it already or was picked in Explore.
    let own = (state.config.theme, state.config.active_plugin_theme.clone());
    if own.1.is_some() || themes.iter().all(|(kind, ..)| *kind != own.0) {
        themes.push((own.0, own.1, vec![state.palette]));
    }
    if d.active_plugin_theme.is_none() && themes.iter().all(|(kind, ..)| *kind != d.theme) {
        themes.push((d.theme, None, vec![Palette::for_theme(d.theme)]));
    }
    let gap = 8.0;
    let avail = ui.available_width();
    let cols = if themes.len() > 3 && avail < 460.0 {
        2
    } else {
        themes.len()
    };
    let width = ((avail - gap * (cols - 1) as f32) / cols as f32).floor();
    for (row_idx, row) in themes.chunks(cols).enumerate() {
        if row_idx > 0 {
            ui.add_space(gap);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (kind, plugin, colors) in row {
                let name = theme_name(*kind, plugin.as_deref());
                let selected = d.active_plugin_theme == *plugin && (plugin.is_some() || d.theme == *kind);
                if theme_card(ui, name, colors, selected, width, p).clicked() {
                    (d.theme, d.active_plugin_theme) = (*kind, plugin.clone());
                }
            }
        });
    }
    ui.add_space(14.0);
}

fn layout(ui: &mut Ui, p: &Palette, d: &mut AppConfig, other_extras: &mut Option<[bool; 2]>, scene: &mut Scene) {
    let had_home_animation = d.animate_home;
    let mut is_about_home = false;
    let whole_row = |ui: &Ui, text: Rect| text.with_max_x(ui.max_rect().right()).expand2(Vec2::new(16.0, 12.0));
    let options = card(ui, p, |ui| {
        let hint = "Playful: animations, sounds and small surprises. Calm: just the work.";
        let row = setting_row_with(ui, p, ("Feel", hint, p.foreground_muted), |ui| {
            if let Some(calm) = segmented_control(ui, p, &[(false, "Playful"), (true, "Calm")], d.setup_calm) {
                set_calm(d, other_extras, calm);
            }
        });
        is_about_home |= d.animate_interface && ui.rect_contains_pointer(whole_row(ui, row));
        compact_rule(ui, p);
        preset_row(ui, p, d);
        compact_rule(ui, p);
        setting_row(ui, p, "Spacing", d.density.description(), |ui| {
            if let Some(v) = segmented_control(
                ui,
                p,
                &DensityPreset::ALL.map(|x| (x, x.label())),
                d.density,
            ) {
                d.density = v;
            }
        });
        toggle(
            ui,
            p,
            "Agents in sidebar",
            "List agents under each workspace.",
            &mut d.sidebar_show_agents,
        );
        if d.sidebar_show_agents {
            toggle(
                ui,
                p,
                "Subagents",
                "Group delegated work under its parent.",
                &mut d.list_subagents,
            );
        }
        toggle(
            ui,
            p,
            "CPU activity",
            "Highlight busy projects and workspaces.",
            &mut d.show_cpu_use,
        );
        toggle(
            ui,
            p,
            "Overview",
            "Show details beside chat when space allows.",
            &mut d.show_overview,
        );
        toggle(ui, p, "Tabs on the left", "With the sidebar closed, put tabs on the left instead of on top.", &mut d.tabs_on_left);
        toggle(ui, p, "Motion", "Animate transitions and highlights.", &mut d.animate_interface);
        if d.animate_interface {
            let row = toggle(ui, p, "Home animation", "Animate the logo on the New workspace page.", &mut d.animate_home);
            is_about_home |= d.animate_home != had_home_animation || ui.rect_contains_pointer(whole_row(ui, row));
        }
        ui.min_rect()
    });
    // The preview has that screen from when the pointer comes to its row until it goes to another.
    if is_about_home {
        *scene = Scene::Home;
    } else if ui.rect_contains_pointer(options) || !d.animate_interface {
        *scene = Scene::Conversation;
    }
}

fn compact_rule(ui: &mut Ui, p: &Palette) {
    ui.add_space(6.0);
    hairline(ui, p);
    ui.add_space(6.0);
}

/// A row with a switch. Returns where its text is.
fn toggle(ui: &mut Ui, p: &Palette, title: &str, hint: &str, value: &mut bool) -> Rect {
    compact_rule(ui, p);
    setting_row_with(ui, p, (title, hint, p.foreground_muted), |ui| {
        toggle_switch(ui, p, value, title);
    })
}

/// A setting row that starts with the mark of a provider.
fn provider_row(
    ui: &mut Ui,
    p: &Palette,
    provider: &str,
    (title, detail): (&str, &str),
    control: impl FnOnce(&mut Ui),
) {
    let area = ui.available_rect_before_wrap();
    let area = area.with_min_x(area.left() + 28.0);
    let text = (title, detail, p.foreground_muted);
    let row = ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| setting_row_with(ui, p, text, control));
    paint_provider(ui, p, provider, Pos2::new(area.left() - 19.0, row.inner.center().y), 18.0);
}

fn messages(ui: &mut Ui, p: &Palette, d: &mut AppConfig) {
    card(ui, p, |ui| {
        setting_row(
            ui,
            p,
            "Send shortcut",
            d.send_shortcut.description(),
            |ui| {
                if let Some(v) = segmented_control(
                    ui,
                    p,
                    &SendShortcut::ALL.map(|x| (x, x.label())),
                    d.send_shortcut,
                ) {
                    d.send_shortcut = v;
                }
            },
        );
        toggle(
            ui,
            p,
            "Expand reasoning",
            "Open reasoning details automatically.",
            &mut d.auto_expand_reasoning,
        );
        compact_rule(ui, p);
        setting_row(
            ui,
            p,
            "Desktop alerts",
            match d.alert_mode() {
                AlertMode::Standard => "Notify me about events enabled in Settings → Notifications.",
                AlertMode::Quiet => "Turn off desktop alerts and their sounds.",
                AlertMode::NeedsInput => "Only notify me when an agent needs my input.",
            },
            |ui| {
                if let Some(v) = segmented_control(
                    ui,
                    p,
                    &AlertMode::ALL.map(|x| (x, x.label())),
                    d.alert_mode(),
                ) {
                    d.set_alert_mode(v);
                }
            },
        );
        if d.desktop_alerts {
            toggle(ui, p, "Alert sound", "Play a sound with desktop alerts.", &mut d.alerts.sound);
        }
    });
}

#[cfg(test)]
mod live_cli_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_wizard_keeps_existing_installations_out() {
        let legacy: AppConfig = serde_json::from_str("{}").unwrap();
        assert!(!legacy.setup_pending);
        let first = AppConfig {
            setup_pending: true,
            ..legacy
        };
        let saved = serde_json::to_string(&first).unwrap();
        assert!(
            serde_json::from_str::<AppConfig>(&saved)
                .unwrap()
                .setup_pending
        );
    }

    #[test]
    fn answers_survive_the_configuration_round_trip() {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        for level in SettingsLevel::ALL {
            for (i, density) in DensityPreset::ALL.into_iter().enumerate() {
                for enabled in [false, true] {
                    let mut wizard = Wizard::new(&state.config);
                    let draft = &mut wizard.draft;
                    draft.settings_level = level;
                    draft.density = density;
                    draft.theme = [ThemeKind::Light, ThemeKind::Auto, ThemeKind::PaseoDark][i];
                    draft.set_alert_mode(AlertMode::ALL[i]);
                    draft.send_shortcut = if enabled { SendShortcut::Enter } else { SendShortcut::ModEnter };
                    draft.alerts.sound = enabled;
                    draft.tabs_on_left = enabled;
                    draft.sidebar_show_agents = !enabled;
                    draft.list_subagents = enabled;
                    draft.show_cpu_use = !enabled;
                    draft.show_overview = enabled;
                    draft.animate_interface = !enabled;
                    draft.animate_home = enabled;
                    draft.auto_expand_reasoning = !enabled;
                    draft.import_temporary = enabled;
                    wizard.import = true;
                    let expected = draft.clone();
                    ctx.run_ui(Default::default(), |ui| wizard.finish(ui, &mut state)).textures_delta.clear();
                    let saved: AppConfig = serde_json::from_slice(&serde_json::to_vec(&state.config).unwrap()).unwrap();
                    assert_eq!(saved.settings_level, level);
                    assert_eq!(saved.density, density);
                    assert_eq!(saved.theme, expected.theme);
                    assert_eq!(saved.alert_mode(), AlertMode::ALL[i]);
                    assert_eq!(saved.alerts.sound, enabled);
                    assert_eq!(saved.send_shortcut, expected.send_shortcut);
                    assert_eq!(saved.tabs_on_left, enabled);
                    assert_eq!(saved.sidebar_show_agents, !enabled);
                    assert_eq!(saved.list_subagents, enabled);
                    assert_eq!(saved.show_cpu_use, !enabled);
                    assert_eq!(saved.show_overview, enabled);
                    assert_eq!(saved.animate_interface, !enabled);
                    assert_eq!(saved.animate_home, enabled);
                    assert_eq!(saved.auto_expand_reasoning, !enabled);
                    assert!(saved.builtin_plugin_uis.import_sessions);
                    assert_eq!(saved.import_temporary, enabled);
                }
            }
        }
    }

    #[test]
    fn setup_wizard_stages_presets_and_preserves_live_changes() {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        let original = state.config.clone();
        let mut wizard = Wizard::new(&original);
        apply_preset(&mut wizard.draft, false);
        assert_eq!(wizard.draft.alert_mode(), AlertMode::NeedsInput);
        assert!(!wizard.draft.sidebar_show_agents);
        apply_preset(&mut wizard.draft, true);
        assert_eq!(wizard.draft.alert_mode(), AlertMode::Standard);
        assert!(wizard.draft.sidebar_show_agents && wizard.draft.list_subagents);
        assert_eq!(state.config, original);
        state.config.project_location = "latest".into();
        ctx.run_ui(Default::default(), |ui| wizard.finish(ui, &mut state))
            .textures_delta
            .clear();
        assert_eq!(state.config.project_location, "latest");
        assert!(state.config.sidebar_show_agents && state.config.list_subagents);
    }

    #[test]
    fn simple_and_standard_skip_optional_questions() {
        let (_, state) = super::super::tests::test_ctx_and_state();
        let mut wizard = Wizard::new(&state.config);
        for preset in [OnboardingPreset::Focused, OnboardingPreset::Standard] {
            wizard.select_preset(preset);
            assert!(wizard.steps(&state).iter().all(|s| matches!(s, Step::Features | Step::Daemon)));
        }
        wizard.select_preset(OnboardingPreset::Everything);
        assert!(wizard.steps(&state).contains(&Step::Tools));
    }

    #[test]
    fn enter_goes_to_the_next_page_unless_a_control_has_the_focus() {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        let mut wizard = Wizard::new(&state.config);
        wizard.select_preset(OnboardingPreset::Everything);
        let steps = wizard.steps(&state);
        let mut enter = |wizard: &mut Wizard, pressed: bool| {
            let modifiers = egui::Modifiers::NONE;
            let enter = egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed, repeat: false, modifiers };
            let input = egui::RawInput { events: vec![enter], ..Default::default() };
            ctx.run_ui(input, |ui| _ = wizard.show(ui, &mut state)).textures_delta.clear();
        };
        enter(&mut wizard, true);
        assert_eq!(wizard.step, steps[1]);
        // Still down, which egui reports as a repeat.
        enter(&mut wizard, true);
        assert_eq!(wizard.step, steps[1]);
        enter(&mut wizard, false);
        ctx.memory_mut(|m| m.request_focus(egui::Id::unique("field")));
        enter(&mut wizard, true);
        assert_eq!(wizard.step, steps[1]);
    }

    #[test]
    fn setup_wizard_renders_each_page_offline_without_saving() {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        let original = state.config.clone();
        let mut wizard = Wizard::new(&original);
        for step in Step::ALL {
            wizard.step = step;
            for width in [420.0, 900.0, 1440.0] {
                let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 900.0)));
                let mut out = ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| {
                    assert!(!wizard.show(ui, &mut state))
                });
                out.textures_delta.clear();
                assert!(!out.shapes.is_empty());
            }
        }
        assert_eq!(state.config, original);
    }

    #[test]
    fn a_page_that_goes_on_below_fades_at_its_lower_edge() {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        let mut wizard = Wizard::new(&state.config);
        wizard.step = Step::Layout;
        let mut faded = |height: f32| {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, height)));
            let mut out = ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| {
                wizard.show(ui, &mut state);
            });
            out.textures_delta.clear();
            let edge = height - ui_row(66.0);
            out.shapes.iter().any(|clipped| match &clipped.shape {
                egui::Shape::Mesh(mesh) => {
                    mesh.vertices.iter().any(|v| v.color.a() > 0 && (v.pos.y - edge).abs() < 0.5)
                }
                _ => false,
            })
        };
        assert!(faded(660.0), "the options go on below the edge");
        assert!(!faded(1400.0), "every option is in view");
    }

    #[test]
    fn the_preview_has_room_beside_the_column_or_goes_above_the_options() {
        assert_eq!(beside(1100.0), None);
        for avail in [1142.0, 1180.0, 1300.0, 1440.0, 2560.0] {
            let Beside { column, preview, shift } = beside(avail).unwrap();
            assert!(column <= COLUMN && preview >= 470.0, "{avail}: {column} and {preview}");
            let left = (avail - column) * 0.5 - shift;
            let right = avail - (left + column + GAP + preview);
            assert!(left >= GAP - 1.0, "the column leaves a window {avail} wide: {left}");
            assert!((left - right).abs() <= 1.0, "not in the middle of a window {avail} wide: {left} and {right}");
        }
    }

    #[test]
    fn the_theme_of_the_window_can_be_kept() {
        let cards = |kind: ThemeKind, plugin: Option<&str>| {
            let (ctx, mut state) = super::super::tests::test_ctx_and_state();
            (state.config.theme, state.config.active_plugin_theme) = (kind, plugin.map(str::to_owned));
            let mut draft = state.config.clone();
            let mut out = ctx.run_ui(Default::default(), |ui| theme(ui, &state.palette, &mut draft, &state));
            out.textures_delta.clear();
            let name = |shape: &egui::epaint::ClippedShape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            };
            out.shapes.iter().filter_map(name).collect::<Vec<_>>()
        };
        assert_eq!(cards(ThemeKind::Light, None), ["Auto", "Light", "Dark"]);
        assert_eq!(cards(ThemeKind::PureBlack, None), ["Auto", "Light", "Dark", "Pure Black"]);
        assert_eq!(cards(ThemeKind::Light, Some("mine")), ["Auto", "Light", "Dark", "Plugin theme"]);
    }

    /// Clicks `name` in the wizard, as a screen reader would.
    pub(super) fn click(ctx: &egui::Context, wizard: &mut Wizard, state: &mut AppState, name: &str) {
        ctx.enable_accesskit();
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 1400.0)));
        let mut frame = |events| {
            let input = egui::RawInput { screen_rect, events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| _ = wizard.show(ui, state));
            out.textures_delta.clear();
            out.platform_output.accesskit_update.unwrap()
        };
        let tree = frame(vec![]);
        let (target_node, _) = tree.nodes.iter().find(|(_, node)| node.label() == Some(name)).expect(name);
        frame(vec![egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::Click,
            target_tree: egui::accesskit::TreeId::ROOT,
            target_node: *target_node,
            data: None,
        })]);
    }

    /// The settings after setup with clicks on `answers` in the Layout step.
    fn set_up(config: &AppConfig, answers: &[&str]) -> AppConfig {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        state.config = config.clone();
        let mut wizard = Wizard::new(&state.config);
        wizard.step = Step::Layout;
        for answer in answers {
            click(&ctx, &mut wizard, &mut state, answer);
        }
        ctx.run_ui(Default::default(), |ui| wizard.finish(ui, &mut state)).textures_delta.clear();
        state.config
    }

    #[test]
    fn calm_turns_off_the_playful_extras_and_nothing_else() {
        let before = AppConfig::default();
        let calm = AppConfig { setup_calm: true, arena_visualizations: false, animate_home: false, ..before.clone() };
        assert_eq!(set_up(&before, &["Calm"]), calm);
        assert_eq!(set_up(&before, &[]), before, "skipping the question changes nothing");
        assert_eq!(set_up(&before, &["Playful"]), before, "Playful is the default");
        assert_eq!(set_up(&calm, &["Playful"]), before, "Playful brings back what Calm turned off");
    }

    #[test]
    fn another_run_of_setup_keeps_what_was_changed_by_hand() {
        let calm = AppConfig { setup_calm: true, animate_home: false, ..Default::default() };
        let playful = AppConfig { arena_visualizations: false, animate_home: false, ..Default::default() };
        for config in [calm, playful] {
            let (same, other) = if config.setup_calm { ("Calm", "Playful") } else { ("Playful", "Calm") };
            assert_eq!(set_up(&config, &[]), config);
            assert_eq!(set_up(&config, &[same]), config);
            assert_eq!(set_up(&config, &[other, same]), config, "the answer is the same in the end");
        }
    }

    #[test]
    fn a_change_of_the_duel_during_setup_stays() {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        let wizard = Wizard::new(&state.config);
        state.config.arena_visualizations = false;
        ctx.run_ui(Default::default(), |ui| wizard.finish(ui, &mut state)).textures_delta.clear();
        assert!(!state.config.arena_visualizations);
    }

    #[test]
    fn settings_from_before_the_question_load_as_playful() {
        let old: AppConfig = serde_json::from_str(r#"{"animateHome":false}"#).unwrap();
        assert!(!old.setup_calm && old.arena_visualizations && !old.animate_home);
        let calm = AppConfig { setup_calm: true, ..old };
        let saved = serde_json::to_string(&calm).unwrap();
        assert_eq!(serde_json::from_str::<AppConfig>(&saved).unwrap(), calm);
    }

    #[test]
    fn the_review_names_the_answer_and_its_effect() {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        let mut wizard = Wizard::new(&state.config);
        let mut shows = |wizard: &mut Wizard, text: &str| {
            wizard.step = Step::Review;
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 1400.0)));
            let mut out = ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| _ = wizard.show(ui, &mut state));
            out.textures_delta.clear();
            out.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(shown) if shown.galley.text() == text))
        };
        assert!(shows(&mut wizard, "Playful · Arena duel on · Home animation on"));
        set_calm(&mut wizard.draft, &mut wizard.other_extras, true);
        assert!(shows(&mut wizard, "Calm · Arena duel off · Home animation off"));
        wizard.draft.animate_home = true;
        assert!(shows(&mut wizard, "Calm · Arena duel off · Home animation on"));
    }

    /// The texts of the preview with `change` applied to the default settings.
    fn preview_texts(change: impl Fn(&mut AppConfig), scene: Scene) -> Vec<String> {
        let (ctx, state) = super::super::tests::test_ctx_and_state();
        let mut draft = state.config.clone();
        (draft.sidebar_show_agents, draft.list_subagents, draft.show_cpu_use) = (false, false, false);
        (draft.show_overview, draft.auto_expand_reasoning) = (false, false);
        change(&mut draft);
        let rect = Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(460.0, preview::HEIGHT));
        let mut out = ctx.run_ui(Default::default(), |ui| {
            preview::show(ui, &state.palette, &state.palette, &draft, scene, rect);
        });
        out.textures_delta.clear();
        let text = |shape: &egui::epaint::ClippedShape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        };
        out.shapes.iter().filter_map(text).collect()
    }

    #[test]
    fn the_preview_shows_what_an_option_adds() {
        let has = |change: fn(&mut AppConfig), scene, text: &str| preview_texts(change, scene).iter().any(|shown| shown == text);
        type Option = (fn(&mut AppConfig), Scene, &'static str);
        let options: [Option; 6] = [
            (|d| d.sidebar_show_agents = true, Scene::Conversation, "Write the switch"),
            (|d| (d.sidebar_show_agents, d.list_subagents) = (true, true), Scene::Conversation, "Check contrast"),
            (|d| d.show_cpu_use = true, Scene::Conversation, "120%"),
            (|d| d.show_overview = true, Scene::Conversation, "Overview"),
            (|d| d.auto_expand_reasoning = true, Scene::Messages, "All colors are in one file, so one switch can change them."),
            (|d| d.density = DensityPreset::Comfortable, Scene::Conversation, "dark-mode"),
        ];
        for (change, scene, text) in options {
            assert!(!has(|_| {}, scene, text), "{text} shows without its option");
            assert!(has(change, scene, text), "{text} does not show");
        }
        assert!(!has(|d| d.list_subagents = true, Scene::Conversation, "Check contrast"), "subagents need agents");
        assert!(has(|d| d.set_alert_mode(AlertMode::NeedsInput), Scene::Messages, "Rate limiting has a question"));
        assert!(!has(|d| d.set_alert_mode(AlertMode::Quiet), Scene::Messages, "Redesign is done"));
    }

    #[test]
    fn the_tour_draws_every_card_and_a_picture_for_it() {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        let mut wizard = Wizard::new_tour(&state.config);
        for feature in Feature::ALL {
            wizard.feature = feature;
            for (width, animate) in [(420.0, false), (1440.0, true)] {
                wizard.draft.animate_interface = animate;
                let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 900.0)));
                let mut out = ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| {
                    assert!(!wizard.show(ui, &mut state));
                });
                out.textures_delta.clear();
                assert!(!out.shapes.is_empty(), "{feature:?} produced no shapes");
            }
        }

        let preview_for = |kind: ThemeKind| -> Vec<String> {
            let mut draft = state.config.clone();
            draft.theme = kind;
            draft.active_plugin_theme = None;
            let pal = Palette::for_theme(kind);
            let rect = Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(480.0, preview::HEIGHT));
            let mut out = ctx.run_ui(Default::default(), |ui| {
                preview::show(ui, &state.palette, &pal, &draft, Scene::Feature(Feature::Themes), rect);
            });
            out.textures_delta.clear();
            out.shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect()
        };
        // Windows XP has the title of the window, which the others leave to their real title bar.
        assert!(preview_for(ThemeKind::WinXp).iter().any(|t| t == "hexu"));
        assert!(!preview_for(ThemeKind::VistaAero).iter().any(|t| t == "hexu"));

        for (feature, needle) in [
            (Feature::SplitPanes, "zsh"),
            (Feature::Orchestration, "Agent graph"),
            (Feature::ComputerUse, "Take over"),
            (Feature::VoiceVibe, "On this computer"),
            (Feature::Observability, "Cost per day"),
            (Feature::Manager, "Terminal"),
        ] {
            let texts = preview_texts(|_| {}, Scene::Feature(feature));
            assert!(
                texts.iter().any(|t| t == needle),
                "{feature:?} preview missing {needle:?}: {texts:?}"
            );
        }
    }

    #[test]
    fn feature_showcase_keyboard_navigation_and_tour_escape() {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        let mut tour = Wizard::new_tour(&state.config);
        assert_eq!(tour.step, Step::Explore);
        assert_eq!(tour.feature, Feature::Themes);

        let send_key = |wizard: &mut Wizard, state: &mut AppState, key: Key| -> bool {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 900.0))),
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            };
            let mut closed = false;
            let mut out = ctx.run_ui(input, |ui| {
                closed = wizard.show(ui, state);
            });
            out.textures_delta.clear();
            closed
        };

        assert!(!send_key(&mut tour, &mut state, Key::ArrowRight));
        assert_eq!(tour.feature, Feature::SplitPanes);
        assert!(!send_key(&mut tour, &mut state, Key::Num7));
        assert_eq!(tour.feature, Feature::Manager);
        assert!(!send_key(&mut tour, &mut state, Key::ArrowRight));
        assert_eq!(tour.feature, Feature::Themes);
        assert!(!send_key(&mut tour, &mut state, Key::ArrowLeft));
        assert_eq!(tour.feature, Feature::Manager);

        // Escape dismisses standalone tour mode without altering config.
        let before = state.config.clone();
        tour.draft.theme = ThemeKind::VistaAero;
        assert!(send_key(&mut tour, &mut state, Key::Escape));
        assert_eq!(state.config, before);

        // Escape does not dismiss the full onboarding wizard while on Explore.
        let mut full = Wizard::new(&state.config);
        full.step = Step::Explore;
        assert!(!send_key(&mut full, &mut state, Key::Escape));

        // Enter is "Done", which keeps the theme.
        let mut tour = Wizard::new_tour(&state.config);
        tour.draft.theme = ThemeKind::VistaAero;
        assert!(send_key(&mut tour, &mut state, Key::Enter));
        assert_eq!(state.config.theme, ThemeKind::VistaAero);
    }

    #[test]
    fn the_tour_offers_the_theme_of_the_window() {
        for own in ThemeKind::ALL {
            let themes = tour_themes(own);
            assert_eq!(themes.iter().filter(|kind| **kind == own).count(), 1, "{own:?}");
            let others = TOUR_THEMES.iter().filter(|kind| themes.contains(kind)).count();
            assert!(others >= TOUR_THEMES.len() - 1, "{own:?} replaces one theme at most");
        }
    }

    #[test]
    fn feature_tour_live_theme_switch_and_quick_launch() {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        state.config.theme = ThemeKind::PaseoDark;
        state.config.builtin_plugin_uis.enabled = true;
        state.config.builtin_plugin_uis.statistics = true;
        state.config.builtin_plugin_uis.agent_graph = true;

        open_tour(&mut state);
        let mut tour = state.setup.take().expect("tour opened");
        assert!(tour.tour_only);
        assert_eq!(tour.step, Step::Explore);

        tour.draft.theme = ThemeKind::LiquidGlass;
        tour.draft.active_plugin_theme = None;
        assert_eq!(state.config.theme, ThemeKind::PaseoDark);

        ctx.run_ui(Default::default(), |ui| {
            tour.finish_tour(ui, &mut state, Some(QuickLaunch::Statistics));
        })
        .textures_delta
        .clear();
        assert_eq!(state.config.theme, ThemeKind::LiquidGlass);
        assert_eq!(state.active_view, ActiveView::Statistics);

        // Full wizard finish opens a queued QuickLaunch when session import is off.
        let mut wizard = Wizard::new(&state.config);
        wizard.draft.theme = ThemeKind::VistaAero;
        wizard.launch_after = Some(QuickLaunch::AgentGraph);
        ctx.run_ui(Default::default(), |ui| wizard.finish(ui, &mut state))
            .textures_delta
            .clear();
        assert_eq!(state.config.theme, ThemeKind::VistaAero);
        assert_eq!(state.active_view, ActiveView::AgentGraph);
    }

    #[test]
    fn feature_tour_voice_dictation_shows_shortcuts_examples_and_opens_settings() {
        use crate::keybindings::{KeyChord, ShortcutAction};

        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        state.config.settings_level = SettingsLevel::Simple;
        let mut tour = Wizard::new_tour(&state.config);
        tour.feature = Feature::VoiceVibe;
        let default_toggle = ShortcutAction::ToggleDictation.default_binding().display_label();

        let render = |tour: &mut Wizard, state: &mut AppState, width: f32, height: f32, animate: bool| -> Vec<String> {
            tour.draft.animate_interface = animate;
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height)));
            let mut out = ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| {
                assert!(!tour.show(ui, state));
            });
            out.textures_delta.clear();
            let mut texts = Vec::new();
            for clipped in &out.shapes {
                if let egui::Shape::Text(text) = &clipped.shape {
                    // Text inside the tour panel must stay within the screen width.
                    assert!(
                        text.visual_bounding_rect().right() <= width + 1.0,
                        "text clipped past {width}px: {:?}",
                        text.galley.text()
                    );
                    texts.push(text.galley.text().to_owned());
                }
            }
            texts
        };

        // Typical narrow laptop height renders and wraps without panics or horizontal clipping.
        let _ = render(&mut tour, &mut state, 420.0, 900.0, false);

        for (width, height, animate) in [(420.0, 2000.0, false), (1440.0, 1400.0, true)] {
            let texts = render(&mut tour, &mut state, width, height, animate);
            let joined = texts.join("\n");
            for expected in [
                "Hold Space",
                "Ctrl+Space",
                default_toggle.as_str(),
                "Esc",
                "Review before sending",
                "Voice settings",
                "Open Vibe Mode",
                "Try saying",
                "Show me which agents are waiting on input",
                "Turn on Vibe Mode",
                "Check CPU and memory usage",
                "Open Settings",
                "Explain why this test is flaky and fix it",
                "Review the diff and check for edge cases",
            ] {
                assert!(
                    joined.contains(expected),
                    "width={width} animate={animate} missing {expected:?} in:\n{joined}"
                );
            }
        }

        // Custom and cleared ToggleDictation bindings stay accurate without empty parens.
        tour.draft.keybindings.set_binding(ShortcutAction::ToggleDictation, KeyChord::parse("Alt+9").unwrap());
        let rebound = render(&mut tour, &mut state, 1440.0, 1400.0, false).join("\n");
        assert!(rebound.contains("Alt+9"));

        tour.draft.keybindings.set_binding(ShortcutAction::ToggleDictation, KeyChord::parse("").unwrap());
        let cleared = render(&mut tour, &mut state, 1440.0, 1400.0, false).join("\n");
        assert!(!cleared.contains("Alt+9"));
        assert!(!cleared.contains("()"));
        assert!(cleared.contains("Mic button"));

        // Clicking Voice settings finishes the tour, keeps theme choice, and opens Settings -> Voice.
        tour.draft.theme = ThemeKind::LiquidGlass;
        tour.draft.active_plugin_theme = None;
        ctx.run_ui(Default::default(), |ui| {
            open_voice_settings_from_tour(&tour, ui, &mut state);
        })
        .textures_delta
        .clear();
        assert_eq!(state.config.theme, ThemeKind::LiquidGlass);
        assert_eq!(state.active_view, ActiveView::Settings);
        assert!(state.config.settings_level >= SettingsLevel::Standard);
    }

    #[test]
    fn onboarding_preset_step_applies_switches_and_renders_cleanly() {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        let mut wizard = Wizard::new(&state.config);
        wizard.step = Step::Features;

        // Focused hides power tools and telemetry while keeping core Tasks visible.
        wizard.select_preset(OnboardingPreset::Focused);
        assert!(wizard.preset_changed);
        assert_eq!(wizard.draft.onboarding_preset, OnboardingPreset::Focused);
        assert_eq!(wizard.draft.settings_level, SettingsLevel::Simple);
        assert!(!wizard.draft.show_cpu_use);
        assert!(!wizard.draft.show_fps_hud);
        assert!(wizard.draft.timeline_tasks.use_kanban_board());
        assert_eq!(wizard.draft.plugin_ui_mode("hive"), crate::config::PluginUiMode::Off);
        assert_eq!(wizard.draft.plugin_ui_mode("hexu-ui-agent-arena"), crate::config::PluginUiMode::Off);
        assert_eq!(wizard.draft.plugin_ui_mode("hexu-ui-resources"), crate::config::PluginUiMode::Off);
        assert_eq!(wizard.draft.plugin_ui_mode("paseo-visual-ask"), crate::config::PluginUiMode::Off);

        // Switching Focused -> Everything restores every tool and telemetry flag.
        wizard.select_preset(OnboardingPreset::Everything);
        assert_eq!(wizard.draft.settings_level, SettingsLevel::Expert);
        assert!(wizard.draft.show_cpu_use);
        assert!(wizard.draft.show_fps_hud);
        for (id, _) in OnboardingPreset::Everything.builtin_tool_states() {
            assert_eq!(wizard.draft.plugin_ui_mode(id), crate::config::PluginUiMode::BuiltIn, "{id}");
        }

        // Switching Everything -> Focused hides advanced tools cleanly again.
        wizard.select_preset(OnboardingPreset::Focused);
        ctx.run_ui(Default::default(), |ui| wizard.finish(ui, &mut state))
            .textures_delta
            .clear();
        assert_eq!(state.config.onboarding_preset, OnboardingPreset::Focused);
        assert!(!state.frame_stats.show_hud);
        assert_eq!(state.config.plugin_ui_mode("hexu-ui-agent-graph"), crate::config::PluginUiMode::Off);
        assert_eq!(state.config.plugin_ui_mode("paseo-yolo"), crate::config::PluginUiMode::Off);

        // Renders cleanly on narrow and wide screens, plus Review summary shows the chosen persona.
        for (step, width, needle) in [
            (Step::Features, 420.0, "How do you use AI?"),
            (Step::Features, 420.0, "Just getting started"),
            (Step::Features, 900.0, "Daily builder"),
            (Step::Features, 1440.0, "Orchestrating a fleet"),
            (Step::Features, 1440.0, "Daredevil"),
            (Step::Features, 1440.0, "YOLO auto-approval stays off"),
            (Step::Features, 1440.0, "Settings → Plugins"),
            (Step::Review, 420.0, "Workflow"),
            (Step::Review, 1440.0, "Just getting started · CPU off · FPS HUD off"),
        ] {
            wizard.step = step;
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 1100.0)));
            let mut out = ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| {
                assert!(!wizard.show(ui, &mut state));
            });
            out.textures_delta.clear();
            let mut texts = Vec::new();
            for clipped in &out.shapes {
                if let egui::Shape::Text(text) = &clipped.shape {
                    assert!(
                        text.visual_bounding_rect().right() <= width + 1.0,
                        "step={step:?} width={width} clipped {:?}",
                        text.galley.text()
                    );
                    texts.push(text.galley.text().to_owned());
                }
            }
            let joined = texts.join("\n");
            assert!(joined.contains(needle), "step={step:?} width={width} missing {needle:?}");
        }
    }

    #[test]
    fn onboarding_preset_rerun_preserves_manual_tool_overrides() {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        state.config.apply_onboarding_preset(OnboardingPreset::Focused);
        // User manually enables Schedules and Statistics after initial onboarding.
        state.config.set_plugin_ui_mode("hexu-ui-schedules", crate::config::PluginUiMode::BuiltIn);
        state.config.set_plugin_ui_mode("paseo-statistics", crate::config::PluginUiMode::BuiltIn);
        state.config.show_fps_hud = true;

        let mut wizard = Wizard::new(&state.config);
        wizard.step = Step::Features;
        // User reviews without clicking a preset card and finishes.
        assert!(!wizard.preset_changed);
        ctx.run_ui(Default::default(), |ui| wizard.finish(ui, &mut state))
            .textures_delta
            .clear();

        assert_eq!(state.config.onboarding_preset, OnboardingPreset::Focused);
        assert_eq!(state.config.plugin_ui_mode("hexu-ui-schedules"), crate::config::PluginUiMode::BuiltIn);
        assert_eq!(state.config.plugin_ui_mode("paseo-statistics"), crate::config::PluginUiMode::BuiltIn);
        assert_eq!(state.config.plugin_ui_mode("hive"), crate::config::PluginUiMode::Off);
        assert!(state.config.show_fps_hud);
    }

    #[test]
    fn onboarding_preset_keyboard_navigation_and_preview_updates() {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        let mut wizard = Wizard::new(&state.config);
        wizard.step = Step::Features;
        assert_eq!(wizard.draft.onboarding_preset, OnboardingPreset::Standard);

        let send_key = |wizard: &mut Wizard, state: &mut AppState, key: Key| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 900.0))),
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                assert!(!wizard.show(ui, state));
            });
            out.textures_delta.clear();
        };

        send_key(&mut wizard, &mut state, Key::Num1);
        assert_eq!(wizard.draft.onboarding_preset, OnboardingPreset::Focused);
        assert!(wizard.preset_changed);
        send_key(&mut wizard, &mut state, Key::ArrowDown);
        assert_eq!(wizard.draft.onboarding_preset, OnboardingPreset::Standard);
        send_key(&mut wizard, &mut state, Key::ArrowRight);
        assert_eq!(wizard.draft.onboarding_preset, OnboardingPreset::Everything);
        send_key(&mut wizard, &mut state, Key::ArrowDown);
        assert_eq!(wizard.draft.onboarding_preset, OnboardingPreset::Daredevil);
        assert_eq!(
            super::super::settings::enabled_experimental_count(&wizard.draft),
            4,
            "Daredevil must enable every registered experimental feature"
        );
        send_key(&mut wizard, &mut state, Key::ArrowDown);
        assert_eq!(wizard.draft.onboarding_preset, OnboardingPreset::Focused);
        assert_eq!(super::super::settings::enabled_experimental_count(&wizard.draft), 0);

        // Finishing on Daredevil enables all experimental features and never arms YOLO mode.
        send_key(&mut wizard, &mut state, Key::Num4);
        assert_eq!(wizard.draft.onboarding_preset, OnboardingPreset::Daredevil);
        ctx.run_ui(Default::default(), |ui| wizard.finish(ui, &mut state))
            .textures_delta
            .clear();
        assert_eq!(state.config.settings_level, SettingsLevel::Experimental);
        assert_eq!(super::super::settings::enabled_experimental_count(&state.config), 4);
        assert!(!state.yolo_mode, "Daredevil must never silently arm YOLO mode");

        let daredevil_preview = preview_texts(|d| d.apply_onboarding_preset(OnboardingPreset::Daredevil), Scene::Presets);
        assert!(daredevil_preview.iter().any(|t| t == "EXP"));
        assert!(daredevil_preview.iter().any(|t| t == "FPS"));
        assert!(daredevil_preview.iter().any(|t| t == "CPU"));

        let focused_preview = preview_texts(|d| d.apply_onboarding_preset(OnboardingPreset::Focused), Scene::Presets);
        assert!(focused_preview.iter().any(|t| t == "Tasks"));
        assert!(focused_preview.iter().any(|t| t == "1 shown"));
        assert!(!focused_preview.iter().any(|t| t == "Hive"));
        assert!(!focused_preview.iter().any(|t| t == "CPU"));
        assert!(!focused_preview.iter().any(|t| t == "FPS"));

        let std_preview = preview_texts(|d| d.apply_onboarding_preset(OnboardingPreset::Standard), Scene::Presets);
        assert!(std_preview.iter().any(|t| t == "Schedules"));
        assert!(std_preview.iter().any(|t| t == "Resources"));
        assert!(std_preview.iter().any(|t| t == "CPU"));
        assert!(!std_preview.iter().any(|t| t == "FPS"));
        assert!(!std_preview.iter().any(|t| t == "YOLO mode"));

        let all_preview = preview_texts(|d| d.apply_onboarding_preset(OnboardingPreset::Everything), Scene::Presets);
        assert!(all_preview.iter().any(|t| t == "17 shown"));
        assert!(all_preview.iter().any(|t| t == "Hive"));
        assert!(all_preview.iter().any(|t| t == "CPU"));
        assert!(all_preview.iter().any(|t| t == "FPS"));
    }
}
