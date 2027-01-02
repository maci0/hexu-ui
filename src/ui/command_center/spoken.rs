//! Commands said or typed to the Manager that this window can carry out by itself, without a turn
//! of the agent.
//!
//! [`plan`] only answers when it understands every word. Conditions, questions, negations and
//! names it does not know make it answer `None`, and the text goes to the Manager. Nothing here
//! deletes, stops, archives or approves anything.

use super::{Command, Item, Page, run};
use crate::config::{ContentWidthPreset, DensityPreset, SidebarSort};
use crate::state::{ActiveView, AppState, CommandScope, ExplorerTab};
use crate::theme::ThemeKind;
use serde_json::{Value, json};

/// What the window does for one part of the sentence.
#[derive(Clone, Debug, PartialEq)]
enum Step {
    Run(Command),
    /// A command that toggles, with the wanted outcome.
    Set(Command, bool),
    Vibe { on: bool, docked: bool },
    Theme(ThemeKind),
    PluginTheme(String),
    Setting { key: &'static str, value: Value },
    SettingsSection(&'static str),
    Palette,
    Workspace(String),
    Agent(String),
}

/// An understood sentence: what to do, in order, and how to say it.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    steps: Vec<Step>,
    pub label: String,
}

impl Plan {
    /// Carries out the plan. Says what the window refused.
    pub fn run(self, ctx: &egui::Context, state: &mut AppState) -> Result<(), &'static str> {
        for step in self.steps {
            step.run(ctx, state)?;
        }
        state.changes.everything();
        ctx.request_repaint();
        Ok(())
    }
}

fn is_on(command: Command, state: &AppState) -> bool {
    match command {
        Command::ToggleQuickTerminal => state.quick_terminal.open_id().is_some(),
        Command::TogglePinWorkspace => state
            .selected_workspace_id
            .as_deref()
            .is_some_and(|id| state.workspace_is_pinned(id)),
        command => command.is_checked(state),
    }
}

impl Step {
    fn run(self, ctx: &egui::Context, state: &mut AppState) -> Result<(), &'static str> {
        match self {
            Self::Run(command) => run(ctx, state, Item::Command(command)),
            Self::Set(command, on) => {
                if is_on(command, state) != on {
                    run(ctx, state, Item::Command(command));
                }
            }
            Self::Vibe { on: false, .. } => state.exit_vibe_mode(ctx),
            Self::Vibe { docked: true, .. } => state.dock_vibe_mode(ctx),
            Self::Vibe { .. } => state.enter_vibe_mode(ctx),
            Self::Theme(kind) => state.set_theme(ctx, kind),
            Self::PluginTheme(id) => state.set_plugin_theme(ctx, id),
            Self::Setting { key, value } => state.set_local_setting(ctx, key, &value)?,
            Self::SettingsSection(name) => {
                let level = state.config.settings_level;
                crate::ui::settings::open_section_by_name(name, &mut state.config.settings_level);
                if state.config.settings_level != level {
                    state.config.save();
                }
                state.open_view(ActiveView::Settings);
            }
            Self::Palette => state.command_center.open_with_scope(CommandScope::All),
            Self::Workspace(id) => state.select_workspace(id),
            Self::Agent(id) => {
                state.active_view = ActiveView::Conversation;
                state.select_agent(id);
            }
        }
        Ok(())
    }

    fn is_available(&self, state: &AppState) -> bool {
        match self {
            Self::Run(command) | Self::Set(command, _) => command.is_available(state),
            _ => true,
        }
    }

    fn label(&self, state: &AppState) -> String {
        let switched = |name: &str, on: bool| format!("{name} {}", if on { "on" } else { "off" });
        match self {
            Self::Run(command) => command.label_for(state).to_owned(),
            Self::Set(Command::TogglePinWorkspace, true) => "Pin current workspace".to_owned(),
            Self::Set(Command::TogglePinWorkspace, false) => "Unpin current workspace".to_owned(),
            Self::Set(Command::ToggleMaximizePane, true) => "Maximize active pane".to_owned(),
            Self::Set(Command::ToggleMaximizePane, false) => "Restore split layout".to_owned(),
            Self::Set(command, on) => switched(command.menu_label(state), *on),
            Self::Vibe { on: true, docked: true } => "Vibe Mode on, in the dock".to_owned(),
            Self::Vibe { on, .. } => switched("Vibe Mode", *on),
            Self::Theme(kind) => format!("Theme: {}", kind.name()),
            Self::PluginTheme(id) => format!("Theme: {}", plugin_theme_name(state, id).unwrap_or(id)),
            Self::Setting { key, value } => {
                let name = setting_name(key);
                match value {
                    Value::Bool(on) => switched(name, *on),
                    Value::String(text) => format!("{name}: {}", setting_value_label(key, text)),
                    value => format!("{name}: {}", value.as_f64().unwrap_or_default()),
                }
            }
            Self::SettingsSection(name) => format!("Settings: {}", name.replace('_', " ")),
            Self::Palette => "Command palette".to_owned(),
            Self::Workspace(id) => {
                let name = state.workspaces.get(id).map_or(id.as_str(), |workspace| workspace.display_name());
                format!("Workspace: {name}")
            }
            Self::Agent(id) => {
                let title = state.agents.get(id).map_or(id.as_str(), |agent| agent.snapshot.display_title());
                format!("Chat: {title}")
            }
        }
    }
}

/// What `text` asks this window to do, if all of it is understood.
pub fn plan(state: &AppState, text: &str) -> Option<Plan> {
    const MAX_WORDS: usize = 48;
    let words = words(text);
    if words.is_empty() || words.len() > MAX_WORDS {
        return None;
    }
    let mut at = skip(FILLERS, &words, 0);
    let name = self::words(state.manager_display_name());
    if !name.is_empty() && words[at..].starts_with(&name) {
        at = skip(FILLERS, &words, at + name.len());
    }
    let mut steps: Vec<Step> = Vec::new();
    while at < words.len() {
        let (end, step) = read_modifier(steps.last(), &words, at)
            .map(|(end, step)| {
                steps.pop();
                (end, step)
            })
            .or_else(|| read_step(state, &words, at, steps.is_empty()))?;
        steps.push(step);
        at = skip(FILLERS, &words, skip(CONNECTORS, &words, end));
        // "and" at the end announces something that is still missing.
        if at == words.len() && end < at && CONNECTORS.contains(&words[at - 1].as_str()) {
            return None;
        }
    }
    if steps.is_empty() || !steps.iter().all(|step| step.is_available(state)) {
        return None;
    }
    let labels: Vec<_> = steps.iter().map(|step| step.label(state)).collect();
    Some(Plan { steps, label: labels.join(", then ") })
}

/// Words without case, punctuation or apostrophes. Names that speech models write in two ways
/// become one word.
fn words(text: &str) -> Vec<String> {
    const JOINED: &[(&str, &str)] = &[
        ("full", "screen"), ("side", "bar"), ("work", "space"), ("work", "spaces"), ("v", "sync"), ("sub", "agents"),
        ("sub", "agent"), ("key", "board"), ("short", "cuts"), ("clean", "up"), ("white", "space"), ("un", "split"),
    ];
    let mut out: Vec<String> = Vec::new();
    let clean: String = text
        .chars()
        .filter(|c| !matches!(c, '\'' | '’' | '‘'))
        .flat_map(|c| if c.is_alphanumeric() { c.to_lowercase().collect::<Vec<_>>() } else { vec![' '] })
        .collect();
    for word in clean.split_whitespace() {
        match out.last_mut() {
            Some(last) if JOINED.iter().any(|&(a, b)| a == last && b == word) => last.push_str(word),
            _ => out.push(word.to_owned()),
        }
    }
    out
}

const CONNECTORS: &[&str] = &["and", "then", "also", "but", "plus"];
const FILLERS: &[&str] = &[
    "please", "hey|hi|ok|okay hexu", "hey", "hi", "manager", "ok", "okay", "can|could|would|will you", "i want|need you to",
    "i want|need to", "i would|d like [you] to", "id like [you] to", "lets", "let us", "just", "now", "right now", "go ahead and",
    "um", "uh", "uhm", "so", "for me", "thanks", "thank you", "real quick", "quickly",
];

fn skip(phrases: &[&str], words: &[String], mut at: usize) -> usize {
    while let Some(end) = longest(phrases, words, at) {
        at = end;
    }
    at
}

fn longest(phrases: &[&str], words: &[String], at: usize) -> Option<usize> {
    phrases.iter().filter_map(|phrase| eat(phrase, words, at)).max()
}

/// Where `pattern` ends when it is said from word `at` on. `a|b` is one of two words and `[a]` a
/// word that can be left out. Speech models also write "to" as "2".
fn eat(pattern: &str, words: &[String], at: usize) -> Option<usize> {
    let (token, rest) = match pattern.split_once(' ') {
        Some((token, rest)) => (token, Some(rest)),
        None => (pattern, None),
    };
    let next = |at| rest.map_or(Some(at), |rest| eat(rest, words, at));
    let optional = token.strip_prefix('[').and_then(|token| token.strip_suffix(']'));
    let is_said = words.get(at).is_some_and(|word| optional.unwrap_or(token).split('|').any(|option| option == word || (option == "to" && word == "2")));
    is_said.then(|| next(at + 1)).flatten().or_else(|| optional.and_then(|_| next(at)))
}

/// The first phrase of the longest match, and where it ends.
fn find<'a, T>(table: &'a [(&str, T)], words: &[String], at: usize) -> Option<(usize, &'a T)> {
    let mut best: Option<(usize, &T)> = None;
    for (phrase, value) in table {
        if let Some(end) = eat(phrase, words, at)
            && best.is_none_or(|(longest, _)| end > longest)
        {
            best = Some((end, value));
        }
    }
    best
}

const OPEN: &[&str] = &[
    "open [up]", "show [me]", "go [back] to", "take me [back] to", "bring|pull up", "switch|change [over] to", "navigate to", "jump to",
    "view", "launch", "let me see", "display", "see",
];
const TURN_ON: &[&str] = &["turn|switch on", "enable", "activate"];
const TURN_OFF: &[&str] = &["turn|switch off", "disable", "deactivate"];
/// Verbs for modes and panels. "Show my notifications" does not ask for a setting.
const ENTER: &[&str] = &["start", "enter", "go [in] to|into", "put on"];
const LEAVE: &[&str] = &["stop", "exit", "leave", "quit", "end", "close", "hide", "get out of"];
/// "The" is also heard as "that" and "their".
const ARTICLE: &str = "[the|my|a|an|this|that|their]";

const PHRASES: &[(&str, Step)] = &[
    ("[open|create|make|start] [a] new workspace", Step::Run(Command::NewWorkspace)),
    ("create|make a workspace", Step::Run(Command::NewWorkspace)),
    ("[open|create|make|start] [a] new chat|agent|tab|conversation", Step::Run(Command::NewAgentInWorkspace)),
    ("add a|another [new] project", Step::Run(Command::AddProject)),
    ("pin this|the [current] workspace", Step::Set(Command::TogglePinWorkspace, true)),
    ("unpin this|the [current] workspace", Step::Set(Command::TogglePinWorkspace, false)),
    ("reopen [the|my] [last] closed tab|tabs", Step::Run(Command::ReopenClosedTabs)),
    ("split [the] [screen|view|window|pane|tab] [to] [the] right", Step::Run(Command::SplitHorizontal)),
    ("split [the] screen|view|window", Step::Run(Command::SplitHorizontal)),
    ("split [the] [screen|view|window|pane|tab] down|downwards|below", Step::Run(Command::SplitVertical)),
    ("split [the] [screen|view|window|pane] with a|the terminal", Step::Run(Command::SplitWithTerminal)),
    ("open|show|put a|the terminal beside|next|alongside [to] this|it|[the] [chat]", Step::Run(Command::SplitWithTerminal)),
    ("open|show [a|the] terminal in a split", Step::Run(Command::SplitWithTerminal)),
    ("split [the] [screen|view|window|pane] with a|the browser", Step::Run(Command::SplitWithBrowser)),
    ("open|show|put a|the browser beside|next|alongside [to] this|it|[the] [chat]", Step::Run(Command::SplitWithBrowser)),
    ("open|show [a|the] browser in a split", Step::Run(Command::SplitWithBrowser)),
    ("maximize [this|the] [active|current] pane", Step::Set(Command::ToggleMaximizePane, true)),
    ("restore the split [layout]", Step::Set(Command::ToggleMaximizePane, false)),
    ("unsplit [the] [screen|view|window]", Step::Run(Command::UnsplitAll)),
    ("show only this pane", Step::Run(Command::UnsplitAll)),
    ("remove the split", Step::Run(Command::UnsplitAll)),
    ("[go] [to] [the] next pane", Step::Run(Command::NextSplitPane)),
    ("[go] [to] [the] previous|last pane", Step::Run(Command::PrevSplitPane)),
    ("[go] [to] [the] next tab|chat", Step::Run(Command::NextTab)),
    ("[go] [to] [the] previous|last tab|chat", Step::Run(Command::PrevTab)),
    ("[go] [to] [the] next workspace", Step::Run(Command::StepWorkspace { back: false })),
    ("[go] [back] [to] [the] previous|last workspace", Step::Run(Command::StepWorkspace { back: true })),
    ("go back", Step::Run(Command::StepWorkspace { back: true })),
    ("copy [the] workspace path", Step::Run(Command::CopyWorkspacePath)),
    ("[open|show] [me] [go] [to] [the] next agent that|who needs [my] attention|me|input", Step::Run(Command::NextAttention)),
    ("[open|show] [me] [go] [to] [the] next agent needing [my] attention|input", Step::Run(Command::NextAttention)),
    ("[open|show] [me] who|what needs my attention", Step::Run(Command::NextAttention)),
    ("focus [on] [the] message|text box", Step::Run(Command::FocusComposer)),
    ("find|search in this|the chat|conversation", Step::Run(Command::Find)),
    ("search this|the chat|conversation", Step::Run(Command::Find)),
    ("open|show|bring [up] [the] command palette", Step::Palette),
    ("zoom in", Step::Run(Command::ZoomIn)),
    ("zoom out", Step::Run(Command::ZoomOut)),
    ("make everything bigger|larger", Step::Run(Command::ZoomIn)),
    ("make everything smaller", Step::Run(Command::ZoomOut)),
    ("reset [the] zoom", Step::Run(Command::ZoomReset)),
    ("refresh [the] [page|view|app]", Step::Run(Command::Refresh)),
    ("[go] [for] a|the walk|stroll|paseo", Step::Run(Command::Stroll)),
    ("[open|start|show] [the] setup wizard", Step::Run(Command::SetupWizard)),
    ("[open|start|show] [me] [the] feature tour", Step::Run(Command::FeatureTour)),
    ("[switch|change] [to] [the] next theme", Step::Run(Command::CycleTheme)),
    ("cycle [the] theme|themes", Step::Run(Command::CycleTheme)),
    ("next focus set", Step::Run(Command::NextFocusSet)),
    ("make [the] layout|sidebar|interface|ui [more] compact", Step::Run(Command::Density(DensityPreset::Compact))),
    ("make [the] layout|sidebar|interface|ui [more] comfortable|spacious", Step::Run(Command::Density(DensityPreset::Comfortable))),
    ("[use|switch|set|change] [to] [the] [layout] [density] [to] compact layout|density|mode", Step::Run(Command::Density(DensityPreset::Compact))),
    ("[use|switch|set] [to] [the] comfortable layout|density|mode", Step::Run(Command::Density(DensityPreset::Comfortable))),
    ("[use|switch|set] [to] [the] default layout|density", Step::Run(Command::Density(DensityPreset::Default))),
    ("set|change [the] [layout] density to compact", Step::Run(Command::Density(DensityPreset::Compact))),
    ("set|change [the] [layout] density to comfortable", Step::Run(Command::Density(DensityPreset::Comfortable))),
    ("set|change [the] [layout] density to default", Step::Run(Command::Density(DensityPreset::Default))),
    ("make [the] chat|content|conversation|messages narrow", Step::Run(Command::ContentWidth(ContentWidthPreset::Narrow))),
    ("make [the] chat|content|conversation|messages wide", Step::Run(Command::ContentWidth(ContentWidthPreset::Wide))),
    ("make [the] chat|content|conversation|messages full width", Step::Run(Command::ContentWidth(ContentWidthPreset::Full))),
    ("sort [the] [workspaces|sidebar] by status", Step::Run(Command::SidebarSort(SidebarSort::StatusPriority))),
    ("sort [the] [workspaces|sidebar] by recent|activity", Step::Run(Command::SidebarSort(SidebarSort::UpdatedAt))),
    ("sort [the] [workspaces|sidebar] by creation|created [date]", Step::Run(Command::SidebarSort(SidebarSort::CreatedAt))),
    ("sort [the] [workspaces|sidebar] by name", Step::Run(Command::SidebarSort(SidebarSort::AlphabeticalAsc))),
    ("sort [the] [workspaces|sidebar] alphabetically", Step::Run(Command::SidebarSort(SidebarSort::AlphabeticalAsc))),
    ("mute [the] notifications|alerts", Step::Setting { key: "alerts.sound", value: Value::Bool(false) }),
    ("unmute [the] notifications|alerts", Step::Setting { key: "alerts.sound", value: Value::Bool(true) }),
    ("mute [the] notification|alert sound|sounds", Step::Setting { key: "alerts.sound", value: Value::Bool(false) }),
    ("unmute [the] notification|alert sound|sounds", Step::Setting { key: "alerts.sound", value: Value::Bool(true) }),
    ("hide [the] whitespace [changes]", Step::Setting { key: "hideWhitespace", value: Value::Bool(true) }),
    ("show [the] whitespace [changes]", Step::Setting { key: "hideWhitespace", value: Value::Bool(false) }),
    ("hide [the] cpu use|usage", Step::Setting { key: "showCpuUse", value: Value::Bool(false) }),
    ("show [the] cpu use|usage", Step::Setting { key: "showCpuUse", value: Value::Bool(true) }),
    ("minimize|dock [the] vibe [mode]", Step::Vibe { on: true, docked: true }),
    ("move [the] tabs to the left|side|sidebar", Step::Setting { key: "tabsOnLeft", value: Value::Bool(true) }),
    ("move [the] tabs to the top", Step::Setting { key: "tabsOnLeft", value: Value::Bool(false) }),
];

/// Places to open. A part of the settings and the plain names of pages, tabs and panels.
const PLACES: &[(&str, Step)] = &[
    ("settings|preferences", Step::Run(Command::Settings)),
    ("statistics|stats", Step::Run(Command::Open(Page::Statistics))),
    ("agent|agents graph", Step::Run(Command::Open(Page::AgentGraph))),
    ("graph", Step::Run(Command::Open(Page::AgentGraph))),
    ("[agent] arena", Step::Run(Command::Open(Page::Arena))),
    ("hive", Step::Run(Command::Open(Page::Spydr))),
    ("resources|processes", Step::Run(Command::Open(Page::Processes))),
    ("resource|system monitor", Step::Run(Command::Open(Page::Processes))),
    ("skills", Step::Run(Command::Open(Page::Skills))),
    ("subscriptions", Step::Run(Command::Open(Page::Subscriptions))),
    ("aliases", Step::Run(Command::Open(Page::Aliases))),
    ("cleanup", Step::Run(Command::Open(Page::Cleanup))),
    ("schedules", Step::Run(Command::Open(Page::Schedules))),
    ("tasks", Step::Run(Command::Open(Page::Tasks))),
    ("task|tasks|kanban board", Step::Run(Command::Open(Page::Tasks))),
    ("workspace map", Step::Run(Command::Open(Page::Map))),
    ("map [of] [the|my] [workspaces]", Step::Run(Command::Open(Page::Map))),
    ("sweep", Step::Run(Command::Open(Page::Sweep))),
    ("bug reports", Step::Run(Command::Open(Page::BugReports))),
    ("session import", Step::Run(Command::Open(Page::ImportSessions))),
    ("terminal|terminals", Step::Run(Command::TerminalTabs)),
    ("browser|browsers", Step::Run(Command::BrowserTabs)),
    ("[remote|cua] desktop [tab]", Step::Run(Command::CuaDesktopTab)),
    ("files", Step::Run(Command::ExplorerTab(ExplorerTab::Files))),
    ("file tree|explorer|browser|list", Step::Run(Command::ExplorerTab(ExplorerTab::Files))),
    ("[git] changes|diff|diffs", Step::Run(Command::ExplorerTab(ExplorerTab::Changes))),
    ("disk [use|usage|space]", Step::Run(Command::ExplorerTab(ExplorerTab::Disk))),
    ("subagents", Step::Run(Command::ExplorerTab(ExplorerTab::Subagents))),
    ("message|messaging|workspace board", Step::Run(Command::ExplorerTab(ExplorerTab::Board))),
    ("sortie [sessions]", Step::Run(Command::ExplorerTab(ExplorerTab::Sortie))),
    ("computer use", Step::Run(Command::ExplorerTab(ExplorerTab::Cua))),
    ("[manager] memory|memories", Step::Run(Command::ExplorerTab(ExplorerTab::Memory))),
    ("appearance|look settings|preferences", Step::SettingsSection("appearance")),
    ("theme settings|preferences", Step::SettingsSection("appearance")),
    ("animation|animations settings|preferences", Step::SettingsSection("animations")),
    ("font|fonts|text settings|preferences", Step::SettingsSection("fonts")),
    ("chat settings|preferences", Step::SettingsSection("chat")),
    ("notification|notifications settings|preferences", Step::SettingsSection("notifications")),
    ("sidebar settings|preferences", Step::SettingsSection("sidebar")),
    ("keyboard shortcuts [settings]", Step::SettingsSection("shortcuts")),
    ("shortcuts|keybindings [settings]", Step::SettingsSection("shortcuts")),
    ("agent|agents|provider|providers settings|preferences", Step::SettingsSection("agents")),
    ("voice|dictation|speech settings|preferences", Step::SettingsSection("voice")),
    ("budget|budgets settings|preferences", Step::SettingsSection("budgets")),
    ("git settings|preferences", Step::SettingsSection("git")),
    ("plugin|plugins settings|preferences", Step::SettingsSection("plugins")),
    ("host|hosts|connection settings|preferences", Step::SettingsSection("hosts")),
    ("daemon settings|preferences", Step::SettingsSection("daemon")),
    ("experimental settings|preferences", Step::SettingsSection("experimental")),
    ("manager settings|preferences", Step::SettingsSection("manager")),
    ("performance settings|preferences", Step::SettingsSection("performance")),
    ("bug report|reports settings|preferences", Step::SettingsSection("bug_reports")),
    ("update|updates settings|preferences", Step::SettingsSection("updates")),
];
const PLACE_KIND: &str = "[page|view|tab|panel|screen|window]";
const IN_EXPLORER: &str = "in|on|from the explorer|sidebar|side|right [panel]";
/// Tabs of the explorer that share their name with a page.
const EXPLORER_PLACES: &[(&str, ExplorerTab)] =
    &[("tasks", ExplorerTab::Tasks), ("processes|resources", ExplorerTab::Processes)];

/// What can be on or off.
#[derive(Clone, Copy)]
enum Switch {
    Vibe,
    Command(Command),
    Setting(&'static str),
    /// A setting whose name says the opposite.
    Inverted(&'static str),
}

const SWITCHES: &[(&str, Switch)] = &[
    ("vibe|vibes|vibing [mode]", Switch::Vibe),
    // How speech models also write it.
    ("five|vive|vine|vib|bye mode", Switch::Vibe),
    ("zen [mode]", Switch::Command(Command::ToggleZen)),
    ("focus mode", Switch::Command(Command::ToggleFocus)),
    ("[left] sidebar", Switch::Command(Command::ToggleSidebar)),
    ("left panel", Switch::Command(Command::ToggleSidebar)),
    ("[file] explorer", Switch::Command(Command::ToggleExplorer)),
    ("right sidebar|panel", Switch::Command(Command::ToggleExplorer)),
    ("[conversation|chat] overview", Switch::Command(Command::ToggleOverview)),
    ("[fps|frame] counter|timing|timings", Switch::Command(Command::ToggleHud)),
    ("fps [display|overlay|hud]", Switch::Command(Command::ToggleHud)),
    ("quick terminal", Switch::Command(Command::ToggleQuickTerminal)),
    ("[vertical] vsync", Switch::Setting("vsync")),
    ("vertical sync", Switch::Setting("vsync")),
    ("animations|motion", Switch::Setting("animateInterface")),
    ("vertical tabs", Switch::Setting("tabsOnLeft")),
    ("cpu use|usage", Switch::Setting("showCpuUse")),
    ("[desktop] notifications|alerts", Switch::Setting("desktopAlerts")),
    ("notification|alert sounds|sound", Switch::Setting("alerts.sound")),
    ("clipboard sync|syncing|sharing", Switch::Setting("clipboardSync.enabled")),
    ("whitespace [changes]", Switch::Inverted("hideWhitespace")),
];

/// The names of [`Switch::Setting`] and the other settings that a step can change.
fn setting_name(key: &str) -> &'static str {
    match key {
        "vsync" => "VSync",
        "animateInterface" => "Animations",
        "tabsOnLeft" => "Vertical tabs",
        "showCpuUse" => "CPU use",
        "desktopAlerts" => "Desktop notifications",
        "alerts.sound" => "Notification sounds",
        "clipboardSync.enabled" => "Clipboard sync",
        "hideWhitespace" => "Hidden whitespace",
        "uiFontSize" => "Interface text size",
        "contentFontSize" => "Chat text size",
        "codeFontSize" => "Code text size",
        "terminalFontSize" => "Terminal text size",
        "maxFps" => "Frame limit",
        "terminalTheme" => "Terminal theme",
        _ => "Setting",
    }
}

fn setting_value_label<'a>(key: &str, value: &'a str) -> &'a str {
    if key == "terminalTheme" {
        return match value {
            "dark" => "Dark",
            "light" => "Light",
            "classicConsole" => "Classic console",
            "tokyoNight" => "Tokyo Night",
            "gruvboxDark" => "Gruvbox Dark",
            "solarizedDark" => "Solarized Dark",
            "nord" => "Nord",
            other => other,
        };
    }
    value
}

/// How the user wants the step before it, as in "but don't make it fullscreen".
fn read_modifier(last: Option<&Step>, words: &[String], at: usize) -> Option<(usize, Step)> {
    const DOCKED: &[&str] = &[
        "dont|not|never make|open|show|start|put|run|have|let it|this|that [be|go|in] [to] [a] [the] fullscreen [mode]",
        "do not make|open|show|start|put|run|have|let it|this|that [be|go|in] [to] [a] [the] fullscreen [mode]",
        "dont go [in|into|to] fullscreen [mode]",
        "do not go [in|into|to] fullscreen [mode]",
        "[just] not|no|without [in|as] [a] [the] [going] fullscreen [mode]",
        "keep it small|minimized|docked|windowed",
        "[keep|leave|make|put|run] [it] in|into the background|dock|corner|footer",
        "[make|start|keep] [it] minimized|docked|windowed",
        "[and] minimize it",
    ];
    const FULL: &[&str] = &["[make|open|show|put] [it] [in|into] fullscreen [mode]"];
    if !matches!(last, Some(Step::Vibe { on: true, .. })) {
        return None;
    }
    let docked = longest(DOCKED, words, at);
    let full = longest(FULL, words, at);
    match (docked, full) {
        (Some(end), _) => Some((end, Step::Vibe { on: true, docked: true })),
        (None, Some(end)) => Some((end, Step::Vibe { on: true, docked: false })),
        _ => None,
    }
}

/// The longest step that starts at word `at`. `alone` allows a bare name as the whole sentence.
fn read_step(state: &AppState, words: &[String], at: usize, alone: bool) -> Option<(usize, Step)> {
    let mut best: Option<(usize, Step)> = None;
    let mut offer = |found: Option<(usize, Step)>| {
        if let Some((end, step)) = found
            && best.as_ref().is_none_or(|(longest, _)| end > *longest)
        {
            best = Some((end, step));
        }
    };
    offer(find(PHRASES, words, at).map(|(end, step)| (end, step.clone())));
    offer(read_switch(state, words, at));
    offer(read_theme(state, words, at));
    offer(read_text_size(state, words, at));
    offer(read_value(words, at));
    for verb in OPEN {
        if let Some(at) = eat(verb, words, at).and_then(|at| eat(ARTICLE, words, at)) {
            offer(read_place(words, at));
            offer(read_name(state, words, at));
        }
    }
    if alone {
        let is_all = |(end, step): &(usize, Step)| {
            let end = skip(FILLERS, words, *end);
            end == words.len() || read_modifier(Some(step), words, end).is_some()
        };
        offer(eat(ARTICLE, words, at).and_then(|at| read_place(words, at)).filter(is_all));
        let switch = find(SWITCHES, words, at).map(|(end, switch)| (end, switch.step(true)));
        offer(switch.filter(is_all).filter(|(_, step)| matches!(step, Step::Vibe { .. } | Step::Set(Command::ToggleZen | Command::ToggleFocus, _))));
    }
    best
}

fn read_place(words: &[String], at: usize) -> Option<(usize, Step)> {
    let explorer = find(EXPLORER_PLACES, words, at).and_then(|(end, tab)| {
        let end = eat(PLACE_KIND, words, end)?;
        Some((eat(IN_EXPLORER, words, end)?, Step::Run(Command::ExplorerTab(*tab))))
    });
    explorer.or_else(|| {
        let (end, step) = find(PLACES, words, at)?;
        let end = eat(PLACE_KIND, words, end)?;
        let inside = matches!(step, Step::Run(Command::ExplorerTab(_))).then(|| eat(IN_EXPLORER, words, end)).flatten();
        Some((inside.unwrap_or(end), step.clone()))
    })
}

impl Switch {
    fn step(self, on: bool) -> Step {
        match self {
            Self::Vibe => Step::Vibe { on, docked: false },
            Self::Command(command) => Step::Set(command, on),
            Self::Setting(key) => Step::Setting { key, value: json!(on) },
            Self::Inverted(key) => Step::Setting { key, value: json!(!on) },
        }
    }

    fn is_on(self, state: &AppState) -> bool {
        match self {
            Self::Vibe => state.vibe.is_running(),
            Self::Command(command) => is_on(command, state),
            Self::Setting(key) => state.local_setting(key) == Some(Value::Bool(true)),
            Self::Inverted(key) => state.local_setting(key) == Some(Value::Bool(false)),
        }
    }
}

fn read_switch(state: &AppState, words: &[String], at: usize) -> Option<(usize, Step)> {
    let named = |verbs: &[&str], on: bool, settings: bool| {
        verbs
            .iter()
            .filter_map(|verb| {
                let at = eat(ARTICLE, words, eat(verb, words, at)?)?;
                let (end, switch) = find(SWITCHES, words, at)?;
                let is_mode = matches!(switch, Switch::Vibe | Switch::Command(_));
                (settings || is_mode).then(|| (end, switch.step(on)))
            })
            .max_by_key(|(end, _)| *end)
    };
    // "turn vibe mode on"
    let around = || {
        let at = eat(ARTICLE, words, eat("turn|switch", words, at)?)?;
        let (end, switch) = find(SWITCHES, words, at)?;
        let on = match words.get(end)?.as_str() {
            "on" => true,
            "off" => false,
            _ => return None,
        };
        Some((end + 1, switch.step(on)))
    };
    let toggled = || {
        let at = eat(ARTICLE, words, eat("toggle", words, at)?)?;
        let (end, switch) = find(SWITCHES, words, at)?;
        Some((end, switch.step(!switch.is_on(state))))
    };
    named(TURN_ON, true, true)
        .or_else(|| named(TURN_OFF, false, true))
        .or_else(around)
        .or_else(toggled)
        .or_else(|| named(ENTER, true, false))
        .or_else(|| named(LEAVE, false, false))
        .or_else(|| named(OPEN, true, false))
}

fn plugin_themes(state: &AppState) -> impl Iterator<Item = (&str, &str)> {
    state
        .aot_plugins
        .loaded_outputs()
        .filter(|(plugin, _)| state.lists_compiled(plugin))
        .flat_map(|(_, output)| output.themes.iter().map(|theme| (theme.id.as_str(), theme.name.as_str())))
}

fn plugin_theme_name<'a>(state: &'a AppState, id: &str) -> Option<&'a str> {
    plugin_themes(state).find(|(theme, _)| *theme == id).map(|(_, name)| name)
}

fn read_theme(state: &AppState, words: &[String], at: usize) -> Option<(usize, Step)> {
    /// Verbs that name the theme without the word itself, and those where it has to follow.
    const SAYS_THEME: &[&str] = &[
        "switch|change|set [the] [app] theme to", "make the theme", "use the theme", "make it|everything", "make the app|ui|interface", "go",
    ];
    const NEEDS_THEME: &[&str] = &[
        "switch|change|go [over] [back] to", "use", "apply", "turn|switch on", "enable", "activate", "set", "give me", "try", "show me",
    ];
    const ALIASES: &[(&str, ThemeKind)] = &[
        ("dark", ThemeKind::PaseoDark),
        ("hexu dark", ThemeKind::PaseoDark),
        ("light", ThemeKind::Light),
        ("system", ThemeKind::Auto),
        ("black", ThemeKind::PureBlack),
        ("vista", ThemeKind::VistaAero),
        ("[windows] [vista] aero", ThemeKind::VistaAero),
        ("windows vista", ThemeKind::VistaAero),
        ("liquid glass", ThemeKind::LiquidGlass),
        ("mac os liquid glass", ThemeKind::LiquidGlass),
        ("win 2000", ThemeKind::Windows2000),
        ("win2k", ThemeKind::Windows2000),
        ("[win] xp", ThemeKind::WinXp),
        ("macos 9", ThemeKind::MacOs9),
        ("os 9", ThemeKind::MacOs9),
        ("anti gravity light", ThemeKind::AntigravityLight),
        ("anti gravity", ThemeKind::Antigravity),
        ("eink", ThemeKind::EInk),
        ("paper", ThemeKind::EInk),
    ];
    let name_at = |at: usize| {
        let mut best = find(ALIASES, words, at).map(|(end, kind)| (end, Step::Theme(*kind)));
        let built_in = ThemeKind::ALL.into_iter().map(|kind| (kind.name(), Step::Theme(kind)));
        let of_plugins = plugin_themes(state).map(|(id, name)| (name, Step::PluginTheme(id.to_owned())));
        for (name, step) in built_in.chain(of_plugins) {
            let name = self::words(name);
            let end = at + name.len();
            if !name.is_empty() && words.get(at..end).is_some_and(|said| said == name) && best.as_ref().is_none_or(|(longest, _)| end > *longest) {
                best = Some((end, step));
            }
        }
        best
    };
    let mut found: Option<(usize, Step)> = None;
    for (verbs, needs_word) in [(SAYS_THEME, false), (NEEDS_THEME, true)] {
        for verb in verbs {
            let Some((end, step)) = eat(verb, words, at).and_then(|at| eat("[the]", words, at)).and_then(name_at) else {
                continue;
            };
            let word = eat("theme|mode|colors", words, end);
            if (word.is_some() || !needs_word) && found.as_ref().is_none_or(|(longest, _)| word.unwrap_or(end) > *longest) {
                found = Some((word.unwrap_or(end), step));
            }
        }
    }
    if found.is_none() && at == 0 {
        found = name_at(at).and_then(|(end, step)| Some((eat("theme|mode", words, end)?, step))).filter(|(end, _)| *end == words.len());
    }
    found
}

/// "make the font bigger", "increase the code font size" and "set the chat font size to 15".
fn read_text_size(state: &AppState, words: &[String], at: usize) -> Option<(usize, Step)> {
    const PARTS: &[(&str, &str)] = &[
        ("ui|interface|sidebar", "uiFontSize"),
        ("chat|message|content", "contentFontSize"),
        ("code|editor", "codeFontSize"),
        ("terminal", "terminalFontSize"),
    ];
    const TEXT: &[&str] = &["font|text [size]", "letters"];
    // The size of the messages, which most of the window is made of.
    let part = |at| find(PARTS, words, at).map_or((at, "contentFontSize"), |(end, key)| (end, *key));
    let resized = |key: &'static str, by: f64| {
        let size = state.local_setting(key)?.as_f64()?;
        Some(Step::Setting { key, value: json!(size + by) })
    };
    let make = || {
        let (at, key) = part(eat("make [the]", words, at)?);
        let at = longest(TEXT, words, at)?;
        let by = match words.get(at)?.as_str() {
            "bigger" | "larger" => 1.0,
            "smaller" => -1.0,
            _ => return None,
        };
        Some((at + 1, resized(key, by)?))
    };
    let change = || {
        let (at, by) = eat("increase|raise [the]", words, at)
            .map(|at| (at, 1.0))
            .or_else(|| eat("decrease|reduce|lower [the]", words, at).map(|at| (at, -1.0)))?;
        let (at, key) = part(at);
        Some((longest(TEXT, words, at)?, resized(key, by)?))
    };
    let set = || {
        let (at, key) = part(eat("set|change [the]", words, at)?);
        let at = eat("to", words, longest(TEXT, words, at)?)?;
        let (end, size) = number(words, at)?;
        Some((end, Step::Setting { key, value: json!(f64::from(size)) }))
    };
    make().or_else(change).or_else(set)
}

/// Settings that take a value.
fn read_value(words: &[String], at: usize) -> Option<(usize, Step)> {
    const TERMINAL_THEMES: &[(&str, &str)] = &[
        ("dark", "dark"),
        ("light", "light"),
        ("classic [console]", "classicConsole"),
        ("tokyo night", "tokyoNight"),
        ("gruvbox [dark]", "gruvboxDark"),
        ("solarized [dark]", "solarizedDark"),
        ("nord", "nord"),
    ];
    const FRAME_LIMIT: &[&str] = &[
        "set|limit|cap [the] [max|maximum] fps to|at",
        "set|limit|cap [the] [max|maximum] frame rate|limit to|at",
        "set|limit|cap [the] framerate to|at",
    ];
    if let Some(at) = eat("set|change|switch [the] terminal theme|colors to", words, at) {
        let (end, name) = find(TERMINAL_THEMES, words, at)?;
        return Some((end, Step::Setting { key: "terminalTheme", value: json!(name) }));
    }
    let (end, fps) = number(words, longest(FRAME_LIMIT, words, at)?)?;
    Some((eat("[fps|hertz|frames]", words, end)?, Step::Setting { key: "maxFps", value: json!(fps) }))
}

/// "14", "fourteen" and "one hundred [and] forty four".
fn number(words: &[String], at: usize) -> Option<(usize, u32)> {
    const SMALL: [&str; 20] = [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "thirteen", "fourteen",
        "fifteen", "sixteen", "seventeen", "eighteen", "nineteen",
    ];
    const TENS: [&str; 8] = ["twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];
    let place = |names: &[&str], at: usize| names.iter().position(|name| words.get(at).is_some_and(|word| word == name)).map(|value| value as u32);
    // "12.5" became two words.
    if words.get(at + 1).is_some_and(|next| next.bytes().all(|byte| byte.is_ascii_digit())) {
        return None;
    }
    if let Ok(value) = words.get(at)?.parse() {
        return Some((at + 1, value));
    }
    let below_hundred = |at: usize| match place(&TENS, at) {
        Some(tens) => {
            let ones = place(&SMALL[..10], at + 1).filter(|ones| *ones > 0);
            Some((at + 1 + usize::from(ones.is_some()), (tens + 2) * 10 + ones.unwrap_or(0)))
        }
        None => place(&SMALL, at).map(|value| (at + 1, value)),
    };
    let (end, value) = below_hundred(at)?;
    let Some(end) = eat("hundred", words, end) else {
        return Some((end, value));
    };
    let rest = eat("[and]", words, end).and_then(below_hundred);
    Some(rest.map_or((end, value * 100), |(end, rest)| (end, value * 100 + rest)))
}

/// The workspace or chat that is called what follows. Its kind, as in "the billing workspace",
/// allows for a name that speech recognition spelled differently.
fn read_name(state: &AppState, words: &[String], at: usize) -> Option<(usize, Step)> {
    const WORKSPACE: &str = "workspace|project|repo|repository";
    const CHAT: &str = "chat|agent|tab|conversation|session";
    const MAX_NAME: usize = 10;
    for end in at + 1..=words.len().min(at + MAX_NAME) {
        let name = words[at..end].concat();
        let workspace = || {
            let after = eat(WORKSPACE, words, end)?;
            Some((after, Step::Workspace(closest(workspace_names(state), &name, true)?)))
        };
        let chat = || {
            let after = eat(CHAT, words, end)?;
            Some((after, Step::Agent(closest(chat_names(state), &name, true)?)))
        };
        if let Some(found) = workspace().or_else(chat) {
            return Some(found);
        }
    }
    let end = words.len();
    let name = words.get(at..end).filter(|name| name.len() <= MAX_NAME)?.concat();
    match (closest(workspace_names(state), &name, false), closest(chat_names(state), &name, false)) {
        (Some(id), None) => Some((end, Step::Workspace(id))),
        (None, Some(id)) => Some((end, Step::Agent(id))),
        _ => None,
    }
}

fn workspace_names(state: &AppState) -> impl Iterator<Item = (&str, &str)> {
    state.workspaces.iter().map(|(id, workspace)| (id.as_str(), workspace.display_name()))
}

fn chat_names(state: &AppState) -> impl Iterator<Item = (&str, &str)> {
    state.agents.iter().map(|(id, agent)| (id.as_str(), agent.snapshot.display_title()))
}

/// The only entry with that name, or with `fuzzy` the only one that is nearly called that.
fn closest<'a>(entries: impl Iterator<Item = (&'a str, &'a str)>, said: &str, fuzzy: bool) -> Option<String> {
    const SHORTEST: usize = 4;
    if said.len() < SHORTEST {
        return None;
    }
    let limit = if fuzzy { said.chars().count() / 5 } else { 0 };
    let mut best: Option<(usize, &str)> = None;
    let mut is_shared = false;
    for (id, name) in entries {
        let name: String = name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
        let Some(distance) = edits(&name, said, limit) else { continue };
        match best {
            Some((least, _)) if distance > least => {}
            Some((least, _)) if distance == least => is_shared = true,
            _ => {
                best = Some((distance, id));
                is_shared = false;
            }
        }
    }
    best.filter(|_| !is_shared).map(|(_, id)| id.to_owned())
}

/// Letters to change between two names, if there are at most `limit`.
fn edits(a: &str, b: &str, limit: usize) -> Option<usize> {
    if limit == 0 || a == b {
        return (a == b).then_some(0);
    }
    let b: Vec<char> = b.chars().collect();
    if a.chars().count().abs_diff(b.len()) > limit {
        return None;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, from) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, to) in b.iter().enumerate() {
            let changed = diagonal + usize::from(from != *to);
            diagonal = row[j + 1];
            row[j + 1] = changed.min(diagonal + 1).min(row[j] + 1);
        }
    }
    Some(row[b.len()]).filter(|distance| *distance <= limit)
}

#[cfg(test)]
mod tests;
