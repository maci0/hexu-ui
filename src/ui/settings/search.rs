use super::*;
use SettingsSection::*;
use egui::{Id, Key, Modifiers};

#[derive(Clone, Copy)]
struct Destination {
    section: SettingsSection,
    heading: &'static str,
    level: SettingsLevel,
    keywords: &'static str,
}

const fn group(section: SettingsSection, heading: &'static str, keywords: &'static str) -> Destination {
    Destination { section, heading, level: section.minimum(), keywords }
}

const fn advanced(mut item: Destination, level: SettingsLevel) -> Destination {
    item.level = level;
    item
}

use SettingsLevel::{Expert, Standard};

const GROUPS: &[Destination] = &[
    group(
        Appearance,
        "Theme",
        "colors colours gallery auto system light dark zinc midnight claude ghostty nikus pure black antigravity afterburner vista aero liquid glass windows xp win2k winxp 2000 mac os 9 macos9 platinum classic-mac os9 plugin themes retro accessibility pair high contrast catppuccin mocha latte tokyo night gruvbox rosé rose pine dawn nextstep openstep e-ink eink paper",
    ),
    group(Appearance, "Window", "window titlebar title bar frame system custom native"),
    group(Appearance, "Density", "compact comfortable default spacing rows"),
    group(
        Appearance,
        "Terminal style",
        "terminal colors scheme palette ansi white black console match app tokyo night gruvbox solarized nord catppuccin mocha latte rose rosé pine dawn",
    ),
    group(Appearance, "Calm", "zen mode grayscale grey distractions effects"),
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
    group(Appearance, "Frame rate", "vsync max fps custom limit uncapped display refresh power"),
    group(
        Typography,
        "Text size",
        "font size specimen typography zoom scale interface ui conversation chat code terminal",
    ),
    group(Typography, "Split view", "split pane gap divider spacing resize layout"),
    advanced(group(Typography, "Code font", "typography terminal monospace family installed jetbrains mono"), Standard),
    advanced(
        group(
            Typography,
            "Reading width",
            "chat conversation width focus default wide full user bubble percent % your messages",
        ),
        Standard,
    ),
    group(
        Sidebar,
        "Layout & rows",
        "preview density spacing compact comfortable default sort by status recent created alphabetical order workspace names title branch trailing indicator row detail timestamp changes provider",
    ),
    group(
        Sidebar,
        "Tools & categories",
        "customize customise configure category groups show hide visibility pin unpin favorites favourites badges counts reset defaults automation skills shortcuts views insights system accounts safety cleanup plugins",
    ),
    group(
        Sidebar,
        "Sections & Manager",
        "order move top level visibility show hide inbox working tasks card tools expand collapse remember default startup pin chat assistant name dictation shortcut tabs rail",
    ),
    group(Sidebar, "Workspace list details", "agents subagents cpu use nest projects grouping nested workspaces"),
    group(
        Keybindings,
        "Keyboard shortcuts",
        "keybindings shortcuts hotkeys chords remap bindings conflicts reset split maximize",
    ),
    group(
        Chat,
        "Composer",
        "send with shortcut enter ctrl cmd newline while agent running steer queue interrupt behavior",
    ),
    group(Chat, "Links", "open links in browser external built in web default url"),
    advanced(
        group(
            Chat,
            "Conversation",
            "display mode collapse turns tools tool calls full expand reasoning thinking overview card",
        ),
        Standard,
    ),
    group(BetterPaseo, "Better Paseo", "use enable basic timeline tasks"),
    group(
        BetterPaseo,
        "Timeline",
        "chat agent steps simple standard detailed program icons open failed calls details panel reply details model tokens cost quote buttons",
    ),
    group(BetterPaseo, "Tasks", "board kanban sidebar card fold empty lanes"),
    group(
        Voice,
        super::VOICE_INPUT,
        "microphone mic input test dictate dictation hold space delay keyboard shortcut toggle ctrl cmd d",
    ),
    group(
        Voice,
        "Audio",
        "mute system audio speakers output while dictating recording restore",
    ),
    group(
        Voice,
        "Context biasing",
        "dictation context biasing vocabulary custom terms phrases workspace files phonetic rescoring",
    ),
    group(
        Voice,
        "Dictation",
        "enable speech to text stt transcription review before sending manager dictation Ctrl+Space chat hold Space release to send provider local language compute device auto cpu gpu openai api key base url model whisper transcribe vibe mode instant interface commands log manager requests slow failed context biasing custom vocabulary",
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
    group(Notifications, "Notifications", "desktop alerts sound quiet standard needs input mode hide previews privacy sensitive titles messages send test"),
    advanced(
        group(Notifications, "Events", "alerts permission question agent failed error finished plugins"),
        Standard,
    ),
    group(Agents, "Agent profiles", "create edit duplicate delete provider model mode thinking system prompt notes"),
    group(Agents, "Running agents", "resume after restart prompt release idle cleanup archive merged workspaces check provider usage account terminal agent hooks notifications"),
    advanced(group(Agents, "Running agents", "shell executable path login custom bash zsh"), Expert),
    advanced(
        group(
            Agents,
            "Workspace limits",
            "sandbox keep together memory ram cpu swap tasks processes threads resource limits cgroup systemd job process group containment",
        ),
        Expert,
    ),
    advanced(group(Agents, "Metadata generation", "instructions workspace titles branch names commits pull request drafts"), Expert),
    advanced(group(Agents, "System prompt", "paseo instructions append default"), Expert),
    advanced(
        group(Agents, "Tools", "give tools plugins orchestration schedules heartbeats pull requests browser"),
        Expert,
    ),
    advanced(
        group(
            Agents,
            "Providers",
            "enable provider instance settings model codex claude opencode antigravity queued messages",
        ),
        Expert,
    ),
    group(
        Budgets,
        "Budgets",
        "session tokens input output limit cost usd dollars spending stop the active turn warn cap apply reset default",
    ),
    group(Skills, "Skills", "install update outdated hexu-ui hexu paseo daemon computer"),
    group(Git, "Git", "use ugit commands processes limits concurrent concurrency parallel starts per second rate"),
    group(Git, "Worktrees", "worktree root directory folder path managed"),
    group(BugReports, "Bug reports", "crashes logs hexu-ui hexud daemon hexu cli"),
    group(BugReports, "Steps", "triage cause fix issue pull request full auto automatic approval"),
    group(BugReports, "Agent", "provider model time limit crashes per day instructions folder sandbox"),
    group(BugReports, "GitHub", "repository known crashes look up draft pull requests git name address"),
    group(BugReports, "Privacy", "remove personal data redact words secrets"),
    group(BugReports, "Requirements", "checks dependencies"),
    group(BugReports, "Try it", "test crash"),
    group(
        Plugins,
        "Plugins",
        "extensions installed enabled discover catalog directory install updates reload remove logs source author built in pages browser yolo subscriptions aliases computer use ui",
    ),
    advanced(
        group(
            Plugins,
            "Compiled plugins",
            "cache build from source compile all",
        ),
        SettingsLevel::Experimental,
    ),
    group(Connection, "Pair another device", "show pairing qr code copy link phone scan relay"),
    group(Connection, "Daemon", "websocket ws wss url host port address pairing link password save reconnect status fingerprint default 6767"),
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
    group(Connection, "Saved remotes", "hosts switch relay remove"),
    group(Connection, "Add a remote", "save name address pairing link password host"),
    group(LocalDaemon, "Local daemon", "hexu status start stop restart reload install refresh home endpoint listen port"),
    group(
        LocalDaemon,
        "Daemon runtime",
        "switch daemon standard paseo hexu build daemon runtime hexud native",
    ),
    group(
        LocalDaemon,
        "Resource limits and hexu config",
        "launcher memory cpu ram mounts swap tasks sandbox configuration reset workspace containment cgroup systemd job process group ulimit tmpfs bind var tmp npm scratch cache ugit worktrees root",
    ),
    group(LocalDaemon, "Logs and diagnostics", "daemon logs lines doctor migration check safe fixes copy refresh"),
    group(LocalDaemon, "Installed releases", "local versions release history roll back rollback"),
    group(Doctor, "Doctor", "health check issues warnings outdated skills report json run again"),
    group(Doctor, "Daemon", "endpoint listener port executable"),
    group(Doctor, "Installation", "release prefix paseo home folders executable another installation restart reload"),
    group(
        SettingsSection::Experimental,
        "Experimental",
        "experimental preview beta labs flags unstable opt in reset all",
    ),
    group(
        SettingsSection::Experimental,
        "Features",
        "porffor aot compiled plugins tsx ts native shared library official daemon plugin catalog bundles registry",
    ),
    group(
        SettingsSection::Experimental,
        "Auto-optimize",
        "qos resources agent priority background scheduling cpu disk pressure",
    ),
    group(
        SettingsSection::Experimental,
        "Run agents in microVMs",
        "microvm sandbox docker sbx edera firecracker libkrun isolation smolvm tart lima apple container suspend resume offline",
    ),
    group(
        Updates,
        "Updates",
        "hexu-ui check auto update download updates restart automatically install version release github rollback roll back earlier skipped",
    ),
    group(Updates, "hexu daemon", "paseo hexud launcher cli check install restart reload update rollback roll back skipped"),
    advanced(group(Updates, "Diagnostics", "frame timing performance fps hud cpu graphs"), Expert),
];

fn search_settings(query: &str) -> impl Iterator<Item = Destination> + '_ {
    let exact = SettingsSection::ALL.into_iter().find(|section| section.label().eq_ignore_ascii_case(query.trim()));
    GROUPS.iter().copied().filter(move |item| {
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
}

fn target_id() -> Id {
    Id::unique("settings/search_target")
}

pub(super) fn targeting(ui: &Ui, heading: &str) -> bool {
    ui.data(|d| d.get_temp::<Target>(target_id())).is_some_and(|target| target.heading == heading)
}

pub(super) fn highlight(ui: &mut Ui, p: &Palette, title: &str, rect: Rect) {
    if let Some(target) = ui.data(|d| d.get_temp::<Target>(target_id()))
        && target.heading == title
    {
        // The results above the page disappear on the pass after selection.
        if target.picked_on.is_some_and(|pass| ui.ctx().cumulative_pass_nr() > pass) {
            ui.scroll_to_rect_animation(rect.expand(12.0), Some(Align::Min), egui::style::ScrollAnimation::none());
            ui.data_mut(|d| d.insert_temp(target_id(), Target { picked_on: None, ..target }));
        }
        ui.painter().rect_stroke(rect.expand(4.0), 4, Stroke::new(1.5, p.border_focus), StrokeKind::Outside);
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
        if i.consume_key(Modifiers::COMMAND, Key::F) {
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
    let field = crate::ui::widgets::search_field_with_key(
        ui,
        p,
        "search_settings",
        &mut state.query,
        "Search all settings",
        ui.available_width(),
        Some(if cfg!(target_os = "macos") { "⌘F" } else { "Ctrl+F" }),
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
                        Standard => "Switch to Standard",
                        SettingsLevel::Simple => item.section.label(),
                    }
                } else if item.section.label() != item.heading {
                    item.section.label()
                } else {
                    item.section.category().1
                };
                let label = match (item.section, item.heading, item.level) {
                    (Agents, "Running agents", Expert) => "Agent shell",
                    _ => item.heading,
                };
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
        let picked_on = Some(ui.ctx().cumulative_pass_nr());
        ui.data_mut(|d| d.insert_temp(target_id(), Target { heading: item.heading, picked_on }));
        ui.ctx().request_repaint();
    } else {
        ui.data_mut(|d| d.insert_temp(id, state));
    }
    before != *level
}

#[cfg(test)]
mod tests {
    use super::*;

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
            ("pin manager", "Sections & Manager"),
            ("inbox startup", "Sections & Manager"),
            ("sidebar cpu", "Workspace list details"),
        ] {
            let result = search_settings(query).next().unwrap();
            assert_eq!((result.section, result.heading, result.level), (Sidebar, heading, Standard), "{query}");
        }
    }

    #[test]
    fn split_pane_gap_is_searchable_from_simple_settings() {
        let item = search_settings("split pane gap").next().unwrap();
        assert_eq!(item.section, Typography);
        assert_eq!(item.heading, "Split view");
        assert_eq!(item.level, SettingsLevel::Simple);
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
            ("bubble WIDTH", "Reading width", Standard),
            ("bubble width", "Reading width", Standard),
            ("Your messages", "Reading width", Standard),
            ("Ctrl+Enter", "Composer", SettingsLevel::Simple),
            ("mic delay", super::super::VOICE_INPUT, Standard),
            ("manager name", "Sections & Manager", Standard),
            ("enable dictation", "Dictation", Standard),
            ("context biasing", "Context biasing", Standard),
            ("custom vocabulary", "Context biasing", Standard),
            ("review before sending", "Dictation", Standard),
            ("instant commands", "Dictation", Standard),
            ("log manager requests", "Dictation", Standard),
            ("chat release to send", "Dictation", Standard),
            ("pairing qr", "Pair another device", SettingsLevel::Simple),
            ("network scan", "On this network", SettingsLevel::Simple),
            ("fps hud", "Diagnostics", Expert),
            ("hide previews", "Notifications", SettingsLevel::Simple),
            ("provider usage", "Running agents", Standard),
            ("terminal hooks", "Running agents", Standard),
            ("metadata instructions", "Metadata generation", Expert),
            ("concurrent processes", "Git", Expert),
            ("git concurrency", "Git", Expert),
            ("starts per second", "Git", Expert),
            ("agent shell", "Running agents", Expert),
            ("agent profiles", "Agent profiles", Standard),
            ("profile thinking", "Agent profiles", Standard),
            ("leave out credentials", "Clipboard sync", SettingsLevel::Simple),
            ("clipboard access tokens", "Clipboard sync", SettingsLevel::Simple),
            ("terminal colors", "Terminal style", SettingsLevel::Simple),
            ("porffor aot", "Features", SettingsLevel::Experimental),
            ("qos", "Auto-optimize", SettingsLevel::Experimental),
            ("daemon plugin catalog", "Features", SettingsLevel::Experimental),
            ("experimental", "Experimental", SettingsLevel::Experimental),
            ("switch daemon", "Daemon runtime", SettingsLevel::Simple),
            ("hexu build", "Daemon runtime", SettingsLevel::Simple),
            ("daemon runtime", "Daemon runtime", SettingsLevel::Simple),
            ("websocket port", "Daemon", SettingsLevel::Simple),
            ("workspace-sandbox", "Workspace limits", Expert),
            ("hexu workspace-sandbox", "Resource limits and hexu config", SettingsLevel::Simple),
            ("var-tmp-mount", "Resource limits and hexu config", SettingsLevel::Simple),
            ("hexu worktrees-root", "Resource limits and hexu config", SettingsLevel::Simple),
        ] {
            let item = search_settings(query).next().unwrap();
            assert_eq!((item.heading, item.level), (heading, level));
        }
        for query in ["microvm", "sandbox", "docker sbx", "edera", "firecracker", "libkrun", "isolation", "tart", "suspend"] {
            assert!(search_settings(query).any(|item| item.section == SettingsSection::Experimental
                && item.heading == "Run agents in microVMs" && item.level == SettingsLevel::Experimental), "{query}");
        }
        assert!(search_settings("branch names").any(|item| item.heading == "Metadata generation" && item.level == Expert));
        assert!(search_settings("standard paseo").any(|item| {
            item.section == SettingsSection::LocalDaemon
                && item.heading == "Daemon runtime"
                && item.level == SettingsLevel::Simple
        }));
        assert!(search_settings("plugin catalog").any(|item| {
            item.section == SettingsSection::Experimental
                && item.heading == "Features"
                && item.level == SettingsLevel::Experimental
        }));
    }
}
