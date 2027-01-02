use super::*;
use crate::bug_reports::prompts::{self, FollowUp};
use crate::bug_reports::{Draft, needs};
use crate::crash::CrashLog;
use egui::{Event, Key, Modifiers};

const ID: &str = "hexu-ui-0123456789abcdef";

struct Screen {
    ctx: egui::Context,
    state: AppState,
    size: Vec2,
    time: f64,
    /// Seconds between two frames.
    pace: f64,
    /// What the last frame says to a screen reader, and whether it can be used.
    nodes: Vec<(egui::accesskit::Role, String, Pos2, bool)>,
    /// The texts of the last frame.
    texts: String,
}

fn case(step: Step, stage: Stage) -> Case {
    let now = jiff::Timestamp::now().as_second();
    let mut case = Case::default();
    (case.id, case.title, case.is_crash) = (ID.into(), "index out of bounds".into(), true);
    (case.step, case.stage, case.updated, case.created) = (step, stage, now, now);
    case
}

impl Screen {
    fn new(cases: Vec<Case>) -> Self {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        state.config.animate_interface = false;
        state.connection = crate::state::ConnectionState::Connected(Default::default());
        let provider = serde_json::json!({"provider": "claude", "models": [{"id": "m", "label": "M"}], "modes": [{"id": "auto"}]});
        state.providers = vec![serde_json::from_value(provider).expect("a provider")];
        let log = CrashLog { message: "index out of bounds".into(), count: 2, times: vec![jiff::Timestamp::now().as_second()], ended: true, ..CrashLog::default() };
        state.bug_reports = BugReports::with(cases, vec![(ID.into(), log)], Vec::new());
        Self { ctx, state, size: Vec2::new(900.0, 2400.0), time: 1.0, pace: 0.5, nodes: Vec::new(), texts: String::new() }
    }

    fn frame(&mut self, events: Vec<Event>, content: impl FnMut(&mut Ui, &mut AppState)) {
        let mut content = content;
        self.time += self.pace;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let mut output = self.ctx.run_ui(input, |ui| content(ui, &mut self.state));
        let update = output.platform_output.accesskit_update.take().expect("accesskit");
        self.texts = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(format!("{}\n", text.galley.text())),
            _ => None,
        }).collect();
        output.drop_without_applying_deltas();
        self.nodes.clear();
        for (_, node) in &update.nodes {
            let label = node.label().or_else(|| node.value()).unwrap_or_default().to_owned();
            let center = node.bounds().map_or(Pos2::ZERO, |at| Pos2::new((at.x0 + at.x1) as f32, (at.y0 + at.y1) as f32) * 0.5);
            self.nodes.push((node.role(), label, center, !node.is_disabled()));
        }
    }

    fn page(&mut self, events: Vec<Event>) {
        self.frame(events, show);
    }

    fn question(&mut self, events: Vec<Event>) {
        self.frame(events, |ui, state| show_question(&ui.ctx().clone(), state, false));
    }

    fn find(&self, label: &str) -> Option<(Pos2, bool)> {
        let is_text = |role| matches!(role, egui::accesskit::Role::Label | egui::accesskit::Role::TextRun);
        let node = self.nodes.iter().find(|node| node.1 == label && !is_text(node.0));
        node.or_else(|| self.nodes.iter().find(|node| node.1 == label)).map(|node| (node.2, node.3))
    }

    fn click(&mut self, label: &str, content: fn(&mut Self, Vec<Event>)) {
        for _ in 0..2 {
            content(self, Vec::new());
        }
        let (pos, is_enabled) = self.find(label).unwrap_or_else(|| panic!("no {label} in {:?}", self.nodes));
        assert!(is_enabled, "{label} cannot be used");
        content(self, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            content(self, vec![Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
        }
    }

    fn actions(&mut self) -> Vec<Action> {
        let actions = self.state.bug_reports.take_actions();
        actions.into_iter().filter(|action| !matches!(action, Action::Check)).collect()
    }
}

/// The whole window.
fn window(screen: &mut Screen, events: Vec<Event>) {
    screen.frame(events, crate::ui::render_app);
}

fn escape() -> Vec<Event> {
    [true, false].map(|pressed| Event::Key { key: Key::Escape, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE }).to_vec()
}

#[test]
fn the_dots_of_all_rows_stand_in_one_column() {
    let cases = [("a", Stage::Ready), ("b", Stage::Answer), ("c", Stage::Stopped)].map(|(id, stage)| {
        let mut case = case(Step::Issue, stage);
        case.id = format!("hexu-ui-{id}");
        case
    });
    let mut screen = Screen::new(cases.to_vec());
    let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen.size)), ..Default::default() };
    let output = screen.ctx.run_ui(input, |ui| show(ui, &mut screen.state));
    let mut columns: Vec<i32> = output.shapes.iter().filter_map(|shape| match &shape.shape {
        egui::Shape::Circle(dot) if dot.radius == 4.0 || dot.radius == 3.5 => Some(dot.center.x.round() as i32),
        _ => None,
    }).collect();
    output.drop_without_applying_deltas();
    assert_eq!(columns.len(), 12, "four steps of three reports");
    columns.sort_unstable();
    columns.dedup();
    assert_eq!(columns.len(), 4, "{columns:?}");
}

#[test]
fn the_history_links_to_github_and_its_last_dot_tells_the_state() {
    use egui::accesskit::Role;
    let mut case = case(Step::Issue, Stage::Stopped);
    case.history = [("The cause is found", ""), ("Issue #7 is open", "https://github.com/o/r/issues/7"), ("Stopped", "")]
        .map(|(text, url)| crate::bug_reports::Event { at: case.updated, text: text.into(), url: url.into() })
        .to_vec();
    let mut screen = Screen::new(vec![case]);
    screen.state.bug_reports.open_case = Some(ID.into());
    screen.page(Vec::new());
    let role = |text: &str| screen.nodes.iter().find(|node| node.1 == format!("{text}, now")).map(|node| node.0);
    assert_eq!(role("Issue #7 is open"), Some(Role::Link));
    assert_eq!(role("Stopped"), Some(Role::Label));
    let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen.size)), ..Default::default() };
    let output = screen.ctx.run_ui(input, |ui| show(ui, &mut screen.state));
    let dots: Vec<Color32> = output.shapes.iter().filter_map(|shape| match &shape.shape {
        egui::Shape::Circle(dot) if dot.radius == 3.0 => Some(dot.fill),
        _ => None,
    }).collect();
    output.drop_without_applying_deltas();
    let p = &screen.state.palette;
    assert_eq!(dots, [Tone::Danger.fill(p), p.foreground_extra_muted, p.foreground_extra_muted]);
}

#[test]
fn a_change_that_cannot_be_shown_says_why_and_is_asked_for_again() {
    let mut screen = open(with_fix(filed(false, true)));
    screen.click("View the change", Screen::page);
    assert!(screen.actions().contains(&Action::ShowChange(ID.into())));
    screen.state.bug_reports.set_diff(ID, Err("git: no repository".into()));
    screen.page(Vec::new());
    assert!(screen.texts.contains("The change cannot be shown: git: no repository\n"), "{}", screen.texts);
    screen.click("Hide the change", Screen::page);
    assert_eq!(screen.actions(), []);
    screen.click("View the change", Screen::page);
    assert_eq!(screen.actions(), [Action::ShowChange(ID.into())]);
    screen.state.bug_reports.set_diff(ID, Ok(vec!["+fn a() {}".into()]));
    screen.page(Vec::new());
    assert!(screen.texts.contains("+fn a() {}\n") && !screen.texts.contains("cannot be shown"), "{}", screen.texts);
}

#[test]
fn names_in_backticks_are_shown_without_them() {
    let mut case = case(Step::Issue, Stage::Ready);
    case.title = "called `Option::unwrap()` on a `None` value".into();
    case.triage = Some(prompts::Triage { cause: "`row_at` rounds up".into(), ..Default::default() });
    let mut screen = Screen::new(vec![case]);
    screen.page(Vec::new());
    assert!(screen.texts.contains("called Option::unwrap() on a None value\n"), "{}", screen.texts);
    screen.state.bug_reports.open_case = Some(ID.into());
    screen.page(Vec::new());
    assert!(screen.texts.contains("row_at") && !screen.texts.contains('`'), "{}", screen.texts);
}

#[test]
fn the_question_offers_a_way_out_and_remembers_the_tick() {
    let mut screen = Screen::new(vec![case(Step::Cause, Stage::New)]);
    screen.state.bug_reports.ask_about(ID);
    screen.question(escape());
    assert!(screen.actions().is_empty(), "a key that was meant for something else");
    // A window gets its size in a frame of its own.
    screen.question(Vec::new());
    assert!(screen.texts.contains("hexu crashed\n2 times, last just now\n"), "{}", screen.texts);
    screen.page(Vec::new());
    assert!(screen.texts.contains("Crash, 2 times, last just now"), "{}", screen.texts);
    screen.question(Vec::new());
    screen.click("Don’t ask again for this crash", Screen::question);
    assert!(screen.actions().is_empty());
    screen.click("Not now", Screen::question);
    assert!(matches!(screen.actions().as_slice(), [Action::NotNow { mute: true, .. }]));

    let mut screen = Screen::new(vec![case(Step::Cause, Stage::New)]);
    screen.state.bug_reports.ask_about(ID);
    screen.question(Vec::new());
    screen.question(escape());
    assert!(matches!(screen.actions().as_slice(), [Action::NotNow { mute: false, .. }]));

    let mut screen = Screen::new(vec![case(Step::Cause, Stage::New)]);
    screen.state.bug_reports.ask_about(ID);
    screen.click("Find the cause", Screen::question);
    assert!(matches!(screen.actions().as_slice(), [Action::Begin { step: Step::Cause, .. }]));
}

#[test]
fn find_the_cause_opens_the_report_of_this_crash() {
    use crate::state::ActiveView;
    let mut other = case(Step::Issue, Stage::Done);
    (other.id, other.title) = ("hexu-ui-fedcba9876543210".into(), "another".into());
    let asked = || {
        let mut screen = Screen::new(vec![other.clone(), case(Step::Cause, Stage::New)]);
        screen.state.active_view = ActiveView::Conversation;
        screen.state.bug_reports.open_case = Some(other.id.clone());
        screen.state.bug_reports.ask_about(ID);
        screen
    };
    let mut screen = asked();
    screen.click("Find the cause", Screen::question);
    assert_eq!((screen.state.active_view, screen.state.bug_reports.open_case.as_deref()), (ActiveView::BugReports, Some(ID)));
    assert!(matches!(screen.actions().as_slice(), [Action::Begin { id, step: Step::Cause, .. }] if id == ID));
    screen.page(Vec::new());
    assert!(screen.find("All bug reports").is_some() && screen.texts.contains("index out of bounds"), "{}", screen.texts);

    let mut screen = asked();
    screen.click("Not now", Screen::question);
    assert_eq!((screen.state.active_view, screen.state.bug_reports.open_case), (ActiveView::Conversation, Some(other.id.clone())));
}

#[test]
fn keys_go_to_the_question_and_not_to_the_window_behind_it() {
    let mut screen = Screen::new(vec![case(Step::Cause, Stage::New)]);
    screen.size = Vec2::new(1280.0, 820.0);
    screen.state.bug_reports.ask_about(ID);
    for _ in 0..3 {
        window(&mut screen, Vec::new());
    }
    let key = |key, modifiers| vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }];
    window(&mut screen, key(Key::K, Modifiers::COMMAND));
    assert!(!screen.state.command_center.open && screen.actions().is_empty());
    window(&mut screen, key(Key::Escape, Modifiers::NONE));
    assert!(matches!(screen.actions().as_slice(), [Action::NotNow { mute: false, .. }]));
}

#[test]
fn the_question_says_what_is_missing() {
    let mut screen = Screen::new(vec![case(Step::Cause, Stage::New)]);
    screen.state.bug_reports.ask_about(ID);
    screen.state.connection = crate::state::ConnectionState::Disconnected(String::new());
    for _ in 0..2 {
        screen.question(Vec::new());
    }
    assert_eq!(screen.find("Find the cause").map(|found| found.1), Some(false));
    assert_eq!(screen.find("Not now").map(|found| found.1), Some(true));
    assert!(screen.find("Open the settings").is_none(), "they do not help with the connection");
    screen.frame(Vec::new(), |ui, state| show_question(&ui.ctx().clone(), state, true));
    assert!(screen.find("Not now").is_none(), "another question comes first");
}

#[test]
fn without_an_agent_there_is_a_way_to_the_settings() {
    let ways: [fn(&mut Screen, Vec<Event>); 2] = [Screen::question, Screen::page];
    for (at, content) in ways.into_iter().enumerate() {
        let mut screen = Screen::new(vec![case(Step::Cause, Stage::New)]);
        screen.state.bug_reports.ask_about(ID);
        screen.state.bug_reports.open_case = Some(ID.into());
        for _ in 0..2 {
            content(&mut screen, Vec::new());
        }
        assert!(screen.find("Open the settings").is_none(), "nothing is missing");
        screen.state.bug_reports.forget_use();
        screen.click("Open the settings", content);
        assert!(screen.texts.contains("Choose an agent"), "{}", screen.texts);
        assert_eq!(screen.state.active_view, crate::state::ActiveView::Settings);
        assert_eq!(screen.actions().len(), usize::from(at == 0), "the question does not cover the settings");
    }
}

#[test]
fn every_stage_says_what_the_user_can_do() {
    for (step, stage, button) in [
        (Step::Cause, Stage::New, "Find the cause"),
        (Step::Cause, Stage::Busy, "Stop"),
        (Step::Cause, Stage::Working, "Stop"),
        (Step::Cause, Stage::Answer, "Start over"),
        (Step::Issue, Stage::Ready, "File the issue"),
        (Step::Issue, Stage::Busy, "Stop"),
        (Step::Fix, Stage::Ready, "Write a fix"),
        (Step::Pull, Stage::Ready, "Open the pull request"),
        (Step::Pull, Stage::Stopped, "Try again"),
    ] {
        for width in [380.0, 900.0] {
            let mut open = case(step, stage);
            open.note = "a note".into();
            open.run = Some(Run::of("agent-0"));
            open.issue = Draft { title: "the title".into(), body: "the text".into(), removed: Some("1 path".into()) };
            open.pull = open.issue.clone();
            let mut screen = Screen::new(vec![open]);
            screen.size.x = width;
            screen.page(Vec::new());
            let row = screen.nodes.iter().any(|node| node.1.starts_with("index out of bounds, "));
            assert!(row, "the list has a row with a name and the stage");
            screen.state.bug_reports.open_case = Some(ID.into());
            screen.page(Vec::new());
            assert_eq!(screen.find(button).map(|found| found.1), Some(true), "{step:?} {stage:?}");
            for (role, label, at, _) in &screen.nodes {
                if matches!(role, egui::accesskit::Role::Button | egui::accesskit::Role::CheckBox) {
                    assert!(!label.is_empty(), "a control without a name");
                    assert!(at.x < width, "{label} is outside of a page of {width}");
                }
            }
            screen.actions();
            screen.click(button, Screen::page);
            if button == "Stop" {
                assert!(screen.actions().is_empty(), "it asks first");
                screen.click(button, Screen::page);
            }
            assert_eq!(screen.actions().len(), 1, "{button}");
        }
    }
}

#[test]
fn a_double_click_neither_stops_nor_publishes() {
    let mut open = case(Step::Issue, Stage::Working);
    open.issue = Draft { title: "the title".into(), body: "the text".into(), removed: None };
    let mut screen = Screen::new(vec![open.clone()]);
    screen.state.bug_reports.open_case = Some(ID.into());
    screen.page(Vec::new());
    let pos = screen.find("Stop").expect("the button").0;
    screen.pace = 0.02;
    for pressed in [true, false, true, false] {
        screen.page(vec![Event::PointerMoved(pos), Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
    }
    screen.page(Vec::new());
    assert!(screen.actions().is_empty() && screen.find("Keep").is_some(), "the question stays");

    open.stage = Stage::Ready;
    let mut screen = Screen::new(vec![open]);
    screen.state.bug_reports.open_case = Some(ID.into());
    screen.page(Vec::new());
    let pos = screen.find("File the issue").expect("the button").0;
    screen.pace = 0.02;
    // The first half was on what was there before.
    for pressed in [true, false] {
        screen.frame(vec![Event::PointerMoved(pos), Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE }], |_, _| {});
    }
    screen.click("File the issue", Screen::page);
    assert!(screen.actions().is_empty());
}

#[test]
fn turning_the_plugin_off_asks_before_it_stops_an_agent() {
    let off = |screen: &mut Screen| {
        screen.state.config.builtin_plugin_uis.bug_reports = false;
        // The window looks at the reports of tests only with a folder.
        screen.state.bug_reports.dir = Some(std::env::temp_dir().join("hexu-ui-no-such-state"));
        window(screen, Vec::new());
    };
    let mut screen = Screen::new(vec![case(Step::Cause, Stage::Working)]);
    screen.size = Vec2::new(1280.0, 900.0);
    off(&mut screen);
    screen.click("Cancel", window);
    assert!(screen.state.config.builtin_plugin_uis.use_bug_reports());
    off(&mut screen);
    screen.click("Stop the work", window);
    window(&mut screen, Vec::new());
    assert!(!screen.state.config.builtin_plugin_uis.use_bug_reports());
    assert_eq!(screen.state.bug_reports.case(ID).map(|case| case.stage), Some(Stage::Stopped));
}

#[test]
fn a_text_that_was_edited_is_what_is_published() {
    let mut open = case(Step::Issue, Stage::Ready);
    open.issue = Draft { title: "the title".into(), body: "the text".into(), removed: None };
    let mut screen = Screen::new(vec![open]);
    screen.state.bug_reports.open_case = Some(ID.into());
    screen.page(Vec::new());
    let (pos, _) = screen.nodes.iter().find(|node| node.1 == "the title").map(|node| (node.2, node.3)).expect("the field");
    for pressed in [true, false] {
        screen.page(vec![Event::PointerMoved(pos), Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
    }
    screen.page(vec![Event::Key { key: Key::End, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }, Event::Text(" and more".into())]);
    screen.click("File the issue", Screen::page);
    assert!(matches!(screen.actions().as_slice(), [Action::Begin { step: Step::Issue, .. }]));
    let draft = screen.state.bug_reports.case(ID).map(|case| &case.issue).expect("a draft");
    assert_eq!(draft.title, "the title and more");
}

/// A crash whose issue is filed, as it is saved then.
fn filed(of_daemon: bool, fixable: bool) -> Case {
    let mut filed = case(Step::Issue, Stage::Done);
    for step in [Step::Cause, Step::Issue] {
        filed.set_progress(step, Progress::Done);
    }
    (filed.component, filed.note, filed.place) = (if of_daemon { Component::HexuPaseo } else { Component::HexuUi }, "The issue is filed".into(), "/work/bug".into());
    filed.triage = Some(prompts::Triage { verdict: Verdict::Bug, confidence: Confidence::High, reproduced: true, fixable, ..Default::default() });
    filed.issue_link = Some(Link { number: 25, url: "https://github.com/o/n/issues/25".into(), ..Link::default() });
    filed.run = Some(Run::of("agent-0"));
    filed
}

fn with_fix(mut case: Case) -> Case {
    case.step = Step::Fix;
    case.set_progress(Step::Fix, Progress::Done);
    case.note = "The fix is in the checkout".into();
    case.fix = Some(prompts::Fix { fixed: true, summary: "s".into(), ..Default::default() });
    case.change = Some(Default::default());
    case
}

fn open(case: Case) -> Screen {
    let mut screen = Screen::new(vec![case]);
    screen.state.bug_reports.open_case = Some(ID.into());
    for _ in 0..2 {
        screen.page(Vec::new());
    }
    screen.actions();
    screen
}

fn track(issue: &str, fix: &str, pull: &str) -> String {
    format!("Find the cause: Done, File an issue: {issue}, Write a fix: {fix}, Open a pull request: {pull}")
}

#[test]
fn after_the_issue_the_page_offers_a_fix_and_says_what_comes_later() {
    for (of_daemon, fixable, says) in [
        (true, false, "This crash is in the background service"),
        (true, true, "none for a change in another repository"),
        (false, false, "The diagnosis sees no simple fix"),
        (false, true, ""),
    ] {
        for width in [380.0, 900.0] {
            let mut screen = open(filed(of_daemon, fixable));
            screen.size.x = width;
            screen.page(Vec::new());
            let words = screen.texts.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(words.contains(says) && words.contains("A pull request needs a fix first."), "{words}");
            assert!(screen.find(&track("Done", "Can begin", "Needs a fix")).is_some(), "{:?}", screen.nodes);
            assert_eq!(screen.find("Open a pull request").map(|found| found.1), Some(false));
            for (_, label, at, _) in screen.nodes.iter().filter(|node| node.0 == egui::accesskit::Role::Button) {
                assert!(at.x < width, "{label} is outside of a page of {width}");
            }
            screen.click("Write a fix", Screen::page);
            assert_eq!(screen.actions(), [Action::Begin { id: ID.into(), step: Step::Fix, wish: String::new() }]);
        }
    }
}

#[test]
fn a_fix_begins_with_what_the_user_adds() {
    let mut screen = open(filed(true, false));
    let is_field = |node: &&(egui::accesskit::Role, String, Pos2, bool)| node.0 == egui::accesskit::Role::MultilineTextInput;
    let pos = screen.nodes.iter().find(is_field).expect("a field").2;
    screen.page(vec![Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        screen.page(vec![Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
    }
    screen.page(vec![Event::Text("Only the native part".into())]);
    screen.click("Write a fix", Screen::page);
    assert_eq!(screen.actions(), [Action::Begin { id: ID.into(), step: Step::Fix, wish: "Only the native part".into() }]);
}

#[test]
fn a_step_that_is_blocked_says_why() {
    let mut screen = open(filed(true, false));
    screen.state.connection = crate::state::ConnectionState::Disconnected(String::new());
    screen.page(Vec::new());
    assert_eq!(screen.find("Write a fix").map(|found| found.1), Some(false));
    assert!(screen.texts.contains("not connected to a daemon"), "{}", screen.texts);

    let mut screen = open(filed(false, true));
    screen.state.bug_reports.forget_use();
    screen.page(Vec::new());
    assert_eq!(screen.find("Write a fix").map(|found| found.1), Some(false));
    screen.click("Open the settings", Screen::page);
    assert_eq!(screen.state.active_view, crate::state::ActiveView::Settings);

    let mut deleted = filed(false, true);
    deleted.place = Default::default();
    let mut screen = open(deleted);
    assert!(screen.find(&track("Done", "No checkout", "Needs a fix")).is_some(), "{:?}", screen.nodes);
    assert_eq!(screen.find("Write a fix").map(|found| found.1), Some(false));
    assert!(screen.texts.contains("The checkout was deleted"), "{}", screen.texts);
    screen.click("Start over", Screen::page);
    assert!(matches!(screen.actions().as_slice(), [Action::Begin { step: Step::Cause, .. }]));
}

#[test]
fn a_step_that_stopped_can_be_tried_again_or_passed() {
    let mut stopped = filed(true, false);
    (stopped.step, stopped.stage, stopped.note) = (Step::Fix, Stage::Stopped, "No fix: it needs more".into());
    let mut screen = open(stopped);
    assert!(screen.find(&track("Done", "Stopped", "Needs a fix")).is_some(), "{:?}", screen.nodes);
    assert_eq!(screen.find("Open a pull request").map(|found| found.1), Some(false));
    assert!(screen.find("Write a fix").is_none(), "that is what “Try again” does");
    screen.click("Try again", Screen::page);
    assert_eq!(screen.actions(), [Action::Retry(ID.into())]);

    let mut stopped = filed(false, true);
    stopped.set_progress(Step::Issue, Progress::Open);
    (stopped.stage, stopped.note, stopped.issue_link) = (Stage::Stopped, "gh: no network".into(), None);
    let mut screen = open(stopped);
    assert!(screen.find(&track("Stopped", "Can begin", "Needs a fix")).is_some(), "{:?}", screen.nodes);
    screen.click("Write a fix", Screen::page);
    assert_eq!(screen.actions(), [Action::Review { id: ID.into(), step: Step::Fix }], "it is shown first");
}

#[test]
fn a_saved_fix_leads_to_the_pull_request_and_shows_it_first() {
    for of_daemon in [true, false] {
        let mut screen = open(with_fix(filed(of_daemon, !of_daemon)));
        assert!(screen.find(&track("Done", "Done", "Can begin")).is_some(), "{:?}", screen.nodes);
        assert!(screen.texts.contains("before anything becomes public"), "{}", screen.texts);
        assert!(screen.find("Write a fix").is_none());
        screen.click("Open a pull request", Screen::page);
        assert_eq!(screen.actions(), [Action::Review { id: ID.into(), step: Step::Pull }]);
    }
}

#[test]
fn what_needs_no_fix_and_what_the_user_left_is_not_pushed() {
    let mut no_bug = filed(false, false);
    no_bug.set_progress(Step::Issue, Progress::Open);
    no_bug.triage.as_mut().expect("a diagnosis").verdict = Verdict::NoBug;
    let screen = open(no_bug);
    assert!(screen.find(&track("Not needed", "Not needed", "Not needed")).is_some(), "{:?}", screen.nodes);
    assert!(screen.find("Write a fix").is_none() && screen.find("Open a pull request").is_none());

    let mut left = filed(false, true);
    left.set_progress(Step::Fix, Progress::Skipped);
    let mut screen = open(left);
    assert!(screen.find(&track("Done", "Skipped", "Needs a fix")).is_some(), "{:?}", screen.nodes);
    assert!(!screen.texts.contains("Have the agent write a fix?"));
    screen.click("Write a fix", Screen::page);
    assert_eq!(screen.actions(), [Action::Review { id: ID.into(), step: Step::Fix }]);
}

#[test]
fn a_pull_request_has_buttons_for_more() {
    let mut open = case(Step::Pull, Stage::Done);
    open.push();
    open.pull_link = Some(Link { number: 8, url: "https://github.com/o/n/pull/8".into(), ..Link::default() });
    open.status = Some(crate::bug_reports::github::PullStatus { failed: vec!["build".into()], ..Default::default() });
    open.triage = Some(prompts::Triage::default());
    open.run = Some(Run::of("agent-0"));
    open.note = "The pull request is open".into();
    let mut screen = Screen::new(vec![open]);
    screen.state.bug_reports.open_case = Some(ID.into());
    screen.click("Fix the failed checks", Screen::page);
    assert!(screen.texts.contains("The pull request is open, and checks failed\n"), "{}", screen.texts);
    let refresh = screen.nodes.iter().filter(|node| node.0 == egui::accesskit::Role::Button && node.1 == "Check GitHub");
    assert_eq!(refresh.count(), 1);
    let is_asked = |action: &Action| matches!(action, Action::FollowUp { what: FollowUp::Checks, .. });
    assert!(screen.actions().iter().any(is_asked));
}

#[test]
fn a_draft_says_so_and_can_be_made_ready() {
    let with = |draft| {
        let mut open = case(Step::Pull, Stage::Done);
        open.push();
        open.pull_link = Some(Link { number: 8, url: "https://github.com/o/n/pull/8".into(), ..Link::default() });
        open.status = Some(crate::bug_reports::github::PullStatus { draft, failed: vec!["tests".into()], ..Default::default() });
        open.run = Some(Run::of("agent-0"));
        let mut screen = Screen::new(vec![open]);
        screen.state.bug_reports.open_case = Some(ID.into());
        screen.page(Vec::new());
        screen
    };
    let mut screen = with(false);
    assert!(screen.texts.contains("Pull request #8, open") && screen.find("Ready for review").is_none());
    screen = with(true);
    assert!(screen.texts.contains("Pull request #8, draft"));
    let at = |screen: &Screen, label: &str| screen.find(label).unwrap_or_else(|| panic!("no {label}")).0;
    let (ready, fix) = (at(&screen, "Ready for review"), at(&screen, "Fix the failed checks"));
    assert!((ready.y - fix.y).abs() < 1.0 && ready.x < fix.x, "{ready:?} {fix:?}");
    screen.click("Ready for review", Screen::page);
    assert!(screen.actions().iter().any(|action| matches!(action, Action::Ready(id) if id == ID)));
}

#[test]
fn an_agent_that_is_gone_leaves_no_empty_row() {
    let below = |run: Option<Run>| {
        let mut done = case(Step::Pull, Stage::Done);
        done.do_all();
        done.triage = Some(Default::default());
        done.note = "The pull request is open".into();
        done.pull_link = Some(Link { number: 8, url: "https://github.com/o/n/pull/8".into(), ..Link::default() });
        done.run = run;
        let mut screen = Screen::new(vec![done]);
        screen.state.bug_reports.open_case = Some(ID.into());
        screen.page(Vec::new());
        (screen.find("On GitHub").expect("the section").0.y, screen.find("Open the chat").is_some())
    };
    let (none, gone, there) = (below(None), below(Some(Run::of("gone"))), below(Some(Run::of("agent-0"))));
    assert_eq!(gone, none);
    assert!(there.1 && there.0 > none.0, "{there:?} {none:?}");
}

#[test]
fn the_text_of_a_commit_message_flows() {
    assert_eq!(flowing("Two functions\nreturn bytes.\nThe ring\n\nNo test.\n- one\n  more\n- two\n"), "Two functions return bytes. The ring\n\nNo test.\n- one more\n- two");
}

#[test]
fn a_step_that_is_done_again_does_not_say_done() {
    let mut open = case(Step::Fix, Stage::Working);
    open.do_all();
    let mut screen = Screen::new(vec![open]);
    screen.state.bug_reports.open_case = Some(ID.into());
    screen.page(Vec::new());
    let track = "Find the cause: Done, File an issue: Done, Write a fix: Working, Open a pull request: Done";
    assert!(screen.find(track).is_some(), "{:?}", screen.nodes);
}

#[test]
fn a_bug_can_be_described_without_a_crash() {
    let mut screen = Screen::new(Vec::new());
    screen.click("Report a bug", Screen::page);
    assert!(screen.state.bug_reports.form.open);
    screen.page(Vec::new());
    assert_eq!(screen.find("Start").map(|found| found.1), Some(false), "there is nothing to say yet");
    assert_eq!(screen.ctx.memory(|memory| memory.focused()), Some(report_field()));
    screen.page(vec![Event::Text("The tabs jump".into())]);
    screen.click("Start", Screen::page);
    assert!(matches!(screen.actions().as_slice(), [Action::Report]));
    assert_eq!(screen.state.bug_reports.form.text, "The tabs jump");
    let enter = Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND };
    screen.page(vec![enter.clone()]);
    assert!(screen.actions().is_empty(), "the field does not have the keyboard");
    screen.ctx.memory_mut(|memory| memory.request_focus(report_field()));
    screen.page(Vec::new());
    screen.page(vec![enter]);
    assert!(matches!(screen.actions().as_slice(), [Action::Report]));
    assert_eq!(screen.state.bug_reports.form.text, "The tabs jump");
}

fn settings_page(screen: &mut Screen, events: Vec<Event>) {
    screen.frame(events, |ui, state| {
        let p = state.palette;
        let mut settings = state.config.bug_reports.clone();
        let mut is_on = state.config.builtin_plugin_uis.bug_reports;
        let view = SettingsView { reports: &state.bug_reports, obstacle: None, features: state.features() };
        let (is_changed, action) = show_settings(ui, &p, &mut is_on, &mut settings, &state.providers, view);
        if is_changed {
            (state.config.bug_reports, state.config.builtin_plugin_uis.bug_reports) = (settings, is_on);
        }
        if let Some(action) = action {
            state.bug_reports.act(action);
        }
    });
}

#[test]
fn full_auto_is_confirmed_first() {
    let mut screen = Screen::new(Vec::new());
    let before = screen.state.config.bug_reports.clone();
    assert!(!before.publishes_alone());
    screen.click("Full auto", settings_page);
    assert_eq!(screen.state.config.bug_reports, before);
    settings_page(&mut screen, Vec::new());
    settings_page(&mut screen, escape());
    settings_page(&mut screen, Vec::new());
    assert!(screen.find("Publish without asking").is_none());
    assert_eq!(screen.state.config.bug_reports, before);
    screen.click("Full auto", settings_page);
    screen.click("Publish without asking", settings_page);
    assert_eq!(screen.state.config.bug_reports.level(), Some(Level::FullAuto));
    screen.click("Triage", settings_page);
    assert_eq!(screen.state.config.bug_reports.level(), Some(Level::Triage), "less needs no question");
}

fn with_tool_policy(screen: &mut Screen) {
    let info = serde_json::json!({"features": {"toolPolicyEvaluation": true}});
    screen.state.connection = crate::state::ConnectionState::Connected(serde_json::from_value(info).expect("a server"));
}

#[test]
fn it_is_said_whether_the_agent_is_in_a_sandbox() {
    let mut screen = Screen::new(vec![case(Step::Cause, Stage::New)]);
    screen.state.config.bug_reports.set_level(Level::FullAuto);
    screen.state.bug_reports.ask_about(ID);
    // An old daemon, so there is none.
    for content in [Screen::question, settings_page, Screen::page] {
        content(&mut screen, Vec::new());
        content(&mut screen, Vec::new());
        let is_question = screen.find("Not now").is_some();
        let expected = if is_question { "Claude, M, without a sandbox" } else { "Paseo 0.21 or newer. So hexu asks you before an agent begins." };
        assert!(screen.texts.contains(expected), "{expected} in {}", screen.texts);
    }
    with_tool_policy(&mut screen);
    for content in [Screen::question, Screen::page] {
        content(&mut screen, Vec::new());
        content(&mut screen, Vec::new());
        assert!(screen.texts.contains("Claude, M, in a sandbox") && !screen.texts.contains("asks you before"), "{}", screen.texts);
    }
}

#[test]
fn the_sandbox_takes_the_place_of_the_permissions() {
    let mut screen = Screen::new(Vec::new());
    with_tool_policy(&mut screen);
    screen.state.config.bug_reports.agent.provider = "claude".into();
    settings_page(&mut screen, Vec::new());
    settings_page(&mut screen, Vec::new());
    assert!(screen.texts.contains("have no network") && !screen.texts.contains("Permissions"), "{}", screen.texts);
    screen.click("Sandbox", settings_page);
    assert!(!screen.state.config.bug_reports.sandbox);
    settings_page(&mut screen, Vec::new());
    settings_page(&mut screen, Vec::new());
    assert!(screen.texts.contains("works with your rights") && screen.texts.contains("Permissions"), "{}", screen.texts);
    screen.state.bug_reports.take_actions();
    screen.click("Sandbox", settings_page);
    assert!(screen.state.config.bug_reports.sandbox);
    assert!(matches!(screen.state.bug_reports.take_actions().as_slice(), [.., Action::Check]), "bubblewrap may be there by now");
}

#[test]
fn escape_closes_the_confirmation_and_not_the_settings() {
    let mut screen = Screen::new(Vec::new());
    screen.size = Vec2::new(1280.0, 900.0);
    crate::ui::settings::open_bug_reports();
    screen.state.open_view(crate::state::ActiveView::Settings);
    screen.click("Full auto", window);
    window(&mut screen, Vec::new());
    assert!(is_confirming(&screen.ctx));
    window(&mut screen, escape());
    window(&mut screen, Vec::new());
    assert!(!is_confirming(&screen.ctx));
    assert_eq!(screen.state.active_view, crate::state::ActiveView::Settings);
}

#[test]
fn the_settings_turn_the_plugin_off_and_show_what_is_missing() {
    let mut screen = Screen::new(Vec::new());
    let check = needs::Check { need: needs::Need::Account, met: false, text: "Not signed in".into(), command: Some("gh auth login".into()) };
    screen.state.bug_reports = BugReports::with(Vec::new(), Vec::new(), vec![check]);
    settings_page(&mut screen, Vec::new());
    assert!(screen.texts.contains("gh auth login") && screen.texts.contains("Not signed in. Issues and pull requests need it."), "{}", screen.texts);
    screen.click("Check again", settings_page);
    assert!(matches!(screen.state.bug_reports.take_actions().as_slice(), [Action::Check]));
    screen.click("Make a test crash", settings_page);
    assert!(matches!(screen.actions().as_slice(), [Action::TestCrash]));
    screen.click("Bug reports", settings_page);
    assert!(!screen.state.config.builtin_plugin_uis.bug_reports);
    settings_page(&mut screen, Vec::new());
    assert!(screen.find("Full auto").is_none());
}

#[test]
fn completed_report_offers_github_recheck_and_direct_pr_linking() {
    for width in [380.0, 900.0] {
        let mut daemon = filed(true, false);
        daemon.related_pulls.push(Link {
            number: 29,
            url: "https://github.com/o/n/pull/29".into(),
            state: LinkState::Merged,
        });
        let mut screen = open(daemon);
        screen.size.x = width;
        screen.page(Vec::new());
        assert!(screen.texts.contains("Issue #25, open"), "{}", screen.texts);
        assert!(screen.texts.contains("Related pull request #29, merged"), "{}", screen.texts);
        assert!(screen.texts.contains("Issue filed"), "related PR must not change standing to Merged");
        for (_, label, at, _) in screen.nodes.iter().filter(|node| node.0 == egui::accesskit::Role::Button) {
            assert!(at.x < width, "{label} is outside of a page of {width}");
        }
        screen.click("Check GitHub", Screen::page);
        assert_eq!(screen.actions(), [Action::Refresh(ID.into())]);

        screen.click("Link a pull request", Screen::page);
        screen.page(Vec::new());
        let is_field = |node: &&(egui::accesskit::Role, String, Pos2, bool)| node.0 == egui::accesskit::Role::TextInput;
        let pos = screen.nodes.iter().find(is_field).expect("PR reference field").2;
        screen.page(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            screen.page(vec![Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
        }
        screen.page(vec![Event::Text("#35".into())]);
        screen.click("Link", Screen::page);
        assert_eq!(screen.actions(), [Action::LinkPull { id: ID.into(), reference: "#35".into() }]);
    }
}

#[test]
fn crash_rows_and_details_show_each_component() {
    for (component, label, icon) in [
        (Component::HexuUi, "hexu", Icon::Monitor),
        (Component::HexuCli, "hexu CLI", Icon::SquareTerminal),
        (Component::HexuServer, "hexu-server", Icon::Server),
        (Component::HexuPaseo, "hexu-paseo", Icon::Server),
        (Component::Plugin, "Plugin", Icon::Puzzle),
    ] {
        assert_eq!(component_icon(component), icon);
        let mut crash = case(Step::Cause, Stage::New);
        crash.component = component;
        let mut screen = Screen::new(vec![crash.clone()]);
        let log = CrashLog { component: Some(component), count: 1, times: vec![crash.created], ended: true, ..CrashLog::default() };
        screen.state.bug_reports = BugReports::with(vec![crash.clone()], vec![(ID.into(), log)], Vec::new());
        screen.page(Vec::new());
        assert!(screen.texts.contains(&format!("{label} · Crash")), "{}", screen.texts);
        assert!(screen.nodes.iter().any(|node| node.1.contains(&format!("{label} · Crash"))));
        screen.frame(Vec::new(), |ui, state| {
            let palette = state.palette;
            show_case(ui, &palette, state, &crash, &mut Vec::new());
        });
        let facts = case_facts(&screen.state, &crash);
        assert!(facts.starts_with(&format!("{label} · Crash")) && screen.texts.contains(&facts), "{}", screen.texts);
        // The status, the facts, the ID and its button stand on one line.
        let center = |name: &str| screen.nodes.iter().find(|node| node.1 == name).unwrap_or_else(|| panic!("no {name}")).2.y;
        let line = center("Copy the bug ID");
        for name in [facts, crash.id.clone()] {
            assert!((center(&name) - line).abs() <= 1.0, "{name} at {}, the button at {line}", center(&name));
        }
    }
}

#[test]
fn only_visible_case_rows_are_built() {
    let cases: Vec<Case> = (0..500)
        .map(|n| {
            let mut c = case(Step::Cause, Stage::Done);
            c.id = format!("hexu-ui-{n:016x}");
            c.title = format!("Case title {n:04}");
            c.updated -= n as i64;
            c
        })
        .collect();
    let mut screen = Screen::new(cases);
    screen.size = Vec2::new(900.0, 820.0);
    screen.page(Vec::new());
    let rows = screen
        .nodes
        .iter()
        .filter(|(role, label, _, _)| *role == egui::accesskit::Role::Button && label.starts_with("Case title "))
        .count();
    assert!((1..=20).contains(&rows), "expected only visible rows to be built, got {rows}");
}

#[test]
fn crash_log_lines_cache_hits_and_invalidates() {
    CRASH_LOG_LINES_CACHE.with_borrow_mut(|cache| cache.clear());
    let mut log = CrashLog {
        message: "panic one".into(),
        count: 1,
        times: vec![1_700_000_000],
        ..CrashLog::default()
    };
    let first = crash_log_lines("hexu-ui-a", &log);
    let second = crash_log_lines("hexu-ui-a", &log);
    assert!(Arc::ptr_eq(&first, &second), "unchanged log must hit cache");

    log.count = 2;
    let updated = crash_log_lines("hexu-ui-a", &log);
    assert!(!Arc::ptr_eq(&first, &updated), "changed log must invalidate cache");

    for i in 0..(CRASH_LOG_CACHE_CAP + 4) {
        let entry = CrashLog { message: format!("m-{i}"), ..CrashLog::default() };
        let _ = crash_log_lines(&format!("hexu-ui-{i}"), &entry);
    }
    let len = CRASH_LOG_LINES_CACHE.with_borrow(|cache| cache.len());
    assert!(len <= CRASH_LOG_CACHE_CAP, "cache exceeded bound: {len}");
}

#[test]
fn crash_chart_cache_hits_and_invalidates() {
    CRASH_CHART_CACHE.with_borrow_mut(|slot| *slot = None);
    let zone = jiff::tz::TimeZone::UTC;
    let now = 1_700_000_000_i64;
    let today = jiff::Timestamp::from_second(now).unwrap().to_zoned_datetime(zone.clone()).date();
    let log = CrashLog { message: "boom".into(), count: 1, times: vec![now], ..CrashLog::default() };
    let reports = BugReports::with(vec![case(Step::Cause, Stage::New)], vec![(ID.into(), log)], Vec::new());

    let first = crash_chart_counts(&reports, today, &zone);
    assert_eq!(first[DAYS - 1], 1);
    let cached_ptr = CRASH_CHART_CACHE.with_borrow(|slot| slot.as_ref().unwrap().times.as_ptr());

    let second = crash_chart_counts(&reports, today, &zone);
    assert_eq!(second, first);
    let after_hit_ptr = CRASH_CHART_CACHE.with_borrow(|slot| slot.as_ref().unwrap().times.as_ptr());
    assert_eq!(cached_ptr, after_hit_ptr, "unchanged inputs must reuse cached chart counts");

    let tomorrow = today.tomorrow().unwrap();
    let next_day = crash_chart_counts(&reports, tomorrow, &zone);
    assert_eq!(next_day[DAYS - 2], 1);
    assert_eq!(next_day[DAYS - 1], 0);

    // Changing timezone must invalidate the cache even for the same `today` and `times`.
    let late_utc = jiff::civil::date(2025, 3, 15).at(23, 30, 0, 0).to_zoned(jiff::tz::TimeZone::UTC).unwrap().timestamp().as_second();
    let late_today = jiff::civil::date(2025, 3, 15);
    let late_log = CrashLog { message: "late".into(), count: 1, times: vec![late_utc], ..CrashLog::default() };
    let late_reports = BugReports::with(vec![case(Step::Cause, Stage::New)], vec![(ID.into(), late_log)], Vec::new());
    let utc_counts = crash_chart_counts(&late_reports, late_today, &jiff::tz::TimeZone::UTC);
    assert_eq!(utc_counts[DAYS - 1], 1);
    let plus_two = jiff::tz::TimeZone::fixed(jiff::tz::offset(2));
    let shifted_counts = crash_chart_counts(&late_reports, late_today, &plus_two);
    assert_eq!(shifted_counts[DAYS - 1], 0, "timezone change must invalidate crash chart cache");
}

#[test]
fn linking_a_pull_request_focuses_the_reference_field() {
    let mut screen = open(filed(true, false));
    screen.click("Link a pull request", Screen::page);
    screen.page(Vec::new());
    screen.page(vec![Event::Text("#42".into())]);
    screen.click("Link", Screen::page);
    assert_eq!(screen.actions(), [Action::LinkPull { id: ID.into(), reference: "#42".into() }]);
}
