use super::*;
use SettingsSection::{
    Agents, Animations, Appearance, TimelineTasks, BugReports, Budgets, Chat, Connection, Connectors, Doctor, Git,
    Keybindings, LocalDaemon, Manager, Mcp, Notifications, Performance, Plugins, Sidebar, Skills, Typography, Updates,
    Voice,
};
use egui::{Id, Key, Modifiers};

#[derive(Clone, Copy)]
struct Destination {
    section: SettingsSection,
    heading: &'static str,
    level: SettingsLevel,
    keywords: &'static str,
    capture_keywords: &'static str,
    available: bool,
}

const fn group(section: SettingsSection, heading: &'static str, keywords: &'static str) -> Destination {
    Destination { section, heading, level: section.minimum(), keywords, capture_keywords: "", available: true }
}

const fn capture_only(mut item: Destination) -> Destination {
    item.available = crate::dictation::CAPTURE_AVAILABLE;
    item
}

const fn capture_keywords(mut item: Destination, keywords: &'static str) -> Destination {
    if crate::dictation::CAPTURE_AVAILABLE {
        item.capture_keywords = keywords;
    }
    item
}

/// A group or row that its page shows only from `level` on.
const fn at(level: SettingsLevel, mut item: Destination) -> Destination {
    item.level = level;
    item
}

use SettingsLevel::{Expert, Standard};

/// Every group of settings, and single rows that people look for by name. `heading` is the title that the page
/// paints, which is where the result leads.
const GROUPS: &[Destination] = &[
    group(
        Appearance,
        "Interface preset",
        "onboarding user level workflow focused standard everything daredevil custom just getting started daily builder orchestrating a fleet",
    ),
    group(
        Appearance,
        "Theme",
        "colors colours gallery auto system light dark zinc midnight claude ghostty nikus pure black antigravity afterburner vista aero liquid glass windows xp win2k winxp 2000 mac os 9 macos9 platinum classic-mac os9 plugin themes retro accessibility pair high contrast catppuccin mocha latte tokyo night gruvbox rosé rose pine dawn nextstep openstep e-ink eink paper",
    ),
    group(Appearance, "Density", "compact comfortable default spacing rows sidebar messages"),
    group(
        Appearance,
        "Terminal style",
        "terminal colors scheme palette ansi white black console match app tokyo night gruvbox solarized nord catppuccin mocha latte rose rosé pine dawn",
    ),
    group(Appearance, "Calm", "zen mode grayscale grey distractions effects"),
    at(Standard, group(Appearance, "Window", "window titlebar title bar frame system custom native")),
    group(
        Typography,
        "Text size",
        "font size specimen typography zoom scale interface ui conversation chat code terminal",
    ),
    at(Standard, group(Typography, "Code font", "typography terminal monospace family installed jetbrains mono")),
    at(
        Standard,
        group(
            Typography,
            "Reading width",
            "chat conversation width focus default wide full user bubble percent % your messages",
        ),
    ),
    at(Standard, group(Typography, "Split view", "split pane gap divider spacing resize layout")),
    group(Animations, "Animations & effects", "motion animate animation reduced motion"),
    group(Animations, "Theme transition", "reveal curtain wipe"),
    group(Animations, "Zen transition", "calm mode grayscale docks panels"),
    group(Animations, "Interface transitions", "hover selection tab pill glide fade"),
    group(Animations, "Glass lighting", "liquid glass vista aero pointer sheen"),
    group(Animations, "Ambient motion", "home new workspace backdrop vibe orb"),
    group(Animations, "Home animation", "logo hexagon new workspace backdrop"),
    group(Animations, "Arena visualizations", "agent arena duel battle sounds"),
    group(Animations, "Status motion", "working spinner pulse lightbox"),
    group(Animations, "Agent graph and arena", "agent graph orbit travel arena"),
    group(
        Sidebar,
        "Layout & rows",
        "preview sort by status recent created alphabetical order workspace names title branch trailing indicator row detail timestamp changes provider",
    ),
    group(
        Sidebar,
        "Tools & categories",
        "customize customise configure category groups show hide visibility pin unpin favorites favourites badges counts reset defaults automation skills shortcuts views insights system accounts safety cleanup plugins",
    ),
    group(
        Sidebar,
        "Sections",
        "order move top level visibility show hide inbox working tasks card tools expand collapse remember default startup pin manager chat shortcut tabs rail",
    ),
    group(Sidebar, "Workspace list details", "agents subagents cpu use nest projects grouping nested workspaces"),
    group(
        Keybindings,
        "Keyboard shortcuts",
        "keybindings shortcuts hotkeys chords remap bindings conflicts reset split maximize",
    ),
    group(Chat, "New chats", "default agent model provider harness choose start codex claude opencode"),
    group(
        Chat,
        "Composer",
        "send with shortcut enter ctrl cmd newline spellcheck spelling autocorrect dictionary suggestions corrections",
    ),
    at(
        Standard,
        group(Chat, "While an agent is running", "composer send steer queue interrupt turn follow up behavior"),
    ),
    at(
        Standard,
        group(Chat, "Show all usage limits", "composer account pill quota percent used 5h 7d 5-hour weekly window"),
    ),
    group(Chat, "Links", "open links in browser external built in web default url"),
    at(
        Standard,
        group(
            Chat,
            "Conversation",
            "display mode collapse turns tools tool calls full expand reasoning thinking overview card",
        ),
    ),
    group(Notifications, "Notifications", "desktop alerts sound quiet standard needs input mode hide previews privacy sensitive titles messages send test"),
    at(Standard, group(Notifications, "Events", "alerts permission question agent failed error finished plugins")),
    group(TimelineTasks, "Timeline & tasks", "enhanced enable basic"),
    group(
        TimelineTasks,
        "Timeline",
        "chat agent steps simple standard detailed program icons open failed calls details panel reply details model tokens cost quote buttons",
    ),
    group(TimelineTasks, "Tasks", "board kanban fold empty lanes"),
    group(Voice, "Vibe Mode", "epic music sound style random start background playback"),
    capture_only(group(Voice, "On-device dictation", "tinyasr tiny asr english local offline speech recognition download")),
    capture_only(group(
        Voice,
        super::VOICE_INPUT,
        "microphone mic input test dictate dictation hold space delay keyboard shortcut toggle ctrl cmd d",
    )),
    capture_only(group(
        Voice,
        "Audio",
        "mute system audio speakers output while dictating recording restore",
    )),
    capture_only(group(
        Voice,
        "Context biasing",
        "dictation context biasing vocabulary custom terms phrases workspace files phonetic rescoring",
    )),
    capture_keywords(
        group(
            Voice,
            "Dictation",
            "enable speech to text stt transcription provider local language compute device auto cpu gpu openai api key base url model whisper transcribe vibe mode",
        ),
        "review before sending manager chat hold space release to send context biasing custom vocabulary",
    ),
    group(
        Voice,
        "Recommended setups",
        "dictation presets benchmark hardware best overall gpu fastest lightweight english cpu",
    ),
    group(
        Voice,
        "Local transcription model",
        "dictation download delete retry speech language engine filter runtime gguf sherpa onnx transcribe parakeet cohere nemotron",
    ),
    group(
        Voice,
        "Voice mode",
        "enable hands free listening speaking voice text to speech tts stt compute device provider local language openai api key base url model",
    ),
    group(Agents, "Agent profiles", "create edit duplicate delete provider model mode thinking system prompt notes presets"),
    group(Agents, "Running agents", "resume after restart prompt release idle cleanup archive merged workspaces check provider usage account terminal agent hooks notifications"),
    group(
        Agents,
        "Providers",
        "enable provider instance settings model codex claude opencode antigravity queued messages",
    ),
    at(Expert, group(Agents, "Shell", "agent shell executable path login custom bash zsh")),
    at(Expert, group(Agents, "Metadata generation", "instructions workspace titles branch names commits pull request drafts")),
    at(Expert, group(Agents, "System prompt", "paseo instructions append default")),
    at(
        Expert,
        group(Agents, "Tools", "give tools plugins orchestration schedules heartbeats pull requests browser"),
    ),
    at(
        Expert,
        group(
            Agents,
            "Workspace limits",
            "sandbox keep together memory ram cpu swap tasks processes threads resource limits cgroup systemd job process group containment",
        ),
    ),
    group(
        Agents,
        "Agent Isolation",
        "agent isolation sandbox strict bwrap bubblewrap seatbelt egress audit proxy privacy machine id dmi env scrubbing",
    ),
    group(
        Agents,
        "Isolation mode",
        "agent isolation mode off standard sandbox strict egress audit fallback fail closed",
    ),
    group(
        Agents,
        "What is isolated",
        "filesystem ssh aws gnupg browser profiles host processes pid uts hostname hardware machine id dmi env allowlist",
    ),
    group(
        Agents,
        "Exceptions and egress rules",
        "extra allowed paths env vars outbound domain allowlist blocklist telemetry",
    ),
    group(
        Agents,
        "MicroVM isolation",
        "smolvm microvm kernel vm isolation bridge",
    ),
    group(Manager, "Manager", "assistant name install chat instant interface commands ctrl+space"),
    at(Expert, group(Manager, "Log Manager requests", "log private file slow failed steps")),
    group(Skills, "Skills", "install update outdated hexu-ui hexu paseo daemon computer"),
    group(
        Plugins,
        "Plugins",
        "extensions installed enabled discover catalog directory install updates reload remove logs source author built in pages browser yolo subscriptions aliases computer use ui",
    ),
    at(SettingsLevel::Experimental, group(Plugins, "Build from source", "compiled plugins cache compile all")),
    group(
        Connectors,
        "Connectors",
        "connectors integrations mcp gmail google calendar outlook microsoft 365 dropbox google drive notion obsidian local vault confluence github linear jira sentry postgres sqlite slack discord oauth api token custom connector lazy start read only context tokens",
    ),
    group(Mcp, "MCP", "model context protocol import preview server connection resources uri templates oauth"),
    group(
        Budgets,
        "Budgets",
        "session tokens input output limit cost usd dollars spending stop the active turn warn cap apply reset default",
    ),
    group(Git, "Git", "use ugit commands processes limits concurrent concurrency parallel starts per second rate"),
    group(Git, "Worktrees", "worktree root directory folder path managed"),
    group(Connection, "Connection", "daemon status reconnect fingerprint key offline rename display name local"),
    group(Connection, "Saved remotes", "hosts switch relay remove needs pairing link repair"),
    group(Connection, "Connect another computer", "add a remote host save name address password daemon"),
    group(Connection, "Paired devices", "revoke access credential"),
    group(
        Connection,
        "Clipboard sync",
        "sync clipboard across hosts copy paste remote maximum size limit sensitive pause leave out credentials private keys access tokens",
    ),
    group(
        Connection,
        "On this network",
        "lan discovery pairing pin encrypted connect through relay network scan refresh",
    ),
    group(
        Connection,
        "From anywhere",
        "paste pairing link relay daemon websocket ws wss url host port address password default 6767",
    ),
    group(Connection, super::pairing::HEADING, "pair another device show pairing qr code copy link phone scan relay turn on off share this computer"),
    group(LocalDaemon, "Local daemon", "hexu status start stop restart reload install refresh home endpoint listen port"),
    group(
        LocalDaemon,
        "Daemon runtime",
        "switch daemon standard paseo hexu build daemon runtime hexud native",
    ),
    group(LocalDaemon, "Logs", "daemon logs lines copy refresh"),
    group(LocalDaemon, "Installed releases", "local versions release history roll back rollback"),
    at(
        Expert,
        group(
            LocalDaemon,
            "Resource limits and hexu config",
            "launcher memory cpu ram mounts swap tasks sandbox configuration reset workspace containment cgroup systemd job process group ulimit tmpfs bind hide directory shadows .agents skills bubblewrap read-only var tmp npm scratch cache ugit worktrees root",
        ),
    ),
    at(Expert, group(LocalDaemon, "Migration check", "hexu migrate other installations path services conflicts safe fixes")),
    group(
        Updates,
        "Updates",
        "hexu-ui check auto update download updates restart automatically install version release github rollback roll back earlier skipped",
    ),
    group(Updates, "Desktop app", "hexu-ui window version restart update"),
    group(Updates, "Local server", "hexu-server daemon paseo hexud install reload update rollback roll back skipped"),
    group(Updates, "CLI", "hexu command launcher install update rollback roll back skipped"),
    group(BugReports, "Bug reports", "crashes logs hexu-ui hexud daemon hexu cli"),
    group(BugReports, "Steps", "triage cause fix issue pull request full auto automatic approval"),
    group(BugReports, "Agent", "provider model time limit crashes per day instructions folder sandbox"),
    group(BugReports, "GitHub", "repository known crashes look up draft pull requests git name address"),
    group(BugReports, "Privacy", "remove personal data redact words secrets"),
    group(BugReports, "Requirements", "checks dependencies"),
    group(BugReports, "Try it", "test crash"),
    group(Performance, "Frame rate", "vsync max fps custom limit uncapped display refresh power"),
    group(Performance, "Frame timing", "diagnostics fps hud cpu graphs overlay"),
    group(Performance, "Adaptive prefetch", "prefetch prediction cache warm model reset latency local"),
    group(Doctor, "Doctor", "health check diagnostics issues errors warnings outdated skills service relay key host plugin crash repair report json run again"),
    group(Doctor, "Daemon", "endpoint listener port executable"),
    group(Doctor, "Installation", "release prefix paseo home folders executable another installation restart reload"),
    group(
        SettingsSection::Experimental,
        "Experimental",
        "experimental preview beta labs flags unstable opt in reset turn all off",
    ),
    group(
        SettingsSection::Experimental,
        "Run agents in microVMs",
        "microvm sandbox docker sbx edera firecracker libkrun isolation smolvm tart lima apple container suspend resume offline",
    ),
    group(
        SettingsSection::Experimental,
        "Auto-optimize",
        "qos resources agent priority background scheduling cpu disk pressure",
    ),
    group(
        SettingsSection::Experimental,
        "Compiled plugins",
        "porffor aot tsx ts native shared library",
    ),
    group(SettingsSection::Experimental, "Plugin catalog", "official daemon plugin catalog client bundles registry"),
    group(SettingsSection::Experimental, "Agent Freeze", "pause suspend to disk checkpoint criu memory plugin"),
    group(SettingsSection::Experimental, "Shared Board", "shared message board tailcat host join people plugin"),
];

/// What the page of `section` leaves out at `level`: the next level that shows more, and a button label for it.
pub(super) fn hidden_groups(section: SettingsSection, level: SettingsLevel) -> Option<(SettingsLevel, String)> {
    let hidden = || GROUPS.iter().filter(move |item| item.available && item.section == section && item.level > level);
    let next = hidden().map(|item| item.level).min()?;
    let mut shown = hidden().filter(|item| item.level == next);
    let first = shown.next()?;
    let what = if shown.next().is_some() { "more" } else { first.heading };
    Some((next, format!("Show {what} in {}", next.label())))
}

fn search_settings(query: &str) -> impl Iterator<Item = Destination> + '_ {
    let exact = SettingsSection::ALL.into_iter().find(|section| section.label().eq_ignore_ascii_case(query.trim()));
    GROUPS.iter().copied().filter(|item| item.available).filter(move |item| {
        if let Some(section) = exact {
            return item.section == section;
        }
        query
            .split(|c: char| c.is_whitespace() || matches!(c, '+' | '-' | '_' | '/'))
            .filter(|word| !word.is_empty())
            .all(|word| {
                let contains = |s: &str| {
                    // Match the command without picking up "spinner" and "grouping".
                    if word.eq_ignore_ascii_case("pin") {
                        return s.split_whitespace().any(|part| part.eq_ignore_ascii_case(word));
                    }
                    s.as_bytes().windows(word.len()).any(|w| w.eq_ignore_ascii_case(word.as_bytes()))
                };
                contains(item.section.label()) || contains(item.heading) || contains(item.keywords)
                    || contains(item.capture_keywords)
            })
    })
}

#[derive(Clone, Default)]
struct Search {
    query: String,
    cursor: usize,
}

#[derive(Clone, Copy)]
struct Target {
    heading: &'static str,
    picked_on: Option<u64>,
    /// The page does not paint the heading, so its title is outlined instead.
    is_missing: bool,
}

fn target_id() -> Id {
    Id::unique("settings/search_target")
}

pub(super) fn targeting(ui: &Ui, heading: &str) -> bool {
    Target::get(ui).is_some_and(|target| target.heading == heading)
}

/// Scrolls to the heading or row called `heading` and outlines it, as picking its search result does.
pub(super) fn point_at(ctx: &egui::Context, heading: &'static str) {
    let target = Target { heading, picked_on: Some(ctx.cumulative_pass_nr()), is_missing: false };
    ctx.data_mut(|d| d.insert_temp(target_id(), target));
    ctx.request_repaint();
}

/// Whether a search result is outlined now. A part of a page that is painted from a cache has to be live then.
pub(super) fn is_pointing(ui: &Ui) -> bool {
    Target::get(ui).is_some()
}

impl Target {
    fn get(ui: &Ui) -> Option<Self> {
        ui.data(|d| d.get_temp(target_id()))
    }

    /// The results above the page disappear on the pass after selection.
    fn is_due(self, ui: &Ui) -> bool {
        self.picked_on.is_some_and(|pass| ui.ctx().cumulative_pass_nr() > pass)
    }

    fn outline(self, ui: &mut Ui, p: &Palette, rect: Rect, is_missing: bool) {
        if self.is_due(ui) {
            ui.scroll_to_rect_animation(rect.expand(12.0), Some(Align::Min), egui::style::ScrollAnimation::none());
            ui.data_mut(|d| d.insert_temp(target_id(), Target { picked_on: None, is_missing, ..self }));
        }
        ui.painter().rect_stroke(rect.expand(4.0), 4, Stroke::new(1.5, p.border_focus), StrokeKind::Outside);
    }
}

/// Outlines the heading or row called `title` if it is the search result that was picked.
pub(super) fn highlight(ui: &mut Ui, p: &Palette, title: &str, rect: Rect) {
    if let Some(target) = Target::get(ui).filter(|target| target.heading == title && !target.is_missing) {
        target.outline(ui, p, rect, false);
    }
}

/// Outlines the title of the page if the page did not paint the result that was picked. Call it after the page.
pub(super) fn show_title_instead(ui: &mut Ui, p: &Palette, title: Rect) {
    if let Some(target) = Target::get(ui).filter(|target| target.is_missing || target.is_due(ui)) {
        target.outline(ui, p, title, true);
    }
}

fn active_field() -> Id {
    Id::unique("settings/search_active_field")
}

pub(in crate::ui) fn wants_escape(ctx: &egui::Context) -> bool {
    ctx.memory(|m| m.data.get_temp::<Id>(active_field()).is_some_and(|id| m.had_focus_last_frame(id)))
}

pub(super) fn show(ui: &mut Ui, p: &Palette, section: &mut SettingsSection, level: &mut SettingsLevel) -> bool {
    let id = ui.make_persistent_id("search_settings");
    let mut state = ui.data_mut(|d| d.remove_temp::<Search>(id)).unwrap_or_default();
    // Escape clears egui focus before the search field sees the key.
    let (focused, was_focused) = ui.memory(|m| (m.has_focus(id), m.had_focus_last_frame(id)));
    let key = ui.input_mut(|i| {
        if !cfg!(target_arch = "wasm32") && i.consume_key(Modifiers::COMMAND, Key::F) {
            Some(Key::F)
        } else if (focused || was_focused) && !state.query.is_empty() && i.consume_key(Modifiers::NONE, Key::Escape) {
            Some(Key::Escape)
        } else if focused && !state.query.trim().is_empty() {
            [Key::ArrowDown, Key::ArrowUp, Key::Enter].into_iter().find(|&k| i.consume_key(Modifiers::NONE, k))
        } else {
            None
        }
    });
    if key.is_some() || ui.input(|i| i.pointer.any_pressed()) {
        ui.data_mut(|d| d.remove::<Target>(target_id()));
    }
    if key == Some(Key::Escape) {
        state.query.clear();
    }
    let shortcut = if cfg!(any(target_arch = "wasm32", target_os = "android", target_os = "ios")) {
        None
    } else if cfg!(target_os = "macos") {
        Some("⌘F")
    } else {
        Some("Ctrl+F")
    };
    let field = crate::ui::widgets::search_field_with_key(
        ui,
        p,
        "search_settings",
        &mut state.query,
        "Search all settings",
        ui.available_width(),
        shortcut,
    );
    if matches!(key, Some(Key::F | Key::Escape)) {
        field.request_focus();
        field.scroll_to_me(Some(Align::Center));
    }
    if field.changed() {
        state.cursor = 0;
    }
    let mut picked = None;
    if !state.query.trim().is_empty() {
        let mut results = [None; GROUPS.len()];
        let mut count = 0;
        for item in search_settings(&state.query) {
            results[count] = Some(item);
            count += 1;
        }
        ui.add_space(6.0);
        if count == 0 {
            ui.label(muted(p, "No settings found. Try a shorter search."));
        } else {
            state.cursor = match key {
                Some(Key::ArrowDown) => (state.cursor + 1) % count,
                Some(Key::ArrowUp) => (state.cursor + count - 1) % count,
                _ => state.cursor.min(count - 1),
            };
            const PAGE: usize = 5;
            let start = state.cursor / PAGE * PAGE;
            for (index, item) in results.into_iter().flatten().enumerate().skip(start).take(PAGE) {
                let selected = index == state.cursor;
                let detail = if item.level > *level {
                    match item.level {
                        SettingsLevel::Experimental => "Switch to Experimental",
                        Expert => "Switch to Expert",
                        _ => "Switch to Standard",
                    }
                } else if item.section.label() != item.heading {
                    item.section.label()
                } else {
                    item.section.category().1
                };
                let label = item.heading;
                let row = MenuRow { icon: Some(item.section.icon()), label, detail, selected, ..Default::default() };
                let response = menu_row(ui, p, row);
                if selected {
                    ui.painter().rect_stroke(response.rect, 5, Stroke::new(1.5, p.border_focus), StrokeKind::Inside);
                }
                if response.clicked() || selected && key == Some(Key::Enter) {
                    picked = Some(item);
                }
            }
            if count > PAGE {
                ui.horizontal(|ui| {
                    if IconButton::new(Icon::ChevronLeft, "Previous matches").small().show(ui, p).clicked() {
                        state.cursor = if start == 0 { count - 1 } else { start - 1 };
                    }
                    ui.label(muted(p, format!("{} to {} of {count}", start + 1, (start + PAGE).min(count))));
                    if IconButton::new(Icon::ChevronRight, "Next matches").small().show(ui, p).clicked() {
                        state.cursor = (start + PAGE).min(count) % count;
                    }
                });
            }
        }
    }
    ui.data_mut(|d| {
        if picked.is_none() && !state.query.is_empty() {
            d.insert_temp(active_field(), id);
        } else {
            d.remove::<Id>(active_field());
        }
    });
    let before = *level;
    if let Some(item) = picked {
        *section = item.section;
        *level = (*level).max(item.level);
        crate::session::remember_flag(section.category().0, false);
        field.surrender_focus();
        point_at(ui.ctx(), item.heading);
    } else {
        ui.data_mut(|d| d.insert_temp(id, state));
    }
    before != *level
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_playback_and_local_recognition_are_searchable() {
        for query in ["epic", "background playback"] {
            assert!(search_settings(query).any(|hit| hit.section == Voice && hit.heading == "Vibe Mode"));
        }
        if crate::dictation::CAPTURE_AVAILABLE {
            assert!(search_settings("tinyasr").any(|hit| hit.section == Voice && hit.heading == "On-device dictation"));
        }
    }

    #[test]
    fn keyboard_search_only_raises_the_level_on_activation() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let mut section = Appearance;
        let mut level = SettingsLevel::Simple;
        let mut frame = |key: Option<Key>, text: &str| {
            let mut input = egui::RawInput::default();
            if let Some(key) = key {
                let modifiers = if key == Key::F { Modifiers::COMMAND } else { Modifiers::NONE };
                for pressed in [true, false] {
                    input.events.push(egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
                }
            }
            if !text.is_empty() {
                input.events.push(egui::Event::Text(text.to_owned()));
            }
            let mut changed = false;
            let output = ctx.run_ui(input, |ui| {
                changed |= show(ui, &p, &mut section, &mut level);
            });
            output.drop_without_applying_deltas();
            (section, level, changed)
        };
        frame(Some(Key::F), "");
        frame(None, "sidebar");
        frame(Some(Key::ArrowDown), "");
        assert_eq!(frame(Some(Key::Escape), ""), (Appearance, SettingsLevel::Simple, false));
        frame(None, "sidebar");
        assert_eq!(frame(Some(Key::ArrowDown), ""), (Appearance, SettingsLevel::Simple, false));
        assert_eq!(frame(Some(Key::Enter), ""), (Sidebar, Standard, true));

        // Searching an Experimental feature from Standard raises the level to Experimental on Enter.
        frame(Some(Key::F), "");
        frame(None, "porffor aot");
        assert_eq!(
            frame(Some(Key::Enter), ""),
            (SettingsSection::Experimental, SettingsLevel::Experimental, true)
        );
    }

    #[test]
    fn sidebar_search_opens_the_right_group_at_standard() {
        for (query, heading) in [
            ("sidebar", "Layout & rows"),
            ("sidebar sort", "Layout & rows"),
            ("tools", "Tools & categories"),
            ("categories", "Tools & categories"),
            ("pin", "Tools & categories"),
            ("customize", "Tools & categories"),
            ("sidebar badges", "Tools & categories"),
            ("reset sidebar", "Tools & categories"),
            ("pin manager", "Sections"),
            ("inbox startup", "Sections"),
            ("sidebar cpu", "Workspace list details"),
        ] {
            let result = search_settings(query).next().unwrap();
            assert_eq!((result.section, result.heading, result.level), (Sidebar, heading, Standard), "{query}");
        }
    }

    #[test]
    fn destinations_cover_all_sections_and_respect_levels() {
        for section in SettingsSection::ALL {
            assert_eq!(search_settings(section.label()).next().unwrap().section, section);
            assert!(
                search_settings(section.label()).any(|item| item.section == section && item.level == section.minimum())
            );
        }
        assert!(GROUPS.iter().all(|item| item.level >= item.section.minimum()));
        for (query, heading, level) in [
            ("split pane gap", "Split view", Standard),
            ("bubble WIDTH", "Reading width", Standard),
            ("Your messages", "Reading width", Standard),
            ("titlebar", "Window", Standard),
            ("interface preset", "Interface preset", SettingsLevel::Simple),
            ("daredevil", "Interface preset", SettingsLevel::Simple),
            ("daily builder", "Interface preset", SettingsLevel::Simple),
            ("theme", "Theme", SettingsLevel::Simple),
            ("density", "Density", SettingsLevel::Simple),
            ("terminal colors", "Terminal style", SettingsLevel::Simple),
            ("Ctrl+Enter", "Composer", SettingsLevel::Simple),
            ("spellcheck", "Composer", SettingsLevel::Simple),
            ("default model", "New chats", SettingsLevel::Simple),
            ("harness", "New chats", SettingsLevel::Simple),
            ("steer queue", "While an agent is running", Standard),
            ("hide previews", "Notifications", SettingsLevel::Simple),
            ("auto update", "Updates", SettingsLevel::Simple),
            ("enhanced", "Timeline & tasks", Standard),
            ("kanban", "Tasks", Standard),
            ("mic delay", super::super::VOICE_INPUT, Standard),
            ("enable dictation", "Dictation", Standard),
            ("context biasing", "Context biasing", Standard),
            ("custom vocabulary", "Context biasing", Standard),
            ("review before sending", "Dictation", Standard),
            ("chat release to send", "Dictation", Standard),
            ("manager name", "Manager", Standard),
            ("instant commands", "Manager", Standard),
            ("log manager requests", "Log Manager requests", Expert),
            ("provider usage", "Running agents", Standard),
            ("terminal hooks", "Running agents", Standard),
            ("enable provider codex", "Providers", Standard),
            ("agent shell", "Shell", Expert),
            ("agent profiles", "Agent profiles", Standard),
            ("profile thinking", "Agent profiles", Standard),
            ("metadata instructions", "Metadata generation", Expert),
            ("workspace-sandbox", "Workspace limits", Expert),
            ("agent isolation", "Agent Isolation", Standard),
            ("bwrap", "Agent Isolation", Standard),
            ("egress allowlist", "Exceptions and egress rules", Standard),
            ("connectors", "Connectors", Standard),
            ("gmail", "Connectors", Standard),
            ("dropbox", "Connectors", Standard),
            ("slack", "Connectors", Standard),
            ("custom connector", "Connectors", Standard),
            ("model context protocol", "MCP", Standard),
            ("concurrent processes", "Git", Expert),
            ("git concurrency", "Git", Expert),
            ("starts per second", "Git", Expert),
            ("websocket port", "From anywhere", Standard),
            ("add remote", "Connect another computer", Standard),
            ("turn on relay", "Access from anywhere", Standard),
            ("needs pairing", "Saved remotes", Standard),
            ("rename daemon", "Connection", Standard),
            ("pairing qr", "Access from anywhere", Standard),
            ("revoke device", "Paired devices", Standard),
            ("network scan", "On this network", Standard),
            ("leave out credentials", "Clipboard sync", Standard),
            ("clipboard access tokens", "Clipboard sync", Standard),
            ("switch daemon", "Daemon runtime", Standard),
            ("hexu build", "Daemon runtime", Standard),
            ("daemon runtime", "Daemon runtime", Standard),
            ("daemon logs", "Logs", Standard),
            ("hexu workspace-sandbox", "Resource limits and hexu config", Expert),
            ("var-tmp-mount", "Resource limits and hexu config", Expert),
            ("hexu worktrees-root", "Resource limits and hexu config", Expert),
            ("directory shadows", "Resource limits and hexu config", Expert),
            ("hide .agents skills", "Resource limits and hexu config", Expert),
            ("migration conflicts", "Migration check", Expert),
            ("vsync", "Frame rate", Expert),
            ("fps hud", "Frame timing", Expert),
            ("porffor aot", "Compiled plugins", SettingsLevel::Experimental),
            ("qos", "Auto-optimize", SettingsLevel::Experimental),
            ("daemon plugin catalog", "Plugin catalog", SettingsLevel::Experimental),
            ("suspend to disk", "Agent Freeze", SettingsLevel::Experimental),
            ("tailcat", "Shared Board", SettingsLevel::Experimental),
            ("experimental", "Experimental", SettingsLevel::Experimental),
        ] {
            let item = search_settings(query).next().unwrap_or_else(|| panic!("nothing for {query}"));
            assert_eq!((item.heading, item.level), (heading, level), "{query}");
        }
        for query in ["microvm", "sandbox", "docker sbx", "edera", "firecracker", "libkrun", "isolation", "tart", "suspend"] {
            assert!(search_settings(query).any(|item| item.section == SettingsSection::Experimental
                && item.heading == "Run agents in microVMs" && item.level == SettingsLevel::Experimental), "{query}");
        }
        assert!(search_settings("branch names").any(|item| item.heading == "Metadata generation" && item.level == Expert));
        assert!(search_settings("standard paseo").any(|item| item.heading == "Daemon runtime" && item.level == Standard));
    }

    #[test]
    fn every_result_leads_to_a_heading_or_row_that_its_level_shows() {
        use super::super::tests::{show_screen, with_everything};
        let (ctx, mut state) = with_everything();
        // Opens `item` from the results at `level` and returns whether its page paints it.
        let mut is_painted = |item: &Destination, level: SettingsLevel| {
            state.config.settings_level = level;
            remember(SECTION_KEY, item.section);
            // The parts of the page come from the cache by the time the result is picked.
            for _ in 0..2 {
                show_screen(&ctx, &mut state, 1100.0);
            }
            let target = Target { heading: item.heading, picked_on: Some(0), is_missing: false };
            ctx.data_mut(|d| d.insert_temp(target_id(), target));
            show_screen(&ctx, &mut state, 1100.0);
            let target = ctx.data(|d| d.get_temp::<Target>(target_id())).unwrap();
            ctx.data_mut(|d| d.remove::<Target>(target_id()));
            assert!(target.picked_on.is_none(), "{} leads nowhere", item.heading);
            !target.is_missing
        };
        let mut wrong = Vec::new();
        for item in GROUPS {
            if !is_painted(item, item.level) {
                wrong.push(format!("{:?} does not show {} at {:?}", item.section, item.heading, item.level));
            }
            let below = SettingsLevel::ALL.into_iter().rfind(|&level| level < item.level && level >= item.section.minimum());
            if let Some(below) = below.filter(|&below| is_painted(item, below)) {
                wrong.push(format!("{:?} already shows {} at {below:?}", item.section, item.heading));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn a_page_names_what_the_next_level_adds() {
        use SettingsLevel::Simple;
        for (section, level, expected) in [
            (Appearance, Simple, Some((Standard, "Show Window in Standard"))),
            (Typography, Simple, Some((Standard, "Show more in Standard"))),
            (Notifications, Simple, Some((Standard, "Show Events in Standard"))),
            (Notifications, Standard, None),
            (Manager, Standard, Some((Expert, "Show Log Manager requests in Expert"))),
            (Agents, Standard, Some((Expert, "Show more in Expert"))),
            (LocalDaemon, Standard, Some((Expert, "Show more in Expert"))),
            (Plugins, Standard, Some((SettingsLevel::Experimental, "Show Build from source in Experimental"))),
            (Updates, Simple, None),
        ] {
            let hidden = hidden_groups(section, level);
            let hidden = hidden.as_ref().map(|(level, label)| (*level, label.as_str()));
            assert_eq!(hidden, expected, "{section:?} {level:?}");
        }
    }
}
