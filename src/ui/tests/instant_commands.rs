use super::*;
use crate::client::{DaemonEvent, UiCommand};
use crate::manager::request_log::{Input, Outcome};
use crate::state::{ActiveView, ConnectionState};
use egui::{Key, Modifiers};

struct Fixture {
    ctx: egui::Context,
    state: AppState,
    sent: tokio::sync::mpsc::UnboundedReceiver<UiCommand>,
    daemon: crossbeam_channel::Sender<DaemonEvent>,
}

impl Fixture {
    fn new() -> Self {
        let (ctx, mut state) = test_ctx_and_state();
        let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
        let (daemon, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        state.connection = ConnectionState::Connected(Default::default());
        state.plugins.push(crate::plugins::PluginListItem {
            id: crate::manager::PLUGIN.into(),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
        state.manager.agent_id = Some("manager".into());
        let mut fixture = Self { ctx, state, sent, daemon };
        fixture.frame(1.0, vec![]);
        fixture
    }

    fn frame(&mut self, now: f64, events: Vec<egui::Event>) {
        let mut input = raw_input(events);
        input.time = Some(now);
        input.focused = true;
        self.ctx.run_ui(input, |ui| crate::ui::render_app(ui, &mut self.state)).textures_delta.clear();
    }

    fn shortcut(&mut self, now: f64, pressed: bool) {
        self.frame(now, vec![egui::Event::Key {
            key: Key::Space,
            physical_key: Some(Key::Space),
            pressed,
            repeat: false,
            modifiers: Modifiers::CTRL,
        }]);
    }

    /// Presses Ctrl+Space and hears `text`, which is not final yet.
    fn hear(&mut self, text: &str) -> String {
        self.shortcut(2.0, true);
        let id = self.state.dictation.stream_id().expect("a recording").to_owned();
        let _ = self.state.dictation.on_ack(&id, -1);
        self.state.dictation.ingest_frame(crate::dictation::analyze_pcm16_frame(&[0; 1280]), true);
        self.partial(&id, text);
        self.frame(2.1, vec![]);
        id
    }

    fn partial(&self, id: &str, text: &str) {
        self.daemon.send(DaemonEvent::DictationPartial { dictation_id: id.into(), text: text.into() }).unwrap();
    }

    fn last(&mut self, id: &str, text: &str) {
        self.daemon.send(DaemonEvent::DictationFinal { dictation_id: id.into(), text: text.into() }).unwrap();
        self.frame(3.0, vec![]);
    }

    fn ready(&mut self) -> Option<String> {
        self.state.instant_manager_command().map(|plan| plan.label.clone())
    }

    /// What the Manager got.
    fn messages(&mut self) -> Vec<String> {
        std::iter::from_fn(|| self.sent.try_recv().ok())
            .filter_map(|command| match command {
                UiCommand::SendMessage { text, .. } => Some(text),
                _ => None,
            })
            .collect()
    }

    fn quiet(&mut self, seconds: f32) {
        for _ in 0..(seconds / 0.04).ceil() as usize {
            self.state.dictation.ingest_frame(crate::dictation::analyze_pcm16_frame(&[0; 1280]), true);
        }
    }
}

#[test]
fn a_command_is_known_while_the_user_speaks_and_runs_on_the_final_text() {
    let mut f = Fixture::new();
    let id = f.hear("turn on vibe mode");
    assert_eq!(f.ready().as_deref(), Some("Vibe Mode on"));
    f.partial(&id, "Turn on Vibe Mode, but don't make it full screen.");
    f.frame(2.4, vec![]);
    assert_eq!(f.ready().as_deref(), Some("Vibe Mode on, in the dock"));
    assert!(!f.state.vibe.is_running(), "nothing runs before the user is done");

    f.shortcut(2.6, false);
    f.last(&id, "Turn on Vibe Mode, but don't make it full screen.");
    assert!(f.state.vibe.is_running() && f.state.vibe.minimized);
    assert!(!f.state.manager.dictation.open);
    assert_eq!(f.messages(), Vec::<String>::new());

    f.frame(3.1, vec![]);
    let logged = f.state.manager.log.written.pop().expect("a logged request");
    assert_eq!(logged.outcome, Outcome::Instant);
    assert_eq!(logged.input, Input::Held);
    assert_eq!(logged.command.as_deref(), Some("Vibe Mode on, in the dock"));
    assert!(logged.first_word <= logged.command_known && logged.command_known <= logged.released && logged.released <= logged.shown);
}

#[test]
fn a_request_to_the_manager_is_logged_unless_that_is_off() {
    for is_logged in [true, false] {
        let mut f = Fixture::new();
        f.state.config.log_manager_requests = is_logged;
        let id = f.hear("what is new");
        f.shortcut(2.6, false);
        f.last(&id, "What is new?");
        assert_eq!(f.messages().len(), 1);
        for event in [
            serde_json::json!({ "type": "reasoning", "text": "hm" }),
            serde_json::json!({ "type": "assistant_message", "text": "Not much." }),
        ] {
            let item = serde_json::from_value(event).unwrap();
            f.state.manager.log.item(&item);
        }
        f.daemon.send(DaemonEvent::TurnEnded { agent_id: "manager".into(), outcome: crate::client::TurnOutcome::Completed }).unwrap();
        f.frame(3.2, vec![]);
        let logged: Vec<_> = f.state.manager.log.written.iter().map(|record| (record.text.as_str(), record.outcome)).collect();
        assert_eq!(logged, if is_logged { vec![("What is new?", Outcome::Done)] } else { vec![] });
    }
}

#[test]
fn the_next_message_tells_the_manager_what_was_done_once() {
    let mut f = Fixture::new();
    let id = f.hear("open the settings");
    f.shortcut(2.6, false);
    f.last(&id, "Open the settings.");
    assert_eq!(f.state.active_view, ActiveView::Settings);

    f.state.manager.dictation.open = true;
    f.state.manager.dictation.text = "What did I just open?".into();
    assert!(f.state.submit_manager_dictation(&f.ctx.clone()));
    let messages = f.messages();
    assert_eq!(messages.len(), 1);
    assert!(messages[0].contains(r#""alreadyDoneByHexu":["#), "{messages:?}");
    assert!(f.state.manager.dictation.done.is_empty());
}

#[test]
fn a_request_for_the_manager_still_reaches_it() {
    let mut f = Fixture::new();
    let id = f.hear("turn on vibe mode");
    f.partial(&id, "turn on vibe mode when the tests pass");
    f.frame(2.4, vec![]);
    assert_eq!(f.ready(), None);
    f.shortcut(2.6, false);
    f.last(&id, "Turn on vibe mode when the tests pass.");
    assert!(!f.state.vibe.is_running());
    let messages = f.messages();
    assert_eq!(messages.len(), 1);
    assert!(messages[0].starts_with("Turn on vibe mode when the tests pass."));
}

#[test]
fn the_setting_turns_instant_commands_off() {
    let mut f = Fixture::new();
    f.state.config.instant_manager_commands = false;
    let id = f.hear("open the settings");
    assert_eq!(f.ready(), None);
    f.shortcut(2.6, false);
    f.last(&id, "Open the settings.");
    assert_ne!(f.state.active_view, ActiveView::Settings);
    assert_eq!(f.messages().len(), 1);
}

#[test]
fn a_tapped_recording_ends_when_a_command_is_followed_by_quiet() {
    let mut f = Fixture::new();
    f.shortcut(2.0, true);
    f.shortcut(2.05, false);
    let id = f.state.dictation.stream_id().expect("a recording").to_owned();
    let _ = f.state.dictation.on_ack(&id, -1);
    f.partial(&id, "open the");
    f.quiet(1.0);
    f.frame(2.2, vec![]);
    assert!(f.state.dictation.is_recording(), "half a command waits");

    f.partial(&id, "open the settings");
    f.frame(2.3, vec![]);
    f.frame(2.4, vec![]);
    assert!(f.state.dictation.is_transcribing());
    f.last(&id, "Open the settings.");
    assert_eq!(f.state.active_view, ActiveView::Settings);
}

#[test]
fn a_held_recording_and_a_reviewed_one_do_not_end_by_themselves() {
    let mut held = Fixture::new();
    held.hear("open the settings");
    held.quiet(2.0);
    held.frame(2.5, vec![]);
    assert!(held.state.dictation.is_recording());

    let mut reviewed = Fixture::new();
    reviewed.state.config.review_manager_dictation_before_send = true;
    let id = reviewed.hear("open the settings");
    reviewed.shortcut(2.12, false);
    reviewed.quiet(2.0);
    reviewed.frame(2.5, vec![]);
    assert!(reviewed.state.dictation.is_recording());
    reviewed.state.finish_and_send_manager_dictation(&reviewed.ctx.clone());
    reviewed.state.manager.dictation.auto_send_on_final = false;
    reviewed.last(&id, "Open the settings.");
    assert!(reviewed.state.manager.dictation.open, "it stays a draft");
    assert_ne!(reviewed.state.active_view, ActiveView::Settings);
}

#[test]
fn hexu_addressed_spoken_command_runs_instantly() {
    let mut f = Fixture::new();
    let id = f.hear("Hey Hexu, open the settings");
    assert_eq!(f.ready().as_deref(), Some("Settings"));
    f.shortcut(2.6, false);
    f.last(&id, "Hey Hexu, open the settings.");
    assert_eq!(f.state.active_view, ActiveView::Settings);
    assert_eq!(f.messages(), Vec::<String>::new());
}

#[test]
fn spoken_terminal_theme_shows_readable_label_and_applies_setting() {
    let mut f = Fixture::new();
    let id = f.hear("set the terminal theme to Tokyo Night");
    assert_eq!(f.ready().as_deref(), Some("Terminal theme: Tokyo Night"));
    f.shortcut(2.6, false);
    f.last(&id, "Set the terminal theme to Tokyo Night.");
    assert_eq!(
        f.state.local_setting("terminalTheme"),
        Some(serde_json::json!("tokyoNight")),
    );
    assert_eq!(f.messages(), Vec::<String>::new());
}
