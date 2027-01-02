//! A small window that shows what the choices of the setup wizard do, while they are made.

use crate::config::{AlertMode, AppConfig, DensityPreset};
use crate::icons::Icon;
use crate::keybindings::{KeybindingsConfig, ShortcutAction};
use crate::protocol::AgentStatus;
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::widgets::{
    cached_no_wrap_galley, paint_icon_at, paint_selection, paint_spinner, paint_status_indicator,
    paint_win2k_icon, truncated_galley,
};
use crate::ui::{composer_light, glass, home};
use crate::macos9;
use crate::win2k::{self, Edge, Glyph, Win2kIcon};
use crate::winxp;
use crate::{flow, motion};
use egui::emath::GuiRounding as _;
use egui::{Align2, Color32, CornerRadius, Id, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;
use std::borrow::Cow;

/// The size of the preview against the window.
const SCALE: f32 = 0.76;
const TEXT: f32 = 10.5;
const RADIUS: u8 = 10;
/// The height of the part that shows, without the scale of the interface font: beside the options, and
/// above them where it takes room from them.
pub(super) const HEIGHT: f32 = 316.0;
pub(super) const HEIGHT_ABOVE: f32 = 260.0;

pub(super) const MANAGER_DICTATION_EXAMPLES: [&str; 4] = [
    "Show me which agents are waiting on input",
    "Turn on Vibe Mode",
    "Check CPU and memory usage",
    "Open Settings",
];

pub(super) const CHAT_DICTATION_EXAMPLES: [&str; 2] = [
    "Explain why this test is flaky and fix it",
    "Review the diff and check for edge cases",
];

pub(super) fn voice_toggle_key(keys: &KeybindingsConfig) -> Option<String> {
    Some(keys.display_for(ShortcutAction::ToggleDictation)).filter(|key| !key.is_empty())
}

pub(super) fn voice_vibe_notes(keys: &KeybindingsConfig) -> Vec<Cow<'static, str>> {
    let vibe = Some(keys.display_for(ShortcutAction::VibeMode)).filter(|key| !key.is_empty());
    vec![
        "Models on this computer keep your voice here".into(),
        match vibe {
            Some(key) => format!("Vibe Mode ({key}) shows your agents as grooves of a record and plays their work"),
            None => "Vibe Mode shows your agents as grooves of a record and plays their work".to_owned(),
        }
        .into(),
    ]
}

/// The cards of the tour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(super) enum Feature {
    #[default]
    Themes,
    SplitPanes,
    Orchestration,
    ComputerUse,
    VoiceVibe,
    Observability,
    Manager,
}

impl Feature {
    pub(super) const ALL: [Self; 7] = [
        Self::Themes,
        Self::SplitPanes,
        Self::Orchestration,
        Self::ComputerUse,
        Self::VoiceVibe,
        Self::Observability,
        Self::Manager,
    ];

    pub(super) const fn index(self) -> usize {
        match self {
            Self::Themes => 0,
            Self::SplitPanes => 1,
            Self::Orchestration => 2,
            Self::ComputerUse => 3,
            Self::VoiceVibe => 4,
            Self::Observability => 5,
            Self::Manager => 6,
        }
    }

    pub(super) const fn step(self, delta: isize) -> Self {
        let count = Self::ALL.len() as isize;
        let next = (self.index() as isize + delta).rem_euclid(count) as usize;
        Self::ALL[next]
    }

    pub(super) const fn icon(self) -> Icon {
        match self {
            Self::Themes => Icon::Palette,
            Self::SplitPanes => Icon::Columns2,
            Self::Orchestration => Icon::Waypoints,
            Self::ComputerUse => Icon::Monitor,
            Self::VoiceVibe => Icon::MicVocal,
            Self::Observability => Icon::Gauge,
            Self::Manager => Icon::Sparkles,
        }
    }

    pub(super) const fn title(self) -> &'static str {
        match self {
            Self::Themes => "Themes",
            Self::SplitPanes => "Split panes",
            Self::Orchestration => "Several agents",
            Self::ComputerUse => "Computer Use and Sortie VMs",
            Self::VoiceVibe => "Dictation and Vibe Mode",
            Self::Observability => "Resources and statistics",
            Self::Manager => "Manager",
        }
    }

    pub(super) const fn subtitle(self) -> &'static str {
        match self {
            Self::Themes => "Glass, classic Windows, light and dark",
            Self::SplitPanes => "Agents, terminals and web pages side by side",
            Self::Orchestration => "Agent graph, Hive, Agent Arena and board",
            Self::ComputerUse => "A desktop or a cloud VM for your agents",
            Self::VoiceVibe => "Speak your prompts and watch agents play",
            Self::Observability => "What agents use and what they cost",
            Self::Manager => "Runs the app for you when you ask",
        }
    }

    pub(super) fn description(self, keys: &KeybindingsConfig) -> Cow<'static, str> {
        Cow::Borrowed(match self {
            Self::Themes => "Each theme changes the whole window, title bar included. The preview shows the one you pick.",
            Self::SplitPanes => "Conversations, terminals, the browser and Computer Use can share the window in any layout.",
            Self::Orchestration => "Split a large task among agents, compare their answers and follow what they tell each other.",
            Self::ComputerUse => "Agents can click and type in a desktop of their own or in a Sortie cloud VM while you watch.",
            Self::VoiceVibe => match keys.display_for(ShortcutAction::ToggleDictation).as_str() {
                "" => "Speak directly to an agent or Manager, or press the microphone to insert text for editing.",
                key => return format!("Speak directly to an agent or Manager, or press {key} or the microphone to insert text for editing.").into(),
            },
            Self::Observability => "Two pages under Tools show the load on this computer and the use of your accounts.",
            Self::Manager => "A chat at the top of the sidebar that knows the app and remembers what you prefer.",
        })
    }

    /// Points under the description, with the keys as the user set them.
    pub(super) fn highlights(self, keys: &KeybindingsConfig) -> Vec<Cow<'static, str>> {
        let key = |action| Some(keys.display_for(action)).filter(|key| !key.is_empty());
        match self {
            // Its card has the themes themselves.
            Self::Themes => Vec::new(),
            Self::SplitPanes => vec![
                match (key(ShortcutAction::SplitRight), key(ShortcutAction::SplitDown)) {
                    (Some(right), Some(down)) => format!("Drag a tab to an edge, or split with {right} and {down}").into(),
                    _ => "Drag a tab to an edge, or split from its menu".into(),
                },
                match key(ShortcutAction::ToggleBroadcast) {
                    Some(key) => format!("{key} sends one message to the agents of all panes").into(),
                    None => "Multi-send gives one message to the agents of all panes".into(),
                },
            ],
            Self::Orchestration => vec![
                "Hive splits work across agents and combines the reviewed results".into(),
                "In the arena two agents answer the same question and a third is the judge".into(),
                "The agent graph shows who works on what".into(),
            ],
            Self::ComputerUse => vec![
                "Watch the screen in a pane beside the conversation".into(),
                "Take over the mouse and keyboard at any time, then hand them back".into(),
            ],
            Self::VoiceVibe => {
                let manager = crate::ui::manager_dictation::shortcut_label();
                let mut points = vec![
                    Cow::Borrowed("Hold Space in a normal chat with an empty draft to speak and release to send directly without pressing Enter"),
                    format!("{manager} from anywhere, including Vibe Mode, to talk to Manager with current UI context attached; release to send automatically").into(),
                    match voice_toggle_key(keys) {
                        Some(key) => format!("{key} in a normal chat toggles dictation to insert text into the message box for editing before pressing Enter"),
                        None => "Press the microphone button in a normal chat to insert text into the message box for editing before pressing Enter".to_owned(),
                    }
                    .into(),
                    Cow::Borrowed("Esc cancels anytime before sending; Settings → Voice → Review before sending lets you inspect before auto-sending"),
                ];
                points.extend(voice_vibe_notes(keys));
                points
            }
            Self::Observability => vec![
                "Resources has the CPU, memory, disk and network use of each agent".into(),
                "Statistics counts tokens and cost from the transcripts on this computer".into(),
            ],
            Self::Manager => vec![
                "Ask for a setting, a past conversation or a plugin, and it goes there".into(),
                format!("Press {} anywhere to speak to it", crate::ui::manager_dictation::shortcut_label()).into(),
                "Shift-click it to open it beside your conversation".into(),
            ],
        }
    }
}

/// The part of the window that the choices of a step are about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Scene {
    /// Sidebar tool density and telemetry preview for onboarding feature presets.
    Presets,
    Conversation,
    /// The new conversation screen, with its animation.
    Home,
    /// A conversation, with what happens when the agent is done or asks.
    Messages,
    /// What a card of the tour is about.
    Feature(Feature),
}

/// The parts that come and go, from 0 to 1.
struct Parts {
    agents: f32,
    subagents: f32,
    cpu: f32,
    overview: f32,
    reasoning: f32,
}

impl Parts {
    fn of(d: &AppConfig, scene: Scene) -> Self {
        let part = |name: &str, on| flow::presence(Id::unique("setup_preview").with(name), on);
        Self {
            agents: part("agents", d.sidebar_show_agents),
            subagents: part("subagents", d.sidebar_show_agents && d.list_subagents),
            cpu: part("cpu", d.show_cpu_use),
            overview: part("overview", d.show_overview && scene != Scene::Home),
            reasoning: part("reasoning", d.auto_expand_reasoning),
        }
    }
}

/// `height` of the window in the preview. It glides when it changes.
fn scaled(name: &str, height: f32) -> f32 {
    flow::toward(Id::unique("setup_preview").with(name), ui_row(height * SCALE), 0.1)
}

/// The 17 built-in sidebar tools shown in the onboarding preset density preview.
const PREVIEW_SIDEBAR_TOOLS: [(&str, &str); 17] = [
    ("tasks", "Tasks"),
    ("hexu-ui-schedules", "Schedules"),
    ("hexu-ui-skills", "Skills"),
    ("subscriptions", "Subscriptions"),
    ("alias", "Aliases"),
    ("hexu-ui-resources", "Resources"),
    ("paseo-statistics", "Statistics"),
    ("hexu-ui-agent-graph", "Agent graph"),
    ("hexu-ui-agent-arena", "Agent Arena"),
    ("hive", "Hive"),
    ("hexu-ui-map", "Map"),
    ("hexu-ui-sweep", "Sweep"),
    ("cleanup", "Cleanup"),
    ("yolo", "YOLO mode"),
    ("hexu-ui-import-sessions", "Import"),
    ("hexu-ui-bug-reports", "Bug reports"),
    ("visual-ask", "Visual Ask"),
];

fn preview_tool_counts(d: &AppConfig) -> (usize, usize) {
    let shown = PREVIEW_SIDEBAR_TOOLS
        .iter()
        .filter(|(id, _)| *id == "tasks" || d.builtin_plugin_uis.uses_builtin_for(id))
        .count();
    (shown, PREVIEW_SIDEBAR_TOOLS.len() - shown)
}

/// What a screen reader says of the preview.
fn description(d: &AppConfig, scene: Scene) -> String {
    if scene == Scene::Presets {
        let (shown, hidden) = preview_tool_counts(d);
        let mut parts = vec![
            format!("{} workflow", d.onboarding_preset.label()),
            format!("{shown} tools shown"),
            format!("{hidden} hidden"),
        ];
        if d.show_cpu_use {
            parts.push("CPU activity".to_owned());
        }
        if d.show_fps_hud {
            parts.push("FPS HUD".to_owned());
        }
        if d.onboarding_preset.enables_experimental() {
            parts.push("experimental features".to_owned());
        }
        return format!("Preview of the sidebar with {}", parts.join(", "));
    }
    if let Scene::Feature(feature) = scene {
        return match feature {
            Feature::Themes => {
                let name = d.active_plugin_theme.as_deref().unwrap_or(d.theme.name());
                format!("Preview of the window in the theme {name}")
            }
            other => format!("Picture of {}: {}", other.title(), other.subtitle()),
        };
    }
    let mut parts = vec![format!("{} rows", d.density.label().to_lowercase())];
    for (on, name) in [
        (d.sidebar_show_agents, "agents"),
        (d.sidebar_show_agents && d.list_subagents, "subagents"),
        (d.show_cpu_use, "CPU activity"),
        (d.show_overview && scene != Scene::Home, "overview"),
        (scene == Scene::Messages && d.auto_expand_reasoning, "reasoning"),
    ] {
        if on {
            parts.push(name.to_owned());
        }
    }
    format!("Preview of the window with {}", parts.join(", "))
}

/// Paints the window of `d` into `rect`. `p` are the colors of the theme it chose, `outer` those of
/// the wizard around it.
pub(super) fn show(ui: &mut Ui, outer: &Palette, p: &Palette, d: &AppConfig, scene: Scene, rect: Rect) {
    let resp = ui.interact(rect, Id::unique("setup_preview"), Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, description(d, scene)));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let radius = if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        4
    } else {
        RADIUS
    };
    let shadow = egui::Shadow { offset: [0, 6], blur: 24, spread: 0, color: Color32::from_black_alpha(if outer.dark { 90 } else { 34 }) };
    ui.painter().add(shadow.as_shape(rect, CornerRadius::same(radius)));
    if let Some(material) = p.glass {
        glass::paint_preview_aurora(ui.painter(), rect, CornerRadius::same(radius), material);
    } else {
        ui.painter().rect_filled(rect, radius, p.surface_sidebar);
    }
    let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    inside.set_clip_rect(rect.shrink(1.0).intersect(ui.clip_rect()));
    paint(&mut inside, p, d, scene, rect);
    ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, outer.border_accent), StrokeKind::Inside);
}

/// The title bar that a classic theme draws for the `window`. Returns where it ends.
fn paint_titlebar(painter: &Painter, p: &Palette, window: Rect) -> f32 {
    let bar = window.with_max_y(window.top() + ui_row(18.0));
    if p.macos9 {
        macos9::preview_bar(painter, bar);
        return bar.bottom();
    }
    if !(p.win2k || p.winxp) {
        return window.top();
    }
    let bar = if p.win2k { bar.translate(Vec2::new(0.0, 3.0)).shrink2(Vec2::new(3.0, 0.0)) } else { bar };
    let left = bar.left() + 9.0;
    let right = paint_windows_bar(painter, p, bar);
    text(painter, left, bar.center().y, (right - left - 5.0).max(20.0), "hexu", Weight::Bold, Color32::WHITE);
    bar.bottom()
}

/// Paints the title bar of Windows 2000 or XP without its title. Returns the left edge of its buttons.
pub(in crate::ui) fn paint_windows_bar(painter: &Painter, p: &Palette, bar: Rect) -> f32 {
    if p.win2k {
        win2k::paint_caption(painter, bar, win2k::CAPTION);
        let size = Vec2::new(bar.height() - 3.0, bar.height() - 5.0);
        let mut at = Pos2::new(bar.right() - 2.0 - size.x, (bar.center().y - size.y * 0.5).round());
        for (glyph, step) in [(Glyph::Cross, size.x + 2.0), (Glyph::Maximize, size.x), (Glyph::Minimize, 0.0)] {
            let button = Rect::from_min_size(at, size);
            win2k::paint_bevel(painter, button, win2k::FACE, Edge::Raised);
            win2k::paint_glyph(painter, glyph, button.center(), Color32::BLACK);
            at.x -= step;
        }
        return at.x;
    }
    winxp::paint_titlebar(painter, bar, true, true);
    let size = Vec2::splat(bar.height() - 7.0);
    let mut at = Pos2::new(bar.right() - 5.0 - size.x, (bar.center().y - size.y * 0.5).round());
    for (kind, step) in [
        (winxp::CaptionKind::Close, size.x + 2.0),
        (winxp::CaptionKind::Maximize, size.x + 2.0),
        (winxp::CaptionKind::Minimize, 0.0),
    ] {
        winxp::paint_caption_button(painter, Rect::from_min_size(at, size), kind, true, false, false, false);
        at.x -= step;
    }
    at.x
}

fn paint(ui: &mut Ui, p: &Palette, d: &AppConfig, scene: Scene, rect: Rect) {
    match scene {
        Scene::Presets => return paint_presets(ui, p, d, rect),
        Scene::Feature(Feature::Themes) | Scene::Conversation | Scene::Home | Scene::Messages => {}
        Scene::Feature(feature) => return paint_feature(ui, p, d, feature, rect),
    }
    let parts = Parts::of(d, scene);
    let is_home = scene == Scene::Home;
    let painter = &ui.painter().clone();
    let is_classic = p.classic_controls();
    let rect = rect.with_min_y(paint_titlebar(painter, p, rect));
    let bar = ui_row(26.0);
    let side = (rect.width() * 0.35).clamp(172.0, 184.0).min(rect.width() * 0.4).round();
    let split = rect.left() + side;
    paint_sidebar(painter, p, d, &parts, !is_home, rect.with_max_x(split));

    let room = (rect.width() * 0.26).clamp(104.0, 142.0).round();
    let overview = (room * parts.overview).round_to_pixels(ui.pixels_per_point());
    let main = Rect::from_min_max(Pos2::new(split, rect.top() + bar), rect.max - Vec2::splat(6.0));
    let main = main.with_max_x(main.right() - overview);
    let middle = rect.top() + bar * 0.5 + 1.0;
    let name = if is_home { "New conversation" } else { "Dark mode" };
    let behind = painter.add(egui::Shape::Noop);
    let width = text(painter, split + 7.0, middle, main.width() - 14.0, name, Weight::Medium, p.foreground);
    let tab = Rect::from_center_size(Pos2::new(split + 7.0 + width * 0.5, middle), Vec2::new(width + 14.0, ui_row(18.0)));
    if is_classic {
        let tab = tab.with_max_y(main.top());
        if p.winxp {
            winxp::paint_tab(painter, tab, true, false, winxp::WINDOW);
        } else if p.macos9 {
            macos9::tab(painter, tab, true, false);
        } else {
            win2k::paint_tab(painter, tab, true);
        }
        text(painter, split + 7.0, middle, main.width() - 14.0, name, Weight::Medium, p.foreground);
    } else {
        painter.set(behind, egui::Shape::rect_filled(tab.round_to_pixels(ui.pixels_per_point()), 4, p.surface3));
    }
    // The classic themes put the message box below the conversation instead of inside it.
    let below = if is_classic { 0.0 } else { 10.0 };
    let composer = Rect::from_min_max(
        Pos2::new(main.left() + 10.0, main.bottom() - below - ui_row(42.0)),
        main.max - Vec2::new(10.0, below),
    );
    let page = if is_classic { main.with_max_y(composer.top() - 5.0) } else { main };
    if !(is_classic && is_home) {
        paint_panel(painter, p, page);
    }
    let above = Rect::from_min_max(main.min + Vec2::new(10.0, 10.0), Pos2::new(composer.right(), page.bottom().min(composer.top()) - 6.0));
    if is_home {
        let mut area = ui.new_child(egui::UiBuilder::new().max_rect(main));
        let sky = main.with_max_y(composer.top() - 2.0);
        area.set_clip_rect(sky.shrink(1.0).intersect(ui.clip_rect()));
        let animate = motion::is_on() && d.animate_interface && d.animate_home && d.animation_effects.ambient_motion;
        home::show_hero(&area, p, sky, sky.center(), animate);
    } else {
        paint_conversation(painter, p, d, &parts, above);
    }
    paint_composer(painter, p, d, scene, composer);
    if parts.overview > 0.0 {
        let area = Rect::from_min_size(Pos2::new(main.right() + 6.0, main.top()), Vec2::new(room - 6.0, main.height()));
        paint_overview(&faded(painter, parts.overview), p, area);
    }
    if scene == Scene::Messages {
        paint_alert(painter, p, d, main.with_max_x(rect.right() - 6.0).with_max_y(composer.top()));
    }
}

/// `painter` for something of which only the share `part` shows.
fn faded(painter: &Painter, part: f32) -> Painter {
    let mut faded = painter.clone();
    faded.multiply_opacity(part);
    faded
}

fn icon(painter: &Painter, icon: Icon, center: Pos2, size: f32, color: Color32) {
    paint_icon_at(painter.ctx(), painter, icon, center, size, color);
}

/// Half the width of an icon before a name. Those of Windows 2000 are never smaller than 16 pt.
const fn half_icon(p: &Palette) -> f32 {
    if p.win2k { 8.0 } else { 5.0 }
}

/// An icon that starts at `left`. Returns where the name beside it starts.
fn leading_icon(painter: &Painter, p: &Palette, mark: Icon, left: f32, cy: f32) -> f32 {
    icon(painter, mark, Pos2::new(left + half_icon(p), cy), 10.0, p.foreground_muted);
    left + half_icon(p) * 2.0 + 5.0
}

fn spinner(painter: &Painter, center: Pos2, p: &Palette) {
    let time = painter.ctx().input(|i| i.time);
    paint_spinner(painter, center, 3.75, p.dot_running, time);
}

fn text(painter: &Painter, x: f32, cy: f32, room: f32, text: &str, weight: Weight, color: Color32) -> f32 {
    let galley = truncated_galley(painter, text, ui_font(weight, TEXT), color, room.max(1.0));
    let size = galley.size();
    painter.galley(top_left(painter, x, cy, size.y), galley, color);
    size.x
}

/// Where text `height` tall starts that is centred on `cy`. Rows of the window put it on a baseline
/// that is too low for text this small.
fn top_left(painter: &Painter, x: f32, cy: f32, height: f32) -> Pos2 {
    Pos2::new(x, (cy - height * 0.5).round_to_pixels(painter.pixels_per_point()))
}

/// Text that wraps at `width`. Returns its height.
fn wrapped(painter: &Painter, at: Pos2, width: f32, text: &str, color: Color32) -> f32 {
    let galley = painter.layout(text.to_owned(), ui_font(Weight::Regular, TEXT), color, width);
    let height = galley.size().y;
    painter.galley(at.round_to_pixels(painter.pixels_per_point()), galley, color);
    height
}

fn text_right(painter: &Painter, right: f32, cy: f32, text: &str, color: Color32) -> f32 {
    let galley = cached_no_wrap_galley(painter, text, ui_font(Weight::Regular, TEXT), color);
    let size = galley.size();
    painter.galley(top_left(painter, right - size.x, cy, size.y), galley, color);
    right - size.x
}

#[derive(Clone, Copy)]
enum Mark {
    Project(&'static str, Color32),
    Working,
    /// One that does not work.
    Agent(AgentStatus),
}

struct Row {
    /// How much of it shows.
    part: f32,
    level: f32,
    mark: Mark,
    name: &'static str,
    detail: &'static str,
    age: &'static str,
    cpu: Option<&'static str>,
    selected: bool,
}

fn paint_sidebar(painter: &Painter, p: &Palette, d: &AppConfig, parts: &Parts, selected: bool, area: Rect) {
    let [purple, red] = ["acme-web", "api"].map(crate::theme::identity_color);
    let left = area.left() + 11.0;
    let right = area.right() - 9.0;
    let mut y = area.top() + ui_row(26.0) * 0.5 + 1.0;
    painter.rect_filled(Rect::from_center_size(Pos2::new(left + 5.0, y), Vec2::splat(11.0)), 3, purple);
    painter.text(Pos2::new(left + 5.0, y), Align2::CENTER_CENTER, "A", ui_font(Weight::SemiBold, 7.5), Color32::WHITE);
    text(painter, left + 14.0, y, (right - 16.0 - (left + 14.0)).max(24.0), "Dark mode", Weight::SemiBold, p.foreground);
    icon(painter, Icon::Search, Pos2::new(right - 5.0, y), 10.0, p.foreground_muted);
    y = area.top() + ui_row(28.0);
    let nav = scaled("nav", d.density.sidebar_nav_row_height());
    for (name, count) in [("Inbox", "2"), ("Working", "1")] {
        let cy = y + nav * 0.5;
        icon(painter, Icon::ChevronRight, Pos2::new(left + 5.0, cy), 9.0, p.foreground_muted);
        text(painter, left + 16.0, cy, 80.0, name, Weight::Regular, p.foreground_muted);
        text_right(painter, right, cy, count, p.foreground_muted);
        y += nav;
    }
    y += scaled("section", d.density.sidebar_section_gap() + 6.0);

    let row = |part, level, mark, name, detail, age| Row { part, level, mark, name, detail, age, cpu: None, selected: false };
    let rows = [
        Row { cpu: Some("120%"), ..row(1.0, 0.0, Mark::Project("A", purple), "acme-web", "2 workspaces", "2") },
        Row { cpu: Some("120%"), selected, ..row(1.0, 1.0, Mark::Working, "Dark mode", "dark-mode", "now") },
        row(parts.agents, 2.0, Mark::Working, "Write the switch", "Working", "now"),
        row(parts.subagents, 3.0, Mark::Working, "Check contrast", "Subagent", "now"),
        row(parts.agents, 2.0, Mark::Agent(AgentStatus::Unread), "Pick the colors", "Done", "4m"),
        row(1.0, 1.0, Mark::Agent(AgentStatus::Unread), "Redesign", "redesign", "1m"),
        row(1.0, 0.0, Mark::Project("A", red), "api", "2 workspaces", "2"),
        row(1.0, 1.0, Mark::Agent(AgentStatus::NeedsInput), "Rate limiting", "limits", "2m"),
        row(parts.agents, 2.0, Mark::Agent(AgentStatus::NeedsInput), "Find the limit", "Asks a question", "2m"),
        row(1.0, 1.0, Mark::Agent(AgentStatus::Idle), "Clean up logs", "logs", "3d"),
    ];
    if p.win2k {
        let tree = Rect::from_min_max(Pos2::new(area.left() + 5.0, y - 3.0), area.max - Vec2::new(5.0, 6.0));
        win2k::paint_bevel(painter, tree, win2k::WINDOW, Edge::Sunken);
    } else if p.winxp {
        let tree = Rect::from_min_max(Pos2::new(area.left() + 5.0, y - 3.0), area.max - Vec2::new(5.0, 6.0));
        winxp::paint_well(painter, tree);
    } else if p.macos9 {
        let tree = Rect::from_min_max(Pos2::new(area.left() + 5.0, y - 3.0), area.max - Vec2::new(5.0, 6.0));
        macos9::field(painter, tree, false, false);
    }
    let inset = if p.classic_controls() { 7.0 } else { 5.0 };
    let height = scaled("row", d.density.sidebar_row_height());
    let gap = scaled("gap", d.density.sidebar_row_spacing());
    let group = scaled("group", d.density.sidebar_group_gap());
    // The details come once there is room for two lines.
    let compact = ui_row(DensityPreset::Default.sidebar_row_height() * SCALE);
    let tall = ui_row(DensityPreset::Comfortable.sidebar_row_height() * SCALE);
    let two_lines = ((height - compact) / (tall - compact)).clamp(0.0, 1.0);
    for (index, row) in rows.iter().enumerate().filter(|(_, row)| row.part > 0.0) {
        if index > 0 && matches!(row.mark, Mark::Project(..)) {
            y += group;
        }
        let space = Rect::from_min_size(Pos2::new(area.left() + inset, y), Vec2::new(area.width() - 2.0 * inset, height * row.part));
        y += (height + gap) * row.part;
        if space.top() > area.bottom() {
            break;
        }
        paint_row(&faded(painter, row.part), p, row, space, two_lines, parts.cpu);
    }
}

fn paint_row(painter: &Painter, p: &Palette, row: &Row, space: Rect, two_lines: f32, cpu: f32) {
    if row.selected {
        paint_selection(painter, p, space, 4, p.surface_sidebar_selected);
    }
    let p = &p.when_selected(row.selected);
    let cy = space.center().y;
    let name_y = cy - ui_row(5.8) * two_lines;
    let x = space.left() + 11.0 + row.level * 9.0;
    match row.mark {
        Mark::Project(..) if p.win2k => paint_win2k_icon(painter, Win2kIcon::Folder, Pos2::new(x, name_y), 16.0, 255),
        Mark::Agent(status) if p.win2k => paint_status_indicator(painter, Pos2::new(x, name_y), status, p, 0.0),
        Mark::Project(initial, color) => {
            painter.rect_filled(Rect::from_center_size(Pos2::new(x, name_y), Vec2::splat(12.0)), 3, color);
            painter.text(Pos2::new(x, name_y), Align2::CENTER_CENTER, initial, ui_font(Weight::SemiBold, 8.0), Color32::WHITE);
        }
        Mark::Working => spinner(painter, Pos2::new(x, name_y), p),
        Mark::Agent(status) => {
            let color = match status {
                AgentStatus::NeedsInput => p.dot_warning,
                AgentStatus::Unread => p.dot_success,
                _ => p.dot_idle,
            };
            painter.circle_filled(Pos2::new(x, name_y), 2.5, color);
        }
    }
    let mut right = text_right(painter, space.right() - 5.0, name_y, row.age, p.foreground_extra_muted);
    if let Some(percent) = row.cpu.filter(|_| cpu > 0.0) {
        let color = p.status_text(p.status_warning, p.surface_sidebar).gamma_multiply(cpu);
        right = text_right(painter, right - 5.0, name_y, percent, color) - half_icon(p) * 2.0 - 2.0;
        icon(painter, Icon::Cpu, Pos2::new(right + half_icon(p), name_y), 9.0, color);
    }
    let left = x + 11.0;
    let color = if row.selected { p.foreground } else { p.foreground_muted };
    let weight = if row.selected { Weight::Medium } else { Weight::Regular };
    text(painter, left, name_y, right - 5.0 - left, row.name, weight, color);
    if two_lines > 0.0 {
        let color = p.foreground_extra_muted.gamma_multiply(two_lines);
        text(painter, left, cy + ui_row(6.8), space.right() - 5.0 - left, row.detail, Weight::Regular, color);
    }
}

fn paint_conversation(painter: &Painter, p: &Palette, d: &AppConfig, parts: &Parts, area: Rect) {
    let painter = &painter.with_clip_rect(area.expand2(Vec2::new(4.0, 1.0)).intersect(painter.clip_rect()));
    let line = ui_row(14.0);
    let gap = scaled("message", d.density.message_gap());
    let width = area.width();
    let sent = "Add a dark theme";
    let galley = cached_no_wrap_galley(painter, sent, ui_font(Weight::Regular, TEXT), p.foreground);
    let bubble = Vec2::new((galley.size().x + 16.0).min(width).ceil(), line + 7.0);
    let bubble = Rect::from_min_size(Pos2::new(area.right() - bubble.x, area.top()), bubble);
    painter.rect_filled(bubble, 6, p.surface3);
    painter.galley(top_left(painter, bubble.center().x - galley.size().x * 0.5, bubble.center().y, galley.size().y), galley, p.foreground);

    let mut y = bubble.bottom() + gap;
    let row = |y: f32| y + line * 0.5;
    let turn = egui::emath::Rot2::from_angle(std::f32::consts::FRAC_PI_2 * parts.reasoning);
    let mark = area.left() + half_icon(p);
    let indent = half_icon(p) * 2.0 + 5.0;
    let tip = Pos2::new(mark, row(y));
    let chevron = [Vec2::new(-1.5, -3.0), Vec2::new(1.5, 0.0), Vec2::new(-1.5, 3.0)].map(|at| tip + turn * at);
    painter.add(egui::Shape::line(chevron.to_vec(), Stroke::new(1.0, p.foreground_muted)));
    text(painter, area.left() + indent, row(y), width - indent, "Thinking", Weight::Regular, p.foreground_muted);
    y += line;
    if parts.reasoning > 0.0 {
        let painter = &faded(painter, parts.reasoning);
        let top = y;
        let thought = "All colors are in one file, so one switch can change them.";
        y += wrapped(painter, Pos2::new(area.left() + indent, y), width - indent, thought, p.foreground_extra_muted) * parts.reasoning;
        let rule = Rect::from_min_max(Pos2::new(mark - 1.0, top), Pos2::new(mark, y));
        painter.rect_filled(rule, 0, p.border_accent);
    }
    y += gap * 0.6;
    let mut x = leading_icon(painter, p, Icon::FileText, area.left(), row(y));
    x += text(painter, x, row(y), width - indent, "Edit theme.css", Weight::Medium, p.foreground) + 6.0;
    x += text(painter, x, row(y), area.right() - x, "+42", Weight::Regular, p.diff_add_text) + 4.0;
    text(painter, x, row(y), area.right() - x, "−3", Weight::Regular, p.diff_del_text);
    y += line + gap * 0.6;
    let answer = "The theme is ready. Next I’ll add the switch to the settings.";
    y += wrapped(painter, Pos2::new(area.left(), y), width, answer, p.foreground) + gap * 0.6;
    spinner(painter, Pos2::new(mark, row(y)), p);
    text(painter, area.left() + indent, row(y), width - indent, "Working · 12s", Weight::Regular, p.foreground_muted);
}

fn paint_composer(painter: &Painter, p: &Palette, d: &AppConfig, scene: Scene, area: Rect) {
    let how = if scene == Scene::Messages { format!("{} sends", d.send_shortcut.label()) } else { "Opus 5.6 · High".to_owned() };
    if p.win2k {
        let field = area.with_max_y(area.top() + ui_row(20.0));
        win2k::paint_bevel(painter, field, win2k::WINDOW, Edge::Sunken);
        text(painter, field.left() + 7.0, field.center().y, field.width() - 14.0, "Message the agent", Weight::Regular, p.foreground_muted);
        let button = Rect::from_min_size(area.max - Vec2::splat(20.0), Vec2::splat(20.0));
        win2k::paint_bevel(painter, button, win2k::FACE, Edge::Raised);
        paint_win2k_icon(painter, Win2kIcon::Send, button.center(), 16.0, 255);
        text(painter, area.left() + 2.0, button.center().y, area.width() - 28.0, &how, Weight::Regular, p.foreground);
        return;
    }
    if p.winxp {
        let field = area.with_max_y(area.top() + ui_row(20.0));
        winxp::paint_field_frame(painter, field, false, false);
        text(painter, field.left() + 7.0, field.center().y, field.width() - 14.0, "Message the agent", Weight::Regular, p.foreground_muted);
        let button = Rect::from_min_size(area.max - Vec2::new(26.0, 19.0), Vec2::new(26.0, 19.0));
        winxp::paint_button(painter, button, winxp::XpButtonKind::Primary, false, false, false, false);
        icon(painter, Icon::ArrowUp, button.center(), 10.0, Color32::WHITE);
        text(painter, area.left() + 2.0, button.center().y, area.width() - 32.0, &how, Weight::Regular, p.foreground);
        return;
    }
    let radius = if p.nextstep { 0 } else if p.macos9 { 4 } else { 7 };
    painter.rect(area, radius, p.surface1, Stroke::new(1.0, p.border_accent), StrokeKind::Inside);
    if scene != Scene::Home && d.animate_interface && !motion::is_calm() {
        composer_light::show_sample(painter, p, area, radius);
    }
    let y = area.top() + ui_row(13.0);
    text(painter, area.left() + 9.0, y, area.width() - 18.0, "Message the agent", Weight::Regular, p.foreground_muted);
    let button = Pos2::new(area.right() - 14.0, area.bottom() - ui_row(13.0));
    painter.circle_filled(button, 7.5, p.accent);
    icon(painter, Icon::ArrowUp, button, 10.0, p.on_accent(p.accent));
    text(painter, area.left() + 9.0, button.y, area.width() - 36.0, &how, Weight::Regular, p.foreground_extra_muted);
}

fn paint_overview(painter: &Painter, p: &Palette, area: Rect) {
    if p.win2k {
        win2k::paint_bevel(painter, area, win2k::FACE, Edge::Raised);
    } else if p.classic_controls() {
        painter.rect(area, 4, p.surface1, Stroke::new(1.0, p.border_accent), StrokeKind::Inside);
    } else {
        painter.rect(area, 7, p.surface0, Stroke::new(1.0, p.border), StrokeKind::Inside);
    }
    let (left, room) = (area.left() + 10.0, area.width() - 20.0);
    let line = ui_row(17.0);
    let mut y = area.top() + 7.0 + line * 0.5;
    text(painter, left, y, room, "Overview", Weight::SemiBold, p.foreground);
    let right = area.right() - 10.0;
    let mut row = |name, value, color| {
        y += line;
        text(painter, left, y, room, name, Weight::Regular, p.foreground_muted);
        (y, text_right(painter, right, y, value, color))
    };
    let (y, removed) = row("Changes", "−3", p.diff_del_text);
    text_right(painter, removed - 5.0, y, "+42", p.diff_add_text);
    let y = row("Context", "38%", p.foreground).0 + (line * 0.5).round();
    let track = Rect::from_min_size(Pos2::new(left, y), Vec2::new(right - left, 3.0));
    painter.rect_filled(track, 1, p.surface3);
    painter.rect_filled(track.with_max_x(track.left() + (track.width() * 0.38).round()), 1, p.meter());
    let mut y = y + 9.0 + line * 0.5;
    text(painter, left, y, room, "Tasks", Weight::Medium, p.foreground);
    text_right(painter, right, y, "2/3", p.foreground_muted);
    for (task, is_done) in [("Pick the colors", true), ("Edit the theme", true), ("Add the switch", false)] {
        y += line;
        let at = Pos2::new(left + 4.0, y);
        if is_done {
            painter.circle_filled(at, 3.0, p.dot_success);
        } else {
            painter.circle_stroke(at, 3.0, Stroke::new(1.0, p.foreground_muted));
        }
        text(painter, left + 13.0, y, room - 13.0, task, Weight::Regular, p.foreground_muted);
    }
}

/// The message on the desktop that the chosen alerts lead to, at the bottom right of `area`.
fn paint_alert(painter: &Painter, p: &Palette, d: &AppConfig, area: Rect) {
    let said = match d.alert_mode() {
        AlertMode::Quiet => None,
        AlertMode::NeedsInput => Some("Rate limiting has a question"),
        AlertMode::Standard => Some("Redesign is done"),
    };
    let shown = flow::presence(Id::unique("setup_preview").with("alert"), said.is_some());
    let Some(said) = said.filter(|_| shown > 0.0) else { return };
    let painter = &faded(painter, shown);
    let size = Vec2::new((area.width() - 16.0).min(188.0), ui_row(28.0));
    let at = Pos2::new(area.right() - 8.0 - size.x, area.bottom() - 10.0 - size.y + (1.0 - shown) * 12.0);
    let card = Rect::from_min_size(at, size);
    let shadow = egui::Shadow { offset: [0, 2], blur: 8, spread: 0, color: Color32::from_black_alpha(60) };
    painter.add(shadow.as_shape(card, CornerRadius::same(6)));
    painter.rect(card, 6, p.surface2, Stroke::new(1.0, p.border_accent), StrokeKind::Inside);
    icon(painter, Icon::Bell, Pos2::new(card.left() + 14.0, card.center().y), 11.0, p.accent_text());
    text(painter, card.left() + 25.0, card.center().y, card.width() - 32.0, said, Weight::Medium, p.foreground);
}

fn feature_animate(d: &AppConfig) -> bool {
    motion::is_on() && d.animate_interface && !motion::is_calm()
}

fn paint_presets(ui: &mut Ui, p: &Palette, d: &AppConfig, rect: Rect) {
    let painter = &ui.painter().clone();
    let rect = rect.with_min_y(paint_titlebar(painter, p, rect));
    let area = rect.shrink(10.0);
    let (shown_count, hidden_count) = preview_tool_counts(d);

    let side_w = (area.width() * 0.45).clamp(176.0, 224.0).round();
    let sidebar = area.with_max_x(area.left() + side_w);
    let main = area.with_min_x(sidebar.right() + PANEL_GAP);

    // Sidebar showing workspaces plus the active preset's visible Tools list.
    paint_panel(painter, p, sidebar);
    let pad = 9.0;
    let mut y = sidebar.top() + ui_row(13.0);
    let left = sidebar.left() + pad;
    let right = sidebar.right() - pad;
    text(painter, left, y, right - left - 60.0, "Workspaces", Weight::SemiBold, p.foreground);
    let count_text = format!("{shown_count} shown");
    text_right(painter, right, y, &count_text, p.accent_text());
    y += ui_row(15.0);
    for (name, dot) in [("acme-web", p.dot_running), ("Dark mode", p.dot_success)] {
        painter.circle_filled(Pos2::new(left + 4.0, y), 2.5, dot);
        text(painter, left + 12.0, y, right - left - 12.0, name, Weight::Regular, p.foreground_muted);
        y += ui_row(14.0);
    }

    y += 2.0;
    painter.hline(left..=right, y, Stroke::new(1.0, p.border));
    y += ui_row(11.0);
    text(painter, left, y, right - left - 50.0, "Tools", Weight::SemiBold, p.foreground);
    if hidden_count > 0 {
        let hidden_text = format!("{hidden_count} hidden");
        text_right(painter, right, y, &hidden_text, p.foreground_extra_muted);
    }
    y += ui_row(12.0);

    let col_gap = 6.0;
    let col_w = ((right - left - col_gap) * 0.5).floor();
    let row_h = ui_row(15.5);
    let mut visible_idx = 0usize;
    for (id, label) in PREVIEW_SIDEBAR_TOOLS {
        if id != "tasks" && !d.builtin_plugin_uis.uses_builtin_for(id) {
            continue;
        }
        let col = visible_idx % 2;
        let row = visible_idx / 2;
        let chip_x = left + col as f32 * (col_w + col_gap);
        let chip_y = y + row as f32 * row_h;
        if chip_y + row_h > sidebar.bottom() - 4.0 {
            break;
        }
        let chip = Rect::from_min_size(Pos2::new(chip_x, chip_y), Vec2::new(col_w, row_h - 2.0));
        painter.rect(chip, 4, p.surface2, Stroke::new(1.0, p.border), StrokeKind::Inside);
        text(painter, chip.left() + 5.0, chip.center().y, chip.width() - 8.0, label, Weight::Regular, p.foreground);
        visible_idx += 1;
    }

    // Main conversation + telemetry preview.
    let body = paint_titled_panel(painter, p, main, Icon::MessageSquare, "Dark mode");
    let header_cy = main.top() + ui_row(12.0);
    let mut badge_right = main.right() - PANEL_PAD;
    if d.show_fps_hud {
        let badge_w = 34.0;
        let badge = Rect::from_center_size(
            Pos2::new(badge_right - badge_w * 0.5, header_cy),
            Vec2::new(badge_w, ui_row(14.0)),
        );
        painter.rect(badge, 3, p.surface2, Stroke::new(1.0, p.border_accent), StrokeKind::Inside);
        text(painter, badge.left() + 5.0, badge.center().y, badge.width() - 6.0, "FPS", Weight::Medium, p.accent_text());
        badge_right -= badge_w + 4.0;
    }
    if d.show_cpu_use {
        let badge_w = 36.0;
        let badge = Rect::from_center_size(
            Pos2::new(badge_right - badge_w * 0.5, header_cy),
            Vec2::new(badge_w, ui_row(14.0)),
        );
        let warn = p.status_text(p.status_warning, p.surface2);
        painter.rect(badge, 3, p.surface2, Stroke::new(1.0, p.border_accent), StrokeKind::Inside);
        text(painter, badge.left() + 5.0, badge.center().y, badge.width() - 6.0, "CPU", Weight::Medium, warn);
        badge_right -= badge_w + 4.0;
    }
    if d.onboarding_preset.enables_experimental() {
        let badge_w = 34.0;
        let badge = Rect::from_center_size(
            Pos2::new(badge_right - badge_w * 0.5, header_cy),
            Vec2::new(badge_w, ui_row(14.0)),
        );
        let warn = p.status_text(p.status_warning, p.surface2);
        painter.rect(badge, 3, p.surface2, Stroke::new(1.0, warn), StrokeKind::Inside);
        text(painter, badge.left() + 5.0, badge.center().y, badge.width() - 6.0, "EXP", Weight::Medium, warn);
    }

    let mut cy = paint_sent(painter, p, body.right(), body.top() + 8.0, "Clean up the sidebar") + 10.0;
    let reply = "Core chat, workspaces, and Files/Changes stay ready.";
    cy += wrapped(painter, Pos2::new(body.left(), cy), body.width(), reply, p.foreground) + 10.0;

    let explorer = Rect::from_min_size(Pos2::new(body.left(), cy), Vec2::new(body.width(), ui_row(20.0)));
    if explorer.bottom() < body.bottom() - ui_row(30.0) {
        painter.rect(explorer, 4, p.surface1, Stroke::new(1.0, p.border), StrokeKind::Inside);
        let tx = leading_icon(painter, p, Icon::FileText, explorer.left() + 6.0, explorer.center().y);
        text(painter, tx, explorer.center().y, explorer.right() - tx - 6.0, "Files & Changes", Weight::Medium, p.foreground_muted);
    }

    let footer = Rect::from_min_max(Pos2::new(body.left(), body.bottom() - ui_row(24.0)), body.max);
    let summary = format!(
        "{} · {} settings",
        d.onboarding_preset.label(),
        d.settings_level.label()
    );
    paint_field(painter, p, footer, &summary);
}

fn paint_feature(ui: &mut Ui, p: &Palette, d: &AppConfig, feature: Feature, rect: Rect) {
    let painter = &ui.painter().clone();
    let area = rect.shrink(10.0);
    let time = feature_animate(d).then(|| {
        // Nothing moves on the other cards.
        if matches!(feature, Feature::Orchestration | Feature::ComputerUse | Feature::VoiceVibe) {
            ui.ctx().request_repaint();
        }
        ui.input(|i| i.time)
    });
    match feature {
        Feature::Themes => {}
        Feature::SplitPanes => paint_split_panes(painter, p, area),
        Feature::Orchestration => paint_agents(painter, p, area, time),
        Feature::ComputerUse => paint_computer_use(painter, p, area, time),
        Feature::VoiceVibe => paint_dictation(painter, p, &d.keybindings, area, time),
        Feature::Observability => paint_resources(painter, p, area),
        Feature::Manager => paint_manager(painter, p, area),
    }
}

/// Room between the panels of a picture.
const PANEL_GAP: f32 = 6.0;
/// From the edge of a panel to what is in it.
const PANEL_PAD: f32 = 10.0;

fn paint_panel(painter: &Painter, p: &Palette, rect: Rect) {
    if p.win2k {
        win2k::paint_bevel(painter, rect, win2k::WINDOW, Edge::Sunken);
        return;
    }
    let radius = if p.macos9 {
        0
    } else if p.winxp {
        2
    } else {
        7
    };
    painter.rect(rect, radius, p.surface0, Stroke::new(1.0, p.border), StrokeKind::Inside);
}

/// A panel with an icon and a name at its top. Returns the part under them.
fn paint_titled_panel(painter: &Painter, p: &Palette, rect: Rect, mark: Icon, title: &str) -> Rect {
    paint_panel(painter, p, rect);
    let height = ui_row(24.0);
    let cy = rect.top() + height * 0.5;
    let left = leading_icon(painter, p, mark, rect.left() + PANEL_PAD, cy);
    text(painter, left, cy, rect.right() - PANEL_PAD - left, title, Weight::Medium, p.foreground);
    let rule = Rect::from_min_size(Pos2::new(rect.left() + 1.0, rect.top() + height), Vec2::new(rect.width() - 2.0, 1.0));
    painter.rect_filled(rule, 0, p.border);
    Rect::from_min_max(Pos2::new(rect.left() + PANEL_PAD, rule.bottom()), rect.max - Vec2::splat(PANEL_PAD))
}

/// A sent message that ends at `right`. Returns where it ends below.
fn paint_sent(painter: &Painter, p: &Palette, right: f32, top: f32, message: &str) -> f32 {
    let galley = cached_no_wrap_galley(painter, message, ui_font(Weight::Regular, TEXT), p.foreground);
    let size = Vec2::new((galley.size().x + 16.0).ceil(), ui_row(21.0));
    let bubble = Rect::from_min_size(Pos2::new(right - size.x, top), size);
    if p.macos9 {
        painter.rect(bubble, 0, p.surface3, Stroke::new(1.0, p.border), StrokeKind::Inside);
    } else {
        painter.rect_filled(bubble, if p.win2k || p.nextstep { 0 } else { 6 }, p.surface3);
    }
    painter.galley(top_left(painter, bubble.left() + 8.0, bubble.center().y, galley.size().y), galley, p.foreground);
    bubble.bottom()
}

/// A button as wide as its label that ends at `right`, or starts at `left`.
fn paint_small_button(painter: &Painter, p: &Palette, left: Option<f32>, right: f32, cy: f32, label: &str) -> Rect {
    let ink = if p.win2k || p.macos9 { p.on_own_surface().foreground } else { p.on_accent(p.accent) };
    let galley = cached_no_wrap_galley(painter, label, ui_font(Weight::Medium, TEXT), ink);
    let size = Vec2::new((galley.size().x + 18.0).ceil(), ui_row(19.0));
    let top = (cy - size.y * 0.5).round();
    let rect = Rect::from_min_size(Pos2::new(left.unwrap_or(right - size.x), top), size);
    if p.win2k {
        win2k::paint_bevel(painter, rect, win2k::FACE, Edge::Raised);
    } else if p.winxp {
        winxp::paint_button(painter, rect, winxp::XpButtonKind::Primary, false, false, false, false);
    } else if p.macos9 {
        macos9::frame(painter, rect, macos9::FACE, false);
    } else {
        painter.rect_filled(rect, 5, p.accent);
    }
    let at = top_left(painter, rect.center().x - galley.size().x * 0.5, rect.center().y, galley.size().y);
    painter.galley(at, galley, ink);
    rect
}

fn mono(painter: &Painter, x: f32, cy: f32, room: f32, line: &str, color: Color32) {
    let galley = truncated_galley(painter, line, ui_mono(9.5), color, room.max(1.0));
    painter.galley(top_left(painter, x, cy, galley.size().y), galley, color);
}

/// Three panes: a conversation, a terminal and a web page.
fn paint_split_panes(painter: &Painter, p: &Palette, area: Rect) {
    let left = area.with_max_x((area.center().x - PANEL_GAP * 0.5).round());
    let right = area.with_min_x(left.right() + PANEL_GAP);
    let above = right.with_max_y((right.center().y - PANEL_GAP * 0.5).round());
    let below = right.with_min_y(above.bottom() + PANEL_GAP);
    let line = ui_row(15.0);

    let body = paint_titled_panel(painter, p, left, Icon::MessageSquare, "Rename the login route");
    let mut y = paint_sent(painter, p, body.right(), body.top() + 10.0, "Call it /signin") + 12.0;
    let answer = "The route is renamed, and old links lead to the new one. All tests pass.";
    y += wrapped(painter, Pos2::new(body.left(), y), body.width(), answer, p.foreground) + 14.0;
    let mut x = leading_icon(painter, p, Icon::FileDiff, body.left(), y);
    x += text(painter, x, y, body.right() - x, "routes.ts", Weight::Medium, p.foreground) + 6.0;
    x += text(painter, x, y, body.right() - x, "+28", Weight::Regular, p.diff_add_text) + 4.0;
    text(painter, x, y, body.right() - x, "−6", Weight::Regular, p.diff_del_text);
    let field = body.with_min_y(body.bottom() - ui_row(24.0));
    paint_field(painter, p, field, "Message the agent");

    let body = paint_titled_panel(painter, p, above, Icon::SquareTerminal, "zsh");
    let ok = p.status_text(p.status_success, p.surface0);
    let lines = [
        ("$ bun test", p.foreground),
        ("routes.test.ts", p.foreground_muted),
        ("✓ opens /signin", ok),
        ("✓ sends /login there", ok),
        ("2 pass, 0 fail", p.foreground_muted),
    ];
    let top = body.top() + 6.0 + line * 0.5;
    for (i, (code, color)) in lines.into_iter().enumerate() {
        mono(painter, body.left(), top + i as f32 * line, body.width(), code, color);
    }

    let body = paint_titled_panel(painter, p, below, Icon::Globe, "localhost:3000/signin");
    let top = body.top() + 10.0;
    text(painter, body.left(), top + line * 0.5, body.width(), "Sign in", Weight::SemiBold, p.foreground);
    let field = Rect::from_min_size(Pos2::new(body.left(), top + line + 5.0), Vec2::new(body.width(), ui_row(20.0)));
    paint_field(painter, p, field, "me@example.com");
    paint_small_button(painter, p, Some(body.left()), 0.0, field.bottom() + 8.0 + ui_row(9.5), "Continue");
}

fn paint_field(painter: &Painter, p: &Palette, rect: Rect, value: &str) {
    if p.win2k {
        win2k::paint_bevel(painter, rect, win2k::WINDOW, Edge::Sunken);
    } else if p.winxp {
        winxp::paint_field_frame(painter, rect, false, false);
    } else if p.macos9 {
        macos9::field(painter, rect, false, false);
    } else {
        painter.rect(rect, 5, p.surface1, Stroke::new(1.0, p.border_accent), StrokeKind::Inside);
    }
    text(painter, rect.left() + 8.0, rect.center().y, rect.width() - 16.0, value, Weight::Regular, p.foreground_muted);
}

/// The agent graph over a line for each of the pages that agents work together on.
fn paint_agents(painter: &Painter, p: &Palette, area: Rect, time: Option<f64>) {
    let graph = area.with_max_y(area.bottom() - ui_row(42.0) - PANEL_GAP);
    let body = paint_titled_panel(painter, p, graph, Icon::Waypoints, "Agent graph");
    let center = body.center().round();
    let reach = Vec2::new((body.width() * 0.34).min(140.0), (body.height() * 0.5 - ui_row(11.0)).min(74.0));
    let agents = [
        ("Plan", -0.75, p.dot_success, 0.0),
        ("Write the code", -0.25, p.dot_running, 0.35),
        ("Review", 0.25, p.dot_warning, 0.6),
        ("Test", 0.75, p.dot_running, 0.8),
    ];
    let seat = |turn: f32| {
        let (sin, cos) = (turn * std::f32::consts::PI).sin_cos();
        // Round corners of a box, which keeps the names clear of the middle.
        center + Vec2::new(cos.signum() * reach.x, sin.signum() * reach.y)
    };
    let line = Stroke::new(1.0, p.border_accent);
    for (_, turn, color, offset) in agents {
        let end = seat(turn);
        painter.line_segment([center, end], line);
        // A message on its way.
        let way = time.map_or(0.5, |time| (time * 0.4 + f64::from(offset)).fract() as f32);
        painter.circle_filled(center.lerp(end, way), 2.5, color);
    }
    for (name, turn, color, _) in agents {
        paint_node(painter, p, seat(turn), name, Some(color));
    }
    paint_node(painter, p, center, "You", None);

    let strip = area.with_min_y(graph.bottom() + PANEL_GAP);
    let width = ((strip.width() - 2.0 * PANEL_GAP) / 3.0).floor();
    for (i, (mark, title, detail)) in [
        (Icon::Hive, "Hive", "4 of 6 tasks done"),
        (Icon::Swords, "Agent Arena", "Agent B has won"),
        (Icon::MessageSquare, "Board", "3 new messages"),
    ]
    .into_iter()
    .enumerate()
    {
        let left = strip.left() + i as f32 * (width + PANEL_GAP);
        let right = if i == 2 { strip.right() } else { left + width };
        let panel = Rect::from_x_y_ranges(left..=right, strip.y_range());
        paint_panel(painter, p, panel);
        let (above, below) = (panel.center().y - ui_row(7.0), panel.center().y + ui_row(7.0));
        let left = leading_icon(painter, p, mark, panel.left() + PANEL_PAD, above);
        text(painter, left, above, panel.right() - 6.0 - left, title, Weight::Medium, p.foreground);
        text(painter, left, below, panel.right() - 6.0 - left, detail, Weight::Regular, p.foreground_muted);
    }
}

/// An agent of the graph with the dot of its state, or the middle of the graph without one.
fn paint_node(painter: &Painter, p: &Palette, center: Pos2, name: &str, state: Option<Color32>) {
    let ink = if state.is_some() { p.foreground } else { p.on_accent(p.accent) };
    let galley = cached_no_wrap_galley(painter, name, ui_font(Weight::Medium, TEXT), ink);
    let mark = if state.is_some() { 11.0 } else { 0.0 };
    let size = Vec2::new((galley.size().x + mark + 18.0).ceil(), ui_row(20.0));
    let rect = Rect::from_center_size(center, size).round_to_pixels(painter.pixels_per_point());
    let radius = if p.win2k { 0.0 } else { size.y * 0.5 };
    if let Some(color) = state {
        painter.rect(rect, radius, p.surface2, Stroke::new(1.0, p.border_accent), StrokeKind::Inside);
        painter.circle_filled(Pos2::new(rect.left() + 11.5, rect.center().y), 2.5, color);
    } else {
        painter.rect_filled(rect, radius, p.accent);
    }
    let at = top_left(painter, rect.left() + 9.0 + mark, rect.center().y, galley.size().y);
    painter.galley(at, galley, ink);
}

/// The screen of a VM in which an agent uses a web page.
fn paint_computer_use(painter: &Painter, p: &Palette, area: Rect, time: Option<f64>) {
    let body = paint_titled_panel(painter, p, area, Icon::Monitor, "Sortie VM");
    paint_small_button(painter, p, None, body.right(), area.top() + ui_row(12.0), "Take over");

    let screen = body.with_min_y(body.top() + PANEL_PAD);
    painter.rect_filled(screen, if p.classic_controls() { 0 } else { 5 }, p.surface3);
    let window = screen.shrink2(Vec2::new((screen.width() * 0.1).round(), (screen.height() * 0.09).round()));
    let page = paint_titled_panel(painter, p, window, Icon::Globe, "shop.example.com/checkout");
    let line = ui_row(15.0);
    let mut y = page.top() + 10.0;
    text(painter, page.left(), y + line * 0.5, page.width(), "Pay for your order", Weight::SemiBold, p.foreground);
    y += line + 6.0;
    let field = Rect::from_min_size(Pos2::new(page.left(), y), Vec2::new((page.width() * 0.7).round(), ui_row(20.0)));
    paint_field(painter, p, field, "4242 4242 4242 4242");
    y = field.bottom() + 9.0;
    let pay = paint_small_button(painter, p, Some(page.left()), 0.0, y + ui_row(9.5), "Pay €24");

    // The pointer goes from the field to the button and waits there.
    let way = time.map_or(1.0, |time| {
        let part = (time * 0.35).fract() as f32 * 2.0;
        egui::emath::ease_in_ease_out(part.min(1.0))
    });
    let from = Pos2::new(field.right() - 16.0, field.center().y);
    let tip = from.lerp(pay.center() + Vec2::new(6.0, 2.0), way);
    let arrow = [(0.0, 0.0), (0.0, 13.0), (3.6, 9.8), (9.2, 9.4)].map(|(x, y)| tip + Vec2::new(x, y));
    painter.add(egui::Shape::convex_polygon(arrow.to_vec(), Color32::BLACK, Stroke::new(1.0, Color32::WHITE)));
}

/// The sound of a voice and the text it became.
fn paint_dictation(painter: &Painter, p: &Palette, keys: &KeybindingsConfig, area: Rect, time: Option<f64>) {
    let body = paint_titled_panel(painter, p, area, Icon::MicVocal, "Dictation");
    let cy = area.top() + ui_row(12.0);
    text_right(painter, area.right() - PANEL_PAD, cy, "On this computer", p.foreground_muted);

    let shown = [(ShortcutAction::ToggleDictation, "dictate"), (ShortcutAction::VibeMode, "Vibe Mode")];
    let row = body.bottom() - ui_row(8.0);
    let mut x = body.left();
    for (action, word) in shown {
        let key = keys.display_for(action);
        if key.is_empty() {
            continue;
        }
        x += paint_key(painter, p, x, row, &key) + 5.0;
        x += text(painter, x, row, body.right() - x, word, Weight::Regular, p.foreground_muted) + 14.0;
    }
    let field = Rect::from_min_max(
        Pos2::new(body.left(), row - ui_row(8.0) - 12.0 - ui_row(28.0)),
        Pos2::new(body.right(), row - ui_row(8.0) - 12.0),
    );
    paint_field(painter, p, field, "Refactor the login and run the tests");

    const BARS: usize = 25;
    const STEP: f32 = 9.0;
    let wave = Rect::from_min_max(body.min, Pos2::new(body.right(), field.top()));
    let left = (wave.center().x - (BARS - 1) as f32 * STEP * 0.5).round();
    let room = (wave.height() - 36.0).min(84.0);
    for i in 0..BARS {
        let side = i as f32 / (BARS - 1) as f32 * 2.0 - 1.0;
        let phase = time.map_or(0.0, |time| (time % 60.0) as f32 * 3.4) + i as f32 * 0.85;
        let height = room * (1.0 - side * side).max(0.12) * (0.5 + 0.5 * phase.sin().abs());
        let size = Vec2::new(4.0, height.max(4.0));
        let bar = Rect::from_center_size(Pos2::new(left + i as f32 * STEP, wave.center().y), size);
        painter.rect_filled(bar, 2, p.meter());
    }
}

/// The cap of a key or of keys pressed together. Returns its width.
fn paint_key(painter: &Painter, p: &Palette, x: f32, cy: f32, key: &str) -> f32 {
    let galley = cached_no_wrap_galley(painter, key, ui_font(Weight::Medium, 9.5), p.foreground_muted);
    let size = Vec2::new((galley.size().x + 10.0).ceil(), ui_row(16.0));
    let rect = Rect::from_min_size(Pos2::new(x, (cy - size.y * 0.5).round()), size);
    if p.win2k {
        win2k::paint_bevel(painter, rect, win2k::FACE, Edge::RaisedThin);
    } else {
        painter.rect(rect, 4, p.surface2, Stroke::new(1.0, p.border), StrokeKind::Inside);
    }
    painter.galley(top_left(painter, x + 5.0, rect.center().y, galley.size().y), galley, p.foreground_muted);
    size.x
}

/// Figures of the computer over the cost of two weeks and the agents that use the most.
fn paint_resources(painter: &Painter, p: &Palette, area: Rect) {
    let line = ui_row(16.0);
    let tile_height = ui_row(50.0);
    let width = ((area.width() - 2.0 * PANEL_GAP) / 3.0).floor();
    for (i, (mark, title, value, share)) in [
        (Icon::Cpu, "CPU", "18%", 0.18),
        (Icon::MemoryStick, "Memory", "4.2 GB", 0.54),
        (Icon::HardDrive, "Disk", "210 GB free", 0.42),
    ]
    .into_iter()
    .enumerate()
    {
        let left = area.left() + i as f32 * (width + PANEL_GAP);
        let right = if i == 2 { area.right() } else { left + width };
        let tile = Rect::from_x_y_ranges(left..=right, area.top()..=area.top() + tile_height);
        paint_panel(painter, p, tile);
        let inside = tile.shrink2(Vec2::new(PANEL_PAD, 0.0));
        let cy = tile.top() + ui_row(13.0);
        let left = leading_icon(painter, p, mark, inside.left(), cy);
        text(painter, left, cy, inside.right() - left, title, Weight::Regular, p.foreground_muted);
        text(painter, inside.left(), cy + line, inside.width(), value, Weight::SemiBold, p.foreground);
        let track = Rect::from_min_size(Pos2::new(inside.left(), tile.bottom() - 10.0), Vec2::new(inside.width(), 3.0));
        painter.rect_filled(track, 1, p.surface3);
        painter.rect_filled(track.with_max_x(track.left() + (track.width() * share).round()), 1, p.meter());
    }

    let rows = [("Redesign checkout", "12%", "1.8 GB"), ("Rate limiting", "4%", "640 MB"), ("Clean up logs", "2%", "410 MB")];
    let list_height = ui_row(24.0) + rows.len() as f32 * line + 14.0;
    let list = area.with_min_y(area.bottom() - list_height);
    let body = paint_titled_panel(painter, p, list, Icon::Cpu, "Agents");
    for (i, (name, cpu, memory)) in rows.into_iter().enumerate() {
        let cy = body.top() + 6.0 + (i as f32 + 0.5) * line;
        text(painter, body.left(), cy, body.width() - 110.0, name, Weight::Regular, p.foreground);
        text_right(painter, body.right() - 56.0, cy, cpu, p.foreground_muted);
        text_right(painter, body.right(), cy, memory, p.foreground_muted);
    }

    let chart = Rect::from_min_max(Pos2::new(area.left(), area.top() + tile_height + PANEL_GAP), Pos2::new(area.right(), list.top() - PANEL_GAP));
    let body = paint_titled_panel(painter, p, chart, Icon::ChartColumn, "Cost per day");
    text_right(painter, body.right(), chart.top() + ui_row(12.0), "$24.96 in 14 days", p.foreground_muted);
    let bars = body.with_min_y(body.top() + PANEL_PAD);
    let days = [0.2_f32, 0.35, 0.1, 0.0, 0.45, 0.6, 0.4, 0.65, 0.25, 0.05, 0.55, 0.8, 0.7, 1.0];
    const GAP: f32 = 4.0;
    let step = (bars.width() + GAP) / days.len() as f32;
    for (i, day) in days.into_iter().enumerate() {
        let x = (bars.left() + i as f32 * step).round();
        let end = (bars.left() + (i + 1) as f32 * step).round() - GAP;
        let top = bars.bottom() - (bars.height() * day).round().max(1.0);
        painter.rect_filled(Rect::from_min_max(Pos2::new(x, top), Pos2::new(end, bars.bottom())), 1, p.meter());
    }
}

/// A question to the Manager, and the setting that it opened.
fn paint_manager(painter: &Painter, p: &Palette, area: Rect) {
    let left = area.with_max_x((area.center().x - PANEL_GAP * 0.5).round());
    let right = area.with_min_x(left.right() + PANEL_GAP);

    let body = paint_titled_panel(painter, p, left, Icon::Sparkles, "Manager");
    let y = paint_sent(painter, p, body.right(), body.top() + 10.0, "Make the terminal text larger") + 12.0;
    let answer = "I opened the setting. It is 13 now, and I can change it for you.";
    wrapped(painter, Pos2::new(body.left(), y), body.width(), answer, p.foreground);
    let field = body.with_min_y(body.bottom() - ui_row(24.0));
    paint_field(painter, p, field, "Ask the Manager");

    let body = paint_titled_panel(painter, p, right, Icon::Settings, "Text size");
    let line = ui_row(24.0);
    let rows = [("Interface", "14"), ("Conversation", "15"), ("Code", "12"), ("Terminal", "13")];
    for (i, (name, size)) in rows.into_iter().enumerate() {
        let row = Rect::from_min_size(
            Pos2::new(body.left(), body.top() + 8.0 + i as f32 * line),
            Vec2::new(body.width(), line),
        );
        let found = i + 1 == rows.len();
        let color = if found { p.foreground } else { p.foreground_muted };
        text(painter, row.left() + 6.0, row.center().y, row.width() * 0.6, name, Weight::Regular, color);
        text_right(painter, row.right() - 6.0, row.center().y, size, color);
        if found {
            let ring = row.shrink2(Vec2::new(0.0, 3.0));
            crate::ui::ping::paint_radar_ping(painter, p, ring, 0.0, None, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybindings::KeyChord;

    #[test]
    fn the_tour_names_the_keys_of_the_user() {
        let mut keys = KeybindingsConfig::default();
        let text = |keys: &KeybindingsConfig| {
            let points = Feature::ALL.iter().flat_map(|card| card.highlights(keys));
            let about = Feature::ALL.iter().map(|card| card.description(keys));
            about.chain(points).collect::<Vec<_>>().join("\n")
        };
        let named = [
            ShortcutAction::ToggleDictation,
            ShortcutAction::SplitRight,
            ShortcutAction::ToggleBroadcast,
            ShortcutAction::VibeMode,
        ];
        for (action, chord) in named.into_iter().zip(["Alt+1", "Alt+2", "Alt+3", "Alt+4"]) {
            assert!(text(&keys).contains(&action.default_binding().display_label()), "{action:?}");
            keys.set_binding(action, KeyChord::parse(chord).unwrap());
            assert!(text(&keys).contains(&keys.display_for(action)), "{action:?}");
            keys.set_binding(action, KeyChord::parse("").unwrap());
            assert!(!text(&keys).contains(chord) && !text(&keys).contains("()"), "{action:?}");
        }
    }
}
