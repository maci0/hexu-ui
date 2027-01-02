use super::*;
use crate::protocol::{AgentSnapshot, WorkspaceDescriptor};
use crate::state::AgentEntry;

fn fixture() -> (egui::Context, AppState) {
    let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
    let (cmd_tx, _) = tokio::sync::mpsc::unbounded_channel();
    let (_, event_rx) = crossbeam_channel::unbounded();
    state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
    state.connection = crate::state::ConnectionState::Connected(Default::default());
    for (id, name) in [("ws-1", "hexu docs"), ("ws-2", "billing api")] {
        let workspace = WorkspaceDescriptor { id: id.into(), name: name.into(), ..Default::default() };
        state.workspaces.insert(id.into(), workspace);
    }
    for (id, title) in [("a", "Fix the login page"), ("b", "Release notes")] {
        let snapshot = AgentSnapshot {
            id: id.into(),
            cwd: "/repo".into(),
            workspace_id: Some("ws-1".into()),
            title: Some(title.into()),
            ..Default::default()
        };
        state.agents.insert(id.into(), AgentEntry::from_snapshot(snapshot, None));
    }
    state.rebuild_sorted_agents();
    state.rebuild_sorted_workspaces();
    state.select_workspace("ws-1".into());
    state.select_agent("a".into());
    (ctx, state)
}

fn steps(state: &AppState, text: &str) -> Option<Vec<Step>> {
    plan(state, text).map(|plan| plan.steps)
}

const DOCKED: Step = Step::Vibe { on: true, docked: true };
const VIBE: Step = Step::Vibe { on: true, docked: false };

fn setting(key: &'static str, value: impl Into<Value>) -> Step {
    Step::Setting { key, value: value.into() }
}

#[test]
fn vibe_mode_opens_docked_when_it_must_not_be_fullscreen() {
    let (_, state) = fixture();
    for text in [
        "turn on vibe mode, but dont make it fullscreen",
        "Turn on Vibe Mode, but don't make it full screen.",
        "Turn on vibe mode but do not make it full screen",
        "Hey, can you please turn on vibe mode, but not in fullscreen?",
        "start vibe mode without fullscreen",
        "vibe mode, not full screen",
        "Turn on Vibe Mode and keep it small.",
        "turn vibe mode on but don't go fullscreen",
        "minimize vibe mode",
    ] {
        assert_eq!(steps(&state, text), Some(vec![DOCKED]), "{text}");
    }
    for text in ["turn on vibe mode", "Vibe Mode.", "Start vibing", "turn on vibe mode and make it full screen"] {
        assert_eq!(steps(&state, text), Some(vec![VIBE]), "{text}");
    }
    assert_eq!(steps(&state, "Exit vibe mode"), Some(vec![Step::Vibe { on: false, docked: false }]));
}

#[test]
fn common_commands_are_understood() {
    let (_, state) = fixture();
    let run = |command| vec![Step::Run(command)];
    for (text, expected) in [
        ("Open the settings.", run(Command::Settings)),
        ("Show me the agent graph", run(Command::Open(Page::AgentGraph))),
        ("open statistics", run(Command::Open(Page::Statistics))),
        ("Show the git changes.", run(Command::ExplorerTab(ExplorerTab::Changes))),
        ("open the tasks in the sidebar", run(Command::ExplorerTab(ExplorerTab::Tasks))),
        ("open tasks", run(Command::Open(Page::Tasks))),
        ("Open a new chat", run(Command::NewAgentInWorkspace)),
        ("zoom in please", run(Command::ZoomIn)),
        ("split the screen to the right", run(Command::SplitHorizontal)),
        ("Hide the side bar", vec![Step::Set(Command::ToggleSidebar, false)]),
        ("turn on zen mode", vec![Step::Set(Command::ToggleZen, true)]),
        ("Turn off V-Sync.", vec![setting("vsync", false)]),
        ("turn the animations off", vec![setting("animateInterface", false)]),
        ("mute notifications", vec![setting("alerts.sound", false)]),
        ("switch to the light theme", vec![Step::Theme(ThemeKind::Light)]),
        ("Switch 2 The Dark Theme.", vec![Step::Theme(ThemeKind::PaseoDark)]),
        ("make it dark", vec![Step::Theme(ThemeKind::PaseoDark)]),
        ("set the frame rate to 120", vec![setting("maxFps", 120)]),
        ("set the terminal theme to Tokyo Night", vec![setting("terminalTheme", "tokyoNight")]),
        ("open voice settings", vec![Step::SettingsSection("voice")]),
        ("switch to the billing API workspace", vec![Step::Workspace("ws-2".into())]),
        ("Go to the Hexo docs workspace.", vec![Step::Workspace("ws-1".into())]),
        ("open release notes", vec![Step::Agent("b".into())]),
        ("Hey Hexu, open the settings", run(Command::Settings)),
        ("switch to anti gravity light theme", vec![Step::Theme(ThemeKind::AntigravityLight)]),
        ("switch to eink theme", vec![Step::Theme(ThemeKind::EInk)]),
    ] {
        assert_eq!(steps(&state, text), Some(expected), "{text}");
    }
    assert_eq!(
        plan(&state, "set the terminal theme to Tokyo Night").unwrap().label,
        "Terminal theme: Tokyo Night",
    );
    assert_eq!(
        plan(&state, "open bug report settings").unwrap().label,
        "Settings: bug reports",
    );
}

#[test]
fn maximize_and_restore_pane_labels_stay_natural() {
    let (_, mut state) = fixture();
    state.split_active(crate::tabs_layout::SplitAxis::Horizontal, None);
    assert_eq!(
        plan(&state, "maximize this pane").unwrap().label,
        "Maximize active pane",
    );
    assert_eq!(
        plan(&state, "restore the split layout").unwrap().label,
        "Restore split layout",
    );
}

#[test]
fn several_commands_run_in_the_order_said() {
    let (_, state) = fixture();
    assert_eq!(
        steps(&state, "Switch to light mode, hide the sidebar and then turn on vibe mode, but not fullscreen"),
        Some(vec![Step::Theme(ThemeKind::Light), Step::Set(Command::ToggleSidebar, false), DOCKED]),
    );
}

#[test]
fn text_size_follows_the_current_size() {
    let (_, state) = fixture();
    let size = state.local_setting("codeFontSize").and_then(|size| size.as_f64()).unwrap();
    assert_eq!(steps(&state, "make the code font bigger"), Some(vec![setting("codeFontSize", size + 1.0)]));
    assert_eq!(steps(&state, "set the chat font size to fifteen"), Some(vec![setting("contentFontSize", 15.0)]));
    assert_eq!(steps(&state, "set the chat font size to 12.5"), None);
}

#[test]
fn anything_not_fully_understood_is_left_to_the_manager() {
    let (_, state) = fixture();
    for text in [
        "",
        "and",
        "don't turn on vibe mode",
        "do not open the settings",
        "never hide the sidebar",
        "turn on vibe mode and",
        "turn on vibe mode in ten minutes",
        "turn on vibe mode when the tests pass",
        "turn on vibe mode and fix the login bug",
        "how do I turn on vibe mode?",
        "why is the sidebar hidden",
        "is vibe mode on",
        "open the settings file in the repo",
        "open the settings and change the model to something faster",
        "show me the changes from yesterday",
        "show my notifications",
        "add a dark theme",
        "make the login page dark",
        "implement zen mode",
        "switch to the invoicing workspace",
        "close all agents",
        "archive this workspace",
        "delete the billing api workspace",
        "stop the agent",
        "restart the daemon",
        "approve everything",
        "turn on yolo mode",
    ] {
        assert_eq!(plan(&state, text), None, "{text}");
    }
    let long = "please ".repeat(200) + "zoom in";
    assert_eq!(plan(&state, &long), None);
}

#[test]
fn every_setting_step_is_accepted_and_has_a_name() {
    let (ctx, mut state) = fixture();
    let phrases = PHRASES.iter().map(|(_, step)| step.clone());
    let switches = SWITCHES.iter().map(|(_, switch)| switch.step(true));
    let themes = ["dark", "light", "classic", "tokyo night", "gruvbox", "solarized", "nord"]
        .map(|name| steps(&state, &format!("set the terminal theme to {name}")).expect(name).remove(0));
    let sizes = ["ui", "chat", "code", "terminal"]
        .map(|part| steps(&state, &format!("set the {part} font size to 14")).expect(part).remove(0));
    let limit = steps(&state, "limit the fps to 60").unwrap().remove(0);
    for step in phrases.chain(switches).chain(themes).chain(sizes).chain([limit]) {
        if let Step::Setting { key, value } = &step {
            assert_ne!(setting_name(key), "Setting", "{key}");
            assert!(state.local_setting(key).is_some(), "{key}");
            assert_eq!(state.set_local_setting(&ctx, key, value), Ok(()), "{key}");
            assert_eq!(state.local_setting(key).as_ref().map(|now| now.as_f64().map_or(now.clone(), Value::from)), Some(value.as_f64().map_or(value.clone(), Value::from)), "{key}");
        }
    }
}

#[test]
fn every_named_settings_section_exists() {
    let (_, state) = fixture();
    for (_, step) in PLACES {
        if let Step::SettingsSection(name) = step {
            let mut level = state.config.settings_level;
            assert!(crate::ui::settings::open_section_by_name(name, &mut level), "{name}");
        }
    }
}

#[test]
fn a_docked_vibe_mode_never_asks_for_fullscreen() {
    let (ctx, mut state) = fixture();
    let fullscreen = |ctx: &egui::Context| {
        ctx.viewport(|viewport| viewport.commands.iter().any(|command| matches!(command, egui::ViewportCommand::Fullscreen(true))))
    };
    plan(&state, "turn on vibe mode but don't make it fullscreen").unwrap().run(&ctx, &mut state).unwrap();
    assert!(state.vibe.is_running());
    assert!(!fullscreen(&ctx));
    plan(&state, "exit vibe mode").unwrap().run(&ctx, &mut state).unwrap();
    assert!(!state.vibe.is_running());
    plan(&state, "turn on vibe mode").unwrap().run(&ctx, &mut state).unwrap();
    assert!(fullscreen(&ctx));
}

#[test]
fn a_switch_that_is_already_right_stays() {
    let (ctx, mut state) = fixture();
    for on in [false, false, true, true] {
        let text = if on { "show the sidebar" } else { "hide the sidebar" };
        plan(&state, text).unwrap().run(&ctx, &mut state).unwrap();
        assert_eq!(is_on(Command::ToggleSidebar, &state), on);
    }
    for pinned in [true, true, false, false] {
        let text = if pinned { "pin this workspace" } else { "unpin this workspace" };
        let planned = plan(&state, text).expect(text);
        assert_eq!(
            planned.label,
            if pinned { "Pin current workspace" } else { "Unpin current workspace" }
        );
        planned.run(&ctx, &mut state).unwrap();
        assert_eq!(state.workspace_is_pinned("ws-1"), pinned);
    }
}

#[test]
fn numbers_can_be_written_as_words() {
    for (text, value) in [("14", 14), ("fourteen", 14), ("sixty", 60), ("forty four", 44), ("one hundred twenty", 120), ("one hundred and forty four", 144)] {
        let words = words(text);
        assert_eq!(number(&words, 0), Some((words.len(), value)), "{text}");
    }
    assert_eq!(number(&words("many"), 0), None);
}

/// The phrases that `scripts/voice-command-bench.mts` says.
#[test]
fn the_spoken_benchmark_phrases_do_what_they_say() {
    #[derive(serde::Deserialize)]
    struct Phrase {
        say: String,
        does: Option<String>,
    }
    let (_, mut state) = fixture();
    state.workspaces.get_mut("ws-2").unwrap().name = "billing".into();
    state.plugins.push(crate::plugins::PluginListItem {
        id: crate::accounts::PLUGIN.into(),
        enabled: true,
        status: "running".into(),
        ..Default::default()
    });
    let phrases: Vec<Phrase> = serde_json::from_str(include_str!("../../../../testdata/voice-commands.json")).unwrap();
    let wrong: Vec<_> = phrases
        .iter()
        // A build without libghostty-vt has no terminals.
        .filter(|phrase| cfg!(hexu_ui_ghostty) || phrase.does.as_deref() != Some("Split with terminal"))
        .map(|phrase| (&phrase.say, plan(&state, &phrase.say).map(|plan| plan.label), phrase.does.clone()))
        .filter(|(_, does, wanted)| does != wanted)
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}
