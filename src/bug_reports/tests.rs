use super::*;
use crate::client::{DaemonClientHandle, DaemonEvent};
use crate::config::AppConfig;
use serde_json::json;

struct App {
    ctx: egui::Context,
    state: AppState,
    reports: BugReports,
    settings: Settings,
    next_ws_seq: u32,
}

const ID: &str = "hexu-ui-0123456789abcdef";

/// For the tests of the page.
impl Run {
    pub fn of(agent: &str) -> Self {
        Self { agent: agent.into(), created: true, seen: true, ..Self::default() }
    }
}

impl Case {
    pub fn push(&mut self) {
        self.pushed = "c".repeat(40);
    }

    pub const fn do_all(&mut self) {
        self.progress = [Progress::Done; 4];
    }

    pub const fn set_progress(&mut self, step: Step, progress: Progress) {
        self.progress[step as usize] = progress;
    }
}

impl BugReports {
    pub fn with(cases: Vec<Case>, crashes: Vec<(String, CrashLog)>, checks: Vec<Check>) -> Self {
        let used = vec![AgentChoice { provider: "claude".into(), model: Some("m".into()), thinking: None }];
        let saved = Saved { cases, ..Saved::default() };
        let sandbox = Some(sandbox(true));
        Self { opened: true, listed: true, used, saved, checks, sandbox, crashes: crashes.into_iter().collect(), ..Self::default() }
    }

    pub fn ask_about(&mut self, id: &str) {
        self.questions.push_back(id.to_owned());
    }

    /// The statistics do not name an agent.
    pub fn forget_use(&mut self) {
        self.used.clear();
    }

    pub fn take_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.todo)
    }
}

fn sandbox(met: bool) -> Check {
    Check { need: Need::Sandbox, met, text: String::new(), command: None }
}

fn log(count: u32) -> CrashLog {
    CrashLog { message: "index out of bounds".into(), count, times: vec![now()], ..CrashLog::default() }
}

fn triage(verdict: Verdict, confidence: Confidence) -> Outcome {
    let triage = Triage { verdict, confidence, title: "t".into(), cause: "c".into(), fixable: true, ..Triage::default() };
    Outcome::Triage(Ok((triage, Draft { title: "t".into(), body: "b".into(), removed: None })))
}

fn triage_without_fix() -> Outcome {
    let Outcome::Triage(Ok((triage, draft))) = triage(Verdict::Bug, Confidence::High) else { unreachable!() };
    Outcome::Triage(Ok((Triage { fixable: false, ..triage }, draft)))
}

fn fix(failed_before: bool, file: &str) -> Outcome {
    let check = prompts::Check { command: "cargo test".into(), passed: true, note: String::new() };
    let fix = Fix { fixed: true, title: "f".into(), summary: "s".into(), failed_before, checks: vec![check], ..Fix::default() };
    let files = vec![github::FileChange { path: file.into(), added: 1, removed: 0 }];
    let change = Change { parent: "a".repeat(40), tree: "b".repeat(40), files };
    Outcome::Fix(Ok((fix, Draft { title: "f".into(), body: "b".into(), removed: None }, Some(change))))
}

fn link(number: u64, state: LinkState) -> Link {
    Link { number, url: format!("https://github.com/o/n/pull/{number}"), state }
}

fn prepared() -> Outcome {
    let folder = Some((PathBuf::from("/work/bug"), "a".repeat(40), "find it".to_owned()));
    Outcome::Prepared(Ok(Prepared { found: Found::default(), folder, images: Vec::new(), sandbox: Some(Sandbox::default()) }))
}

fn published(commit: char) -> Outcome {
    let commit = commit.to_string().repeat(40);
    Outcome::Pull(Ok(Published { link: link(8, LinkState::Open), target: "o/n".into(), branch: "fix".into(), commit }))
}

impl App {
    fn new(level: Level) -> Self {
        let mut state = AppState::new(
            "ws://127.0.0.1:1/ws".into(),
            None,
            crate::theme::ThemeKind::PaseoDark,
            fastframe_text::detect(),
            None,
            AppConfig::default(),
        );
        state.connection = ConnectionState::Connected(serde_json::from_value(json!({"features": {"toolPolicyEvaluation": true}})).expect("a server"));
        let provider = json!({
            "provider": "claude", "models": [{"id": "m", "label": "M", "thinkingOptions": [{"id": "high"}]}],
            "modes": [{"id": "default"}, {"id": "auto"}],
        });
        state.providers = vec![serde_json::from_value(provider).expect("a provider")];
        let used = vec![AgentChoice { provider: "claude".into(), model: Some("m".into()), thinking: Some("high".into()) }];
        let mut settings = Settings { look_up: false, ..Settings::default() };
        settings.set_level(level);
        let reports = BugReports { opened: true, listed: true, used, sandbox: Some(sandbox(true)), ..BugReports::default() };
        Self { ctx: egui::Context::default(), state, reports, settings, next_ws_seq: 0 }
    }

    fn add_project_to_state(&mut self, id: &str, display_name: &str, custom_name: Option<&str>, root: &str) {
        let project: ProjectDescriptor = serde_json::from_value(json!({
            "projectId": id,
            "projectDisplayName": display_name,
            "projectCustomName": custom_name,
            "projectRootPath": root,
            "projectKind": "non_git",
        }))
        .expect("a project");
        if !root.is_empty() {
            self.state.project_by_root.insert(root.trim_end_matches('/').to_owned(), id.to_owned());
        }
        self.state.projects.insert(id.to_owned(), project);
    }

    /// Simulates daemon replies for any queued Bug Reports project/workspace `Ask` commands,
    /// returning those commands in order while leaving non-provisioning commands (such as
    /// `ArenaCreate`) in `outbox`.
    fn drive_provisioning(&mut self) -> Vec<UiCommand> {
        let mut handled = Vec::new();
        loop {
            let mut deferred = Vec::new();
            let mut progressed = false;
            for cmd in std::mem::take(&mut self.reports.outbox) {
                match &cmd {
                    UiCommand::Ask(Ask::BugTriageAddProject { cwd }) => {
                        progressed = true;
                        let cwd = cwd.clone();
                        handled.push(cmd);
                        let name = Path::new(&cwd)
                            .file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("hexu-bugs")
                            .to_owned();
                        let project: ProjectDescriptor = serde_json::from_value(json!({
                            "projectId": "prj_triage",
                            "projectDisplayName": name,
                            "projectRootPath": cwd,
                            "projectKind": "non_git",
                        }))
                        .expect("a project");
                        self.state.project_by_root.insert(cwd.trim_end_matches('/').to_owned(), project.project_id.clone());
                        self.state.projects.insert(project.project_id.clone(), project.clone());
                        let catalog = WorkspaceCatalog::new(
                            &self.state.projects,
                            &self.state.empty_projects,
                            &self.state.workspaces,
                        );
                        self.reports.on_project_added(Ok(project), &catalog);
                    }
                    UiCommand::Ask(Ask::BugTriageRenameProject { project_id, name }) => {
                        progressed = true;
                        let (project_id, name) = (project_id.clone(), name.clone());
                        handled.push(cmd);
                        if let Some(project) = self.state.projects.get_mut(&project_id) {
                            project.project_custom_name = Some(name.clone());
                        }
                        for workspace in self
                            .state
                            .workspaces
                            .values_mut()
                            .filter(|ws| ws.project_id.as_deref() == Some(project_id.as_str()))
                        {
                            workspace.project_custom_name = Some(name.clone());
                        }
                        let catalog = WorkspaceCatalog::new(
                            &self.state.projects,
                            &self.state.empty_projects,
                            &self.state.workspaces,
                        );
                        self.reports.on_project_renamed(&project_id, Ok(()), &catalog);
                    }
                    UiCommand::Ask(Ask::BugTriageCreateWorkspace { case_id, project_id, path, title }) => {
                        progressed = true;
                        let (case_id, project_id, path, title) =
                            (case_id.clone(), project_id.clone(), path.clone(), title.clone());
                        handled.push(cmd);
                        self.next_ws_seq += 1;
                        let ws_id = format!("wks_{}", self.next_ws_seq);
                        let project = self.state.projects.get(&project_id);
                        let ws: crate::protocol::WorkspaceDescriptor = serde_json::from_value(json!({
                            "id": ws_id,
                            "projectId": project_id,
                            "projectDisplayName": project.map(|p| p.project_display_name.clone()),
                            "projectCustomName": project.and_then(|p| p.project_custom_name.clone()),
                            "projectRootPath": project.map(|p| p.project_root_path.clone()),
                            "workspaceDirectory": path,
                            "workspaceKind": "directory",
                            "name": title,
                            "title": title,
                        }))
                        .expect("a workspace");
                        self.state.workspaces.insert(ws_id.clone(), ws);
                        self.reports.on_workspace_created(&case_id, Ok(ws_id));
                    }
                    UiCommand::Ask(Ask::BugTriageRenameWorkspace { workspace_id, title }) => {
                        progressed = true;
                        let (workspace_id, title) = (workspace_id.clone(), title.clone());
                        handled.push(cmd);
                        if let Some(ws) = self.state.workspaces.get_mut(&workspace_id) {
                            ws.title = Some(title);
                        }
                    }
                    _ => deferred.push(cmd),
                }
            }
            // Keep deferred commands ahead of any newly queued commands from replies.
            let mut next = deferred;
            next.append(&mut self.reports.outbox);
            self.reports.outbox = next;
            if !progressed {
                break;
            }
        }
        handled
    }

    fn crash(&mut self, count: u32) {
        self.reports.take_crashes(vec![(ID.into(), log(count))], &self.settings, &self.state, &self.ctx);
        self.reports.ask_about_found();
    }

    fn known(&mut self, found: Found) {
        self.reports.on_known(ID, Ok(found), &self.settings, &self.state, &self.ctx);
        self.reports.ask_about_found();
    }

    fn act(&mut self, action: Action) {
        self.reports.perform(action, &self.settings, &self.state, &self.ctx);
    }

    fn answer(&mut self, outcome: Outcome) {
        self.answer_with(outcome, false);
    }

    fn answer_with(&mut self, outcome: Outcome, is_cancelled: bool) {
        let answer = Answer { id: ID.into(), outcome, cancelled: Arc::new(AtomicBool::new(is_cancelled)) };
        self.reports.apply(answer, &self.settings, &self.state, &self.ctx);
    }

    fn begin(&mut self, step: Step) {
        self.act(Action::Begin { id: ID.into(), step, wish: String::new() });
    }

    fn follow(&mut self) {
        self.reports.follow(&self.state.agents, "", &self.settings, &self.ctx);
    }

    fn case(&self) -> &Case {
        self.reports.case(ID).expect("the case")
    }

    fn next_steps(&self) -> Vec<Step> {
        self.reports.next_steps(self.case())
    }

    fn at(&self) -> (Step, Stage) {
        (self.case().step, self.case().stage)
    }

    fn run(&mut self) -> &mut Run {
        self.reports.case_mut(ID).and_then(|case| case.run.as_mut()).expect("a run")
    }

    /// Lets the daemon say something about the agent of the case.
    fn agent(&mut self, status: &str) {
        let id = self.run().agent.clone();
        let snapshot: AgentSnapshot = serde_json::from_value(json!({"id": id, "status": status})).expect("an agent");
        self.state.agents.insert(id, AgentEntry::from_snapshot(snapshot, None));
        self.follow();
    }

    fn commands(&mut self) -> Vec<UiCommand> {
        std::mem::take(&mut self.reports.outbox)
    }

    /// Goes from a new crash to an agent at work.
    fn start(&mut self) {
        self.crash(1);
        self.begin(Step::Cause);
        self.answer(prepared());
        self.drive_provisioning();
        self.agent("running");
        assert_eq!(self.at(), (Step::Cause, Stage::Working));
        self.commands();
    }
}

#[test]
fn bug_report_settings_use_the_split_ui_repository() {
    let mut settings = Settings::default();
    assert_eq!(settings.repository, "hexuai/hexu-ui");
    for home in ["hexuai/hexu", "maci0/hexu", "maci0/hexu-ui"] {
        settings.repository = home.into();
        settings.clamp();
        assert_eq!(settings.repository, "hexuai/hexu-ui", "{home}");
    }
    settings.repository = "example/desktop".into();
    settings.clamp();
    assert_eq!(settings.repository, "example/desktop");
}

#[test]
fn settings_that_make_no_sense_are_repaired() {
    let text = r#"{"cause": "off", "fix": "off", "pull": "automatic", "repository": "a;b", "daily": 900, "minutes": 0}"#;
    let mut settings: Settings = serde_json::from_str(text).expect("settings");
    settings.clamp();
    assert_eq!((settings.cause, settings.pull), (Consent::Ask, Consent::Off));
    assert_eq!((settings.repository.as_str(), settings.daily, settings.minutes), (HOME_REPOSITORY, 20, 10));
    for (level, _) in Level::ALL {
        settings.set_level(level);
        assert_eq!(settings.level(), Some(level));
    }
    settings.set_consent(Step::Fix, Consent::Off);
    assert_eq!((settings.pull, settings.level()), (Consent::Off, None), "without a fix there is no pull request");
    settings.set_consent(Step::Pull, Consent::Automatic);
    assert_eq!(settings.fix, Consent::Ask);
    let folder = |folder: &str| Settings { folder: folder.into(), ..Settings::default() }.folder();
    let home = crate::plugins::real_user_home();
    assert_eq!(folder(" "), home.join("hexu-bugs"));
    let other = std::env::temp_dir().join("x");
    assert_eq!((folder("~/x"), folder(&other.to_string_lossy())), (home.join("x"), other));
}

#[test]
fn the_user_is_asked_once_for_each_time_it_happens() {
    let mut app = App::new(Level::Pull);
    app.crash(1);
    assert_eq!(app.reports.question().map(|case| case.id.as_str()), Some(ID));
    assert_eq!(app.reports.waiting(), 1);
    app.act(Action::NotNow { id: ID.into(), mute: false });
    assert!(app.reports.question().is_none() && app.reports.waiting() == 0);
    app.crash(1);
    assert!(app.reports.question().is_none(), "it did not happen again");
    app.crash(2);
    assert!(app.reports.question().is_some());
    app.act(Action::NotNow { id: ID.into(), mute: true });
    app.crash(3);
    assert!(app.reports.question().is_none(), "the user does not want to be asked");
    app.act(Action::Mute { id: ID.into(), mute: false });
    app.crash(4);
    assert!(app.reports.question().is_some());
}

#[test]
fn the_latest_crash_is_asked_about_first() {
    let mut app = App::new(Level::Pull);
    let logs = [("old", 100), ("new", 300), ("middle", 200)].map(|(id, at)| (id.to_owned(), CrashLog { times: vec![at], ..log(1) }));
    app.reports.take_crashes(logs.to_vec(), &Settings { look_up: false, ..app.settings.clone() }, &app.state, &app.ctx);
    // GitHub answers in any order.
    app.reports.found = ["middle", "old", "new"].map(str::to_owned).to_vec();
    app.reports.jobs.insert("old".into(), Arc::default());
    app.reports.ask_about_found();
    assert!(app.reports.question().is_none(), "one is still looked up");
    app.reports.jobs.clear();
    app.reports.ask_about_found();
    assert_eq!(app.reports.questions, ["new", "middle", "old"]);
}

#[test]
fn a_crash_with_a_pull_request_needs_no_question() {
    let mut app = App::new(Level::Pull);
    app.crash(1);
    app.reports.questions.clear();
    app.known(Found { pull: Some(link(7, LinkState::Open)), ..Found::default() });
    assert!(app.reports.question().is_none());
    assert_eq!(app.case().stage, Stage::Done);
    app.crash(2);
    assert!(app.reports.question().is_none());

    // Merged, and this build does not have it.
    app.known(Found { pull: Some(link(7, LinkState::Merged)), has_fix: Some(false), ..Found::default() });
    assert!(app.reports.question().is_none() && app.case().note.contains("newer version"));
    // This build has the fix, so it did not help.
    app.known(Found { pull: Some(link(7, LinkState::Merged)), has_fix: Some(true), ..Found::default() });
    assert_eq!(app.reports.question().map(|case| case.stage), Some(Stage::New));
    app.reports.questions.clear();
    // Nobody wanted that one.
    app.known(Found { pull: Some(link(7, LinkState::Closed)), ..Found::default() });
    assert!(app.reports.question().is_some());
}

#[test]
fn each_step_waits_for_the_user() {
    let mut app = App::new(Level::Pull);
    app.crash(1);
    app.begin(Step::Cause);
    assert_eq!(app.at(), (Step::Cause, Stage::Busy));
    assert!(app.reports.question().is_none());
    app.answer(prepared());
    let provisioned = app.drive_provisioning();
    assert!(matches!(
        provisioned.as_slice(),
        [
            UiCommand::Ask(Ask::BugTriageAddProject { .. }),
            UiCommand::Ask(Ask::BugTriageRenameProject { name, .. }),
            UiCommand::Ask(Ask::BugTriageCreateWorkspace { project_id, path, .. }),
        ] if name == TRIAGE_PROJECT_NAME && project_id == "prj_triage" && path == "/work/bug"
    ));
    let commands = app.commands();
    let [UiCommand::ArenaCreate { request_id, params }] = commands.as_slice() else { panic!("{} commands", commands.len()) };
    assert!(request_id.starts_with("arena-"), "the client treats others as chats that the user starts");
    assert_eq!((params.provider.as_str(), params.model.as_deref(), params.thinking_option_id.as_deref()), ("claude", Some("m"), Some("high")));
    assert_eq!((params.mode_id.as_deref(), params.cwd.as_str(), params.workspace_id.as_deref()), (Some("acceptEdits"), "/work/bug", Some("wks_1")));
    assert!(params.sandbox.is_some());
    app.reports.on_created(&request_id.clone(), params.agent_id.clone().as_deref(), None);
    app.agent("running");
    app.agent("idle");
    assert!(app.reports.reading.contains(ID));
    app.answer(triage(Verdict::Bug, Confidence::High));
    assert_eq!(app.at(), (Step::Issue, Stage::Ready));
    assert_eq!(app.reports.waiting(), 1);
    app.begin(Step::Issue);
    app.answer(Outcome::Issue(Ok(link(5, LinkState::Open))));
    let title_updates = app.drive_provisioning();
    assert!(matches!(
        title_updates.last(),
        Some(UiCommand::Ask(Ask::BugTriageRenameWorkspace { workspace_id, title }))
            if workspace_id == "wks_1" && title == "#5 t"
    ));
    assert_eq!(app.at(), (Step::Fix, Stage::Ready));
    app.begin(Step::Fix);
    app.answer(Outcome::Asked(Ok(("fix it".into(), None))));
    assert!(matches!(app.commands().as_slice(), [UiCommand::SendMessage { text, .. }] if text == "fix it"), "the same agent goes on");
    app.agent("running");
    app.agent("idle");
    app.answer(fix(true, "src/a.rs"));
    assert_eq!(app.at(), (Step::Pull, Stage::Ready));
    app.begin(Step::Pull);
    app.answer(published('c'));
    assert_eq!((app.at().1, app.case().pushed.len()), (Stage::Done, 40));
    assert!(Step::ALL.iter().all(|step| app.case().progress(*step) == Progress::Done));

    // More work on the same pull request ends in an update of it.
    app.act(Action::FollowUp { id: ID.into(), what: FollowUp::Review, wish: String::new() });
    assert_eq!(app.at(), (Step::Fix, Stage::Busy));
    app.answer(Outcome::Asked(Ok(("more".into(), None))));
    app.agent("running");
    app.agent("idle");
    app.answer(fix(true, "src/a.rs"));
    assert_eq!(app.at(), (Step::Pull, Stage::Ready));
    assert!(app.case().is_update());
}

#[test]
fn full_auto_goes_through_without_the_user() {
    let mut app = App::new(Level::FullAuto);
    app.crash(1);
    assert_eq!((app.at(), app.case().alone), ((Step::Cause, Stage::Busy), true));
    app.answer(prepared());
    app.drive_provisioning();
    app.agent("running");
    app.agent("idle");
    app.answer(triage(Verdict::Bug, Confidence::High));
    assert_eq!(app.at(), (Step::Issue, Stage::Busy));
    app.answer(Outcome::Issue(Ok(link(5, LinkState::Open))));
    assert_eq!(app.at(), (Step::Fix, Stage::Busy));
    app.answer(Outcome::Asked(Ok(("fix it".into(), None))));
    app.agent("running");
    app.agent("idle");
    app.answer(fix(true, "src/a.rs"));
    assert_eq!(app.at(), (Step::Pull, Stage::Busy));
    app.answer(published('c'));
    assert_eq!(app.case().stage, Stage::Done);
    assert!(app.reports.question().is_none() && app.reports.talks.is_empty());
}

/// Adds Codex, which has no sandbox, as the agent that is used most.
fn prefer_codex(app: &mut App) {
    let codex = json!({"provider": "codex", "models": [{"id": "c"}], "modes": [{"id": "auto-review"}]});
    app.state.providers.push(serde_json::from_value(codex).expect("a provider"));
    app.reports.used.insert(0, AgentChoice { provider: "codex".into(), model: Some("c".into()), thinking: None });
}

fn asks_anyway(app: &App) -> Option<&'static str> {
    app.reports.asks_anyway(&app.settings, &app.state.providers, app.state.features())
}

#[test]
fn a_crash_of_the_daemon_is_fixed_only_when_the_user_says_so() {
    // Reports from before hexu-ui could go on have no simple fix.
    for is_hard in [true, false] {
        let mut app = App::new(Level::FullAuto);
        let crash = CrashLog { kind: crash::Kind::Daemon, ..log(1) };
        app.reports.take_crashes(vec![(ID.into(), crash)], &app.settings, &app.state, &app.ctx);
        assert!(app.case().is_service());
        app.answer(prepared());
        app.drive_provisioning();
        app.agent("running");
        app.answer(if is_hard { triage_without_fix() } else { triage(Verdict::Bug, Confidence::High) });
        app.answer(Outcome::Issue(Ok(link(5, LinkState::Open))));
        assert!(app.case().history.iter().any(|event| event.text.starts_with("A bug in the daemon")));
        if is_hard {
            assert_eq!((app.at(), app.case().note.as_str()), ((Step::Issue, Stage::Done), "The issue is filed"));
            assert_eq!(app.next_steps(), [Step::Fix]);
        } else {
            assert_eq!(app.at(), (Step::Fix, Stage::Ready));
            assert!(app.case().note.contains("only when you say so"), "{}", app.case().note);
        }
        app.begin(Step::Fix);
        assert_eq!(app.at(), (Step::Fix, Stage::Busy));
        app.answer(Outcome::Asked(Ok(("fix it".into(), None))));
        app.agent("running");
        app.answer(fix(true, "native/pty/pty.c"));
        assert_eq!(app.at(), (Step::Pull, Stage::Ready), "nothing is published before the user has seen it");
        assert!(app.case().note.contains("the daemon"), "{}", app.case().note);
    }

    let mut app = App::new(Level::Pull);
    let crash = CrashLog { kind: crash::Kind::Daemon, ..log(1) };
    app.reports.take_crashes(vec![(ID.into(), crash)], &app.settings, &app.state, &app.ctx);
    // Another version of the daemon may have the change, and nothing here knows.
    let merged = |has_fix| Found { pull: Some(link(7, LinkState::Merged)), has_fix, ..Found::default() };
    for has_fix in [Some(true), Some(false), None] {
        app.known(merged(has_fix));
        let case = app.reports.question().expect("the user is asked");
        assert!(case.is_service() && case.note.contains("update of the daemon"), "{}", case.note);
        app.reports.questions.clear();
    }
}

#[test]
fn the_daemon_log_is_read_after_each_connection() {
    let mut app = App::new(Level::Pull);
    app.reports.lock = std::env::current_exe().and_then(std::fs::File::open).ok();
    app.reports.next_cli_scan = now() + CLI_SCAN_INTERVAL;
    let has_work = |app: &App| app.reports.has_work(true, &app.state.agents, 60).is_ok();
    assert!(!has_work(&app));
    app.reports.on_listed();
    assert!(has_work(&app) && app.reports.look_at_daemon);
}

#[test]
fn an_agent_begins_without_the_user_only_in_a_sandbox() {
    let mut app = App::new(Level::FullAuto);
    prefer_codex(&mut app);
    app.crash(1);
    let run = app.case().run.clone().expect("a run");
    assert_eq!((run.choice.provider.as_str(), run.confined, run.alone), ("claude", true, true), "the first that has one");
    assert_eq!(asks_anyway(&app), None);

    for (check, reason) in [(None, "requirements"), (Some(sandbox(false)), "requirements"), (Some(sandbox(true)), "Claude Code")] {
        let mut app = App::new(Level::FullAuto);
        prefer_codex(&mut app);
        if check.as_ref().is_some_and(|check| check.met) {
            app.reports.used.truncate(1);
        } else {
            app.reports.used.remove(0);
        }
        app.reports.sandbox = check;
        app.crash(1);
        assert_eq!(app.reports.question().map(|case| case.stage), Some(Stage::New), "the user is asked");
        assert!(asks_anyway(&app).is_some_and(|text| text.contains(reason)), "{:?}", asks_anyway(&app));
        // The user is there now, so it goes without one.
        app.begin(Step::Cause);
        let run = app.case().run.as_ref().expect("a run");
        assert_eq!((app.at(), run.confined, run.mode.as_deref() == Some(sandbox::MODE)), ((Step::Cause, Stage::Busy), false, false));
    }

    let mut app = App::new(Level::FullAuto);
    prefer_codex(&mut app);
    app.settings.sandbox = false;
    app.crash(1);
    let run = app.case().run.as_ref().expect("a run");
    assert_eq!((run.choice.provider.as_str(), run.confined, asks_anyway(&app)), ("codex", false, None), "the user wants it so");
}

#[test]
fn an_agent_without_a_sandbox_does_not_go_on_by_itself() {
    let mut app = App::new(Level::FullAuto);
    app.settings.cause = Consent::Ask;
    app.settings.issue = Consent::Off;
    prefer_codex(&mut app);
    app.start();
    app.answer(triage(Verdict::Bug, Confidence::High));
    assert_eq!(app.at(), (Step::Fix, Stage::Ready));
    assert!(app.case().note.contains("not in a sandbox"), "{}", app.case().note);
    app.begin(Step::Fix);
    assert_eq!(app.at(), (Step::Fix, Stage::Busy));
}

#[test]
fn an_agent_that_should_be_in_a_sandbox_never_begins_without_one() {
    let mut app = App::new(Level::FullAuto);
    app.crash(1);
    let Outcome::Prepared(Ok(prepared)) = prepared() else { panic!("not prepared") };
    app.answer(Outcome::Prepared(Ok(Prepared { sandbox: None, ..prepared })));
    assert_eq!((app.case().stage, app.commands().len()), (Stage::Stopped, 0));
    // The app was updated or a program is gone, and the work begins again by itself.
    app.reports.sandbox = None;
    app.reports.begin(ID, Step::Cause, "", false, &app.settings, &app.state, &app.ctx);
    assert_eq!(app.case().stage, Stage::Stopped);
    assert!(app.case().note.contains("without you"), "{}", app.case().note);
    app.act(Action::Retry(ID.into()));
    assert_eq!((app.case().stage, app.case().alone), (Stage::Busy, false), "the user can");
}

#[test]
fn the_same_sandbox_stays_with_the_agent() {
    let mut app = App::new(Level::FullAuto);
    app.crash(1);
    let of_this = Sandbox { env: [("A".to_owned(), "b".to_owned())].into(), ..Sandbox::default() };
    let Outcome::Prepared(Ok(prepared)) = prepared() else { panic!("not prepared") };
    app.answer(Outcome::Prepared(Ok(Prepared { sandbox: Some(of_this.clone()), ..prepared })));
    app.drive_provisioning();
    app.commands();
    // The connection was lost before the answer.
    app.reports.requested.clear();
    app.follow();
    let commands = app.commands();
    assert!(matches!(
        commands.as_slice(),
        [UiCommand::ArenaCreate { params, .. }]
            if params.sandbox.as_ref() == Some(&of_this) && params.workspace_id.as_deref() == Some("wks_1")
    ));
    app.agent("running");
    let agent = app.run().agent.clone();
    assert!(app.reports.is_kept_in(&agent) && !app.reports.is_kept_in("another"));
    app.answer(triage(Verdict::Bug, Confidence::High));
    app.answer(Outcome::Issue(Ok(link(5, LinkState::Open))));
    let run = app.run();
    assert_eq!((run.step, run.confined, run.alone, run.sandbox.as_ref()), (Step::Fix, true, true, Some(&of_this)));
}

#[test]
fn full_auto_asks_when_it_is_not_sure() {
    let mut app = App::new(Level::FullAuto);
    app.start();
    app.answer(triage(Verdict::Bug, Confidence::Medium));
    assert_eq!(app.at(), (Step::Issue, Stage::Ready));
    assert!(!app.case().note.is_empty());

    for (failed_before, file) in [(false, "src/a.rs"), (true, "build.rs")] {
        let mut app = App::new(Level::FullAuto);
        app.start();
        app.answer(triage(Verdict::Bug, Confidence::High));
        app.answer(Outcome::Issue(Ok(link(5, LinkState::Open))));
        app.answer(Outcome::Asked(Ok(("fix it".into(), None))));
        app.agent("running");
        app.answer(fix(failed_before, file));
        assert_eq!(app.at(), (Step::Pull, Stage::Ready), "{file}");
    }
}

#[test]
fn full_auto_starts_only_so_many_agents_a_day() {
    let mut app = App::new(Level::FullAuto);
    app.reports.saved.starts = vec![now() - 90_000, now() - 10, now() - 5, now()];
    app.crash(1);
    assert_eq!(app.case().stage, Stage::New);
    assert!(app.reports.question().is_some(), "the user decides about the rest");
}

#[test]
fn what_is_no_bug_ends_after_the_cause() {
    for verdict in [Verdict::AlreadyFixed, Verdict::Duplicate, Verdict::Outside, Verdict::NoBug, Verdict::Unclear] {
        let mut app = App::new(Level::FullAuto);
        app.start();
        app.answer(triage(verdict, Confidence::High));
        assert_eq!(app.case().stage, Stage::Done, "{verdict:?}");
        assert_eq!(app.next_steps(), []);
        assert_eq!(app.case().lacks(Step::Fix), Some(Lack::Bug));
    }
}

#[test]
fn a_level_ends_where_it_says_and_the_user_can_go_on() {
    let mut app = App::new(Level::Triage);
    app.start();
    app.answer(triage(Verdict::Bug, Confidence::High));
    assert_eq!(app.case().stage, Stage::Done);
    assert_eq!(app.next_steps(), [Step::Issue, Step::Fix]);
    app.act(Action::Review { id: ID.into(), step: Step::Pull });
    assert_eq!(app.case().stage, Stage::Done, "there is nothing to publish");
    app.act(Action::Review { id: ID.into(), step: Step::Issue });
    assert_eq!(app.at(), (Step::Issue, Stage::Ready));
}

#[test]
fn a_bug_without_a_simple_fix_can_be_tried_and_is_not_published_by_itself() {
    let mut app = App::new(Level::FullAuto);
    app.crash(1);
    app.answer(prepared());
    app.drive_provisioning();
    app.agent("running");
    app.answer(triage_without_fix());
    app.answer(Outcome::Issue(Ok(link(5, LinkState::Open))));
    assert_eq!((app.at(), app.next_steps()), ((Step::Issue, Stage::Done), vec![Step::Fix]));
    app.begin(Step::Fix);
    app.answer(Outcome::Asked(Ok(("fix it".into(), None))));
    app.agent("running");
    app.answer(fix(true, "src/a.rs"));
    assert_eq!(app.at(), (Step::Pull, Stage::Ready));
    assert!(app.case().note.contains("no simple fix"), "{}", app.case().note);
}

#[test]
fn a_fix_that_was_left_can_still_be_published() {
    let mut app = App::new(Level::Pull);
    app.settings.set_consent(Step::Pull, Consent::Off);
    app.start();
    app.answer(triage(Verdict::Bug, Confidence::High));
    app.act(Action::Skip(ID.into()));
    app.begin(Step::Fix);
    app.answer(Outcome::Asked(Ok(("fix it".into(), None))));
    app.agent("running");
    app.answer(fix(true, "src/a.rs"));
    assert_eq!((app.at(), app.case().note.as_str()), ((Step::Fix, Stage::Done), "The fix is in the checkout"));
    assert_eq!(app.next_steps(), [Step::Pull, Step::Issue], "what was skipped comes last");
    app.act(Action::Review { id: ID.into(), step: Step::Pull });
    assert_eq!(app.at(), (Step::Pull, Stage::Ready));
}

#[test]
fn without_its_checkout_a_bug_gets_no_fix() {
    let mut app = App::new(Level::Issue);
    app.start();
    app.answer(triage(Verdict::Bug, Confidence::High));
    app.act(Action::Skip(ID.into()));
    assert_eq!(app.next_steps(), [Step::Fix, Step::Issue]);
    app.answer(Outcome::Deleted(Ok(())));
    assert_eq!((app.case().lacks(Step::Fix), app.next_steps()), (Some(Lack::Checkout), vec![Step::Issue]));
    // Its folder for the results would be made wherever the app was started.
    let desk = Desk { state: PathBuf::new(), settings: app.settings.clone(), rules: Rules::default(), saved: None, cancelled: Arc::default(), gh_program: None };
    assert_eq!(desk.ask_for_fix(app.case(), None, "").err().as_deref(), Some("The checkout was deleted"));
}

#[test]
fn a_test_crash_is_never_published() {
    let mut app = App::new(Level::FullAuto);
    let test = CrashLog { message: crash::TEST_MESSAGE.into(), ..log(1) };
    app.reports.take_crashes(vec![(ID.into(), test)], &Settings { look_up: true, ..app.settings.clone() }, &app.state, &app.ctx);
    app.reports.ask_about_found();
    assert!(app.reports.question().is_some(), "it is asked about, whatever the settings are");
    app.begin(Step::Cause);
    app.answer(prepared());
    app.drive_provisioning();
    app.agent("running");
    app.answer(triage(Verdict::Bug, Confidence::High));
    assert_eq!(app.case().stage, Stage::Done);
    assert_eq!((app.next_steps(), app.reports.lacks(app.case(), Step::Issue)), (Vec::new(), Some(Lack::Test)));
    app.act(Action::Review { id: ID.into(), step: Step::Issue });
    assert_eq!(app.case().stage, Stage::Done);
    assert!(app.case().issue_link.is_none());
}

#[test]
fn an_agent_without_results_has_a_question_or_gets_a_reminder() {
    let missing = || Outcome::Triage(Err("triage.json is missing".into()));
    let mut app = App::new(Level::Pull);
    app.start();
    app.answer(missing());
    assert_eq!(app.case().stage, Stage::Answer);
    // The user answers in the chat.
    app.agent("running");
    assert_eq!(app.at(), (Step::Cause, Stage::Working));

    app.answer(Outcome::Triage(Err("triage.json has a mistake: x".into())));
    assert!(matches!(app.commands().as_slice(), [UiCommand::SendMessage { text, .. }] if text.contains("has a mistake")));
    app.agent("running");
    app.answer(Outcome::Triage(Err("triage.json has a mistake: x".into())));
    assert_eq!(app.case().stage, Stage::Stopped, "one reminder is enough");

    let mut app = App::new(Level::Pull);
    app.start();
    app.reports.case_mut(ID).expect("the case").alone = true;
    app.answer(missing());
    assert_eq!((app.case().stage, app.commands().len()), (Stage::Working, 1));
    app.agent("running");
    app.answer(missing());
    assert_eq!(app.case().stage, Stage::Stopped);
}

#[test]
fn the_user_can_go_on_with_the_agent_before_deciding() {
    let mut app = App::new(Level::Pull);
    app.start();
    app.agent("idle");
    app.answer(triage(Verdict::Bug, Confidence::High));
    assert_eq!(app.at(), (Step::Issue, Stage::Ready));
    app.agent("running");
    assert_eq!(app.at(), (Step::Cause, Stage::Working), "the draft is not final");
    app.agent("idle");
    app.answer(triage(Verdict::NoBug, Confidence::High));
    assert_eq!(app.case().stage, Stage::Done);
}

#[test]
fn what_the_user_stops_stays_stopped() {
    let mut app = App::new(Level::FullAuto);
    app.start();
    app.act(Action::Stop(ID.into()));
    assert!(matches!(app.commands().as_slice(), [UiCommand::CancelAgent { .. }]));
    // The agent needs a moment, and results that were being read come late.
    app.agent("running");
    app.answer(triage(Verdict::Bug, Confidence::High));
    assert_eq!(app.at(), (Step::Cause, Stage::Stopped));
    app.agent("idle");
    app.agent("running");
    assert_eq!(app.case().stage, Stage::Working, "the user took it up again in the chat");

    let mut app = App::new(Level::FullAuto);
    app.crash(1);
    app.begin(Step::Cause);
    app.answer_with(prepared(), true);
    assert_eq!((app.case().stage, app.commands().len()), (Stage::Stopped, 0), "no agent starts");

    let mut app = App::new(Level::FullAuto);
    app.start();
    app.answer(triage(Verdict::Bug, Confidence::High));
    app.answer_with(Outcome::Issue(Ok(link(5, LinkState::Open))), true);
    assert_eq!(app.case().stage, Stage::Stopped);
    assert!(app.case().issue_link.is_some(), "what was published is known");
}

#[test]
fn an_agent_that_takes_too_long_is_stopped() {
    let mut app = App::new(Level::Pull);
    app.start();
    app.run().begun -= i64::from(app.settings.minutes) * 60 + 1;
    app.follow();
    assert_eq!(app.case().stage, Stage::Stopped);
    assert!(matches!(app.commands().as_slice(), [UiCommand::CancelAgent { .. }]));

    let mut app = App::new(Level::Pull);
    app.crash(1);
    app.begin(Step::Cause);
    app.answer(prepared());
    app.drive_provisioning();
    app.agent("idle");
    assert_eq!(app.case().stage, Stage::Working, "it did not begin yet");
    app.run().sent -= PATIENCE + 1;
    app.follow();
    assert_eq!(app.case().stage, Stage::Stopped);
}

#[test]
fn a_lost_connection_asks_for_the_same_agent_again() {
    let mut app = App::new(Level::Pull);
    app.crash(1);
    app.begin(Step::Cause);
    app.answer(prepared());
    app.drive_provisioning();
    let agent = app.run().agent.clone();
    app.commands();
    app.follow();
    assert_eq!(app.commands().len(), 0);
    app.reports.disconnected();
    app.reports.on_listed();
    app.follow();
    let commands = app.commands();
    assert!(matches!(
        commands.as_slice(),
        [UiCommand::ArenaCreate { params, .. }]
            if params.agent_id.as_ref() == Some(&agent) && params.workspace_id.as_deref() == Some("wks_1")
    ));
    app.reports.on_created(&format!("{CREATE}{agent}"), None, Some("no such provider".into()));
    assert_eq!((app.case().stage, app.case().note.as_str()), (Stage::Stopped, "no such provider"));
}

#[test]
fn a_restart_of_the_app_repeats_nothing_by_itself_unless_it_works_alone() {
    let mut app = App::new(Level::Pull);
    app.start();
    app.answer(triage(Verdict::Bug, Confidence::High));
    app.begin(Step::Issue);
    app.reports.resume();
    assert_eq!(app.case().stage, Stage::Stopped);
    assert!(app.reports.resuming.is_empty());

    let case = app.reports.case_mut(ID).expect("the case");
    (case.stage, case.alone) = (Stage::Busy, true);
    app.reports.resume();
    assert_eq!(app.reports.resuming, [ID]);
    let case = app.reports.case_mut(ID).expect("the case");
    (case.stage, case.resumed) = (Stage::Busy, true);
    app.reports.resuming.clear();
    app.reports.resume();
    assert!(app.reports.resuming.is_empty(), "a job that ends the app is not tried for ever");
}

#[test]
fn a_step_begins_only_with_what_it_needs() {
    let mut app = App::new(Level::Pull);
    let missing = |need| Check { need, met: false, text: "Not installed".into(), command: None };
    app.reports.checks = vec![missing(needs::Need::Gh)];
    app.crash(1);
    assert_eq!(app.reports.problem(Step::Cause, &app.settings, &app.state), None);
    assert_eq!(app.reports.problem(Step::Pull, &app.settings, &app.state).as_deref(), Some("GitHub CLI: not installed"));
    app.reports.used.clear();
    app.begin(Step::Cause);
    assert_eq!(app.case().stage, Stage::Stopped);
    assert!(app.case().note.contains("Choose an agent"), "{}", app.case().note);
}

#[test]
fn an_agent_only_works_on_this_computer() {
    let mut app = App::new(Level::Pull);
    assert_eq!(obstacle(&app.state), None);
    let info = |host: &str| ConnectionState::Connected(serde_json::from_value(json!({"hostname": host})).expect("a server"));
    app.state.connection = info(&crate::redact::host_name());
    assert_eq!(obstacle(&app.state), None);
    app.state.connection = info("some-other-computer");
    assert!(obstacle(&app.state).is_some(), "a tunnel");
    app.state.connection = info("");
    app.state.daemon_url = "wss://relay.paseo.sh/ws".into();
    assert!(obstacle(&app.state).is_some());
    app.state.connection = ConnectionState::Disconnected(String::new());
    assert!(obstacle(&app.state).is_some());
}

#[test]
fn a_text_that_the_user_made_private_again_is_not_published() {
    let folder = std::env::temp_dir().join(format!("hexu-ui-desk-{}", crate::browser::new_uuid_v4()));
    let rules = Rules { personal: true, homes: vec!["/home/jane".into()], ..Rules::default() };
    let desk = Desk { state: folder.clone(), settings: Settings::default(), rules, saved: None, cancelled: Arc::default(), gh_program: None };
    let case = Case { id: ID.into(), ..Case::default() };
    let draft = desk.draft("Panic in /home/jane/x", "See @jane at jane@example.com. Fixes #3");
    assert_eq!((draft.title.as_str(), draft.body.as_str()), ("Panic in <path>", "See `@jane` at <email>. see #3"));
    assert_eq!(draft.removed.as_deref(), Some("1 path and 1 email"));
    let file = desk.final_text(&case, &draft, "Fixes #9\n\n").expect("a file");
    let text = std::fs::read_to_string(file).expect("the text");
    assert_eq!(text, format!("See `@jane` at <email>. see #3\n\nFixes #9\n\nBug ID: `{ID}`\n"));
    let edited = Draft { body: "from /home/jane/x".into(), ..draft };
    assert!(desk.final_text(&case, &edited, "").expect_err("a refusal").contains("1 path"));
    std::fs::remove_dir_all(folder).expect("the folder");
}

#[test]
fn only_a_folder_of_this_app_is_deleted() {
    let root = std::env::temp_dir().join(format!("hexu-ui-delete-{}", crate::browser::new_uuid_v4()));
    let desk = Desk { state: root.clone(), settings: Settings::default(), rules: Rules::default(), saved: None, cancelled: Arc::default(), gh_program: None };
    let case = |name: &str| Case { id: ID.into(), place: root.join(name), ..Case::default() };
    for name in ["documents", ID] {
        std::fs::create_dir_all(root.join(name)).expect("a folder");
        assert!(desk.delete(&case(name)).is_err(), "{name}");
        assert!(root.join(name).is_dir());
    }
    std::fs::create_dir_all(root.join(ID).join("skills/hexu-ui-bug-triage")).expect("a folder");
    std::fs::write(root.join(ID).join("skills/hexu-ui-bug-triage/SKILL.md"), "").expect("a file");
    desk.delete(&case(ID)).expect("it goes");
    assert!(!root.join(ID).exists() && root.join("documents").is_dir());
    assert!(desk.delete(&Case { id: ID.into(), ..Case::default() }).is_ok(), "there is nothing to delete");
    std::fs::remove_dir_all(root).expect("the folder");
}

#[test]
fn the_report_for_the_agent_has_nothing_private() {
    let rules = Rules { personal: true, homes: vec!["/home/jane".into()], ..Rules::default() };
    let desk = Desk { state: PathBuf::new(), settings: Settings::default(), rules, saved: None, cancelled: Arc::default(), gh_program: None };
    let case = Case { id: ID.into(), alone: true, ..Case::default() };
    let log = CrashLog { message: "cannot open \"/home/jane/x\": `run this` ```".into(), ..log(1) };
    let text = desk.report(&case, Some(&log));
    assert!(text.contains(ID) && !text.contains("jane") && !text.contains("run this"), "{text}");
    let told = Case { report: "It broke in /home/jane/x".into(), alone: false, ..case };
    let text = desk.report(&told, None);
    assert!(text.contains("It broke in <path>"), "{text}");
}

#[test]
fn old_cases_go_but_not_those_that_would_come_back() {
    let mut app = App::new(Level::Pull);
    app.crash(1);
    for at in 0..MOST_CASES {
        app.reports.saved.cases.push(Case { id: format!("hexu-ui-{at}"), stage: Stage::Done, updated: at as i64 + now(), ..Case::default() });
    }
    app.reports.trim();
    assert_eq!(app.reports.cases().len(), MOST_CASES);
    assert!(app.reports.case(ID).is_some(), "its crash log is still there");
    assert!(app.reports.case("hexu-ui-0").is_none());
}

#[test]
fn the_state_survives_a_restart() {
    let dir = std::env::temp_dir().join(format!("hexu-ui-cases-{}", crate::browser::new_uuid_v4()));
    let mut app = App::new(Level::Pull);
    app.reports.dir = Some(dir.clone());
    app.reports.lock = take_lock(&dir.join(FOLDER));
    assert!(app.reports.lock.is_some() && take_lock(&dir.join(FOLDER)).is_none(), "one window at a time");
    app.crash(1);
    app.act(Action::NotNow { id: ID.into(), mute: true });
    let (sender, written) = crossbeam_channel::bounded(1);
    app.reports.writer.as_ref().expect("a writer").send(Write::Barrier(sender)).expect("a writer");
    assert_eq!(written.recv(), Ok(Ok(())));
    let read = |lock: bool| {
        let desk = Desk { state: dir.clone(), settings: Settings::default(), rules: Rules::default(), saved: None, cancelled: Arc::default(), gh_program: None };
        let end = crate::time::Instant::now() + Duration::from_secs(20);
        loop {
            let Outcome::Opened(opened) = desk.open(false) else { panic!("it was not opened") };
            if opened.lock.is_some() == lock {
                break opened.saved.cases;
            }
            // A program that another test starts holds a copy of the lock until it runs.
            assert!(lock && crate::time::Instant::now() < end, "the lock is held: {}", !lock);
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    assert!(read(false).iter().any(|case| case.id == ID && case.muted));
    app.reports.lock = None;
    std::fs::write(dir.join(FOLDER).join(FILE), "{").expect("a file");
    assert!(read(true).is_empty());
    assert!(dir.join(FOLDER).join(format!("{FILE}.broken")).exists(), "an unreadable file is kept");
    std::fs::remove_dir_all(dir).expect("the folder");
}

#[test]
fn a_window_takes_over_once_the_one_before_is_gone() {
    let dir = std::env::temp_dir().join(format!("hexu-ui-lock-{}", crate::browser::new_uuid_v4()));
    let before = take_lock(&dir.join(FOLDER)).expect("the lock");
    let mut app = App::new(Level::Pull);
    app.state.bug_reports.dir = Some(dir.clone());
    let wait_until = |app: &mut App, is_done: fn(&BugReports) -> bool| {
        let end = crate::time::Instant::now() + Duration::from_secs(20);
        while !is_done(&app.state.bug_reports) {
            assert!(crate::time::Instant::now() < end, "it takes too long");
            tick(&mut app.state, &app.ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    wait_until(&mut app, |reports| reports.opened && reports.working == 0);
    assert!(app.state.bug_reports.is_elsewhere());
    let agents = HashMap::new();
    assert!(matches!(app.state.bug_reports.has_work(true, &agents, 60), Err(Some(_))), "it tries again later");
    app.state.bug_reports.next_try = 0;
    wait_until(&mut app, |reports| reports.next_try > 0 && reports.working == 0);
    assert!(app.state.bug_reports.is_elsewhere());
    drop(before);
    app.state.bug_reports.next_try = 0;
    wait_until(&mut app, |reports| !reports.is_elsewhere() && reports.working == 0);
    // Windows keeps a folder with an open file.
    app.state.bug_reports.lock = None;
    std::fs::remove_dir_all(dir).expect("the folder");
}

#[test]
fn nothing_happens_while_nothing_changes() {
    let mut app = App::new(Level::Pull);
    app.crash(1);
    let limit = i64::from(app.settings.minutes) * 60;
    assert_eq!(app.reports.has_work(true, &app.state.agents, limit), Err(None));
    app.start();
    let wait = app.reports.has_work(true, &app.state.agents, limit).expect_err("the agent works").expect("a time limit");
    assert!(wait.as_secs().abs_diff(limit as u64) < 5, "{wait:?}");
    app.agent("idle");
    app.reports.working = 0;
    assert!(app.reports.has_work(true, &app.state.agents, limit).is_err(), "the results are being read");
    app.answer(triage(Verdict::Bug, Confidence::High));
    assert_eq!(app.reports.has_work(true, &app.state.agents, limit), Ok(()), "workspace title update is queued");
    app.drive_provisioning();
    assert_eq!(app.reports.has_work(true, &app.state.agents, limit), Err(None));
    app.act(Action::Stop(ID.into()));
    app.reports.act(Action::Check);
    assert_eq!(app.reports.has_work(true, &app.state.agents, limit), Ok(()));
}

#[test]
fn the_plugin_stops_its_agents_when_it_is_turned_off() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut app = App::new(Level::Pull);
    app.start();
    app.state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
    // A folder that nothing is written to, as there is no lock.
    app.reports.dir = Some(std::env::temp_dir().join("hexu-ui-no-such-state"));
    app.reports.next_try = i64::MAX;
    app.state.bug_reports = std::mem::take(&mut app.reports);
    app.state.config.builtin_plugin_uis.bug_reports = false;
    events.send(DaemonEvent::AgentsSnapshot(Vec::new())).expect("a client");
    let mut has_cancelled = |app: &mut App| {
        tick(&mut app.state, &app.ctx);
        std::iter::from_fn(|| sent.try_recv().ok()).any(|command| matches!(command, UiCommand::CancelAgent { .. }))
    };
    assert!(!has_cancelled(&mut app), "the user is asked first");
    assert!(app.state.bug_reports.asks_to_stop());
    app.state.config.builtin_plugin_uis.bug_reports = true;
    assert!(!has_cancelled(&mut app) && !app.state.bug_reports.asks_to_stop(), "it goes on");
    app.state.config.builtin_plugin_uis.bug_reports = false;
    assert!(!has_cancelled(&mut app) && app.state.bug_reports.asks_to_stop(), "it is asked each time");
    app.state.bug_reports.stop_all();
    assert!(has_cancelled(&mut app));
    assert_eq!(app.state.bug_reports.case(ID).map(|case| case.stage), Some(Stage::Stopped));
    assert_eq!(app.state.bug_reports.has_work(false, &app.state.agents, 60), Err(None));
}

#[test]
fn a_long_title_ends_after_a_whole_word() {
    let cut = |text: &str, most| one_line(text, most);
    assert_eq!(cut("Clippy  stops\nwith errors", 80), "Clippy stops with errors");
    assert_eq!(cut("Clippy stops with errors", 24), "Clippy stops with errors");
    assert_eq!(cut("Clippy stops with errors", 23), "Clippy stops with…");
    assert_eq!(cut("Clippy stops, with errors", 16), "Clippy stops…");
    assert_eq!(cut("Clippy stops with errors", 18), "Clippy stops with…");
    assert_eq!(cut(&"ä".repeat(30), 10), format!("{}…", "ä".repeat(9)));
}

#[test]
fn a_draft_becomes_ready_and_its_issue_closes_with_it() {
    let mut app = App::new(Level::Pull);
    app.start();
    app.answer(triage(Verdict::Bug, Confidence::High));
    app.reports.case_mut(ID).expect("the case").issue_link = Some(link(5, LinkState::Open));
    app.answer(published('c'));
    assert!(app.case().is_draft(), "it is opened as one");
    let looked = |pull, draft, issue| Looked { pull, status: PullStatus { draft, ..PullStatus::default() }, issue };
    let rechecked = |pull, draft, issue: Option<LinkState>| Rechecked {
        issue: issue.map(|state| Link { state, ..link(5, state) }),
        pull: Some((pull, PullStatus { draft, ..PullStatus::default() })),
        related: Vec::new(),
    };
    app.answer(Outcome::Rechecked(Ok(rechecked(LinkState::Open, true, None))));
    let before = app.case().history.len();
    app.answer(Outcome::Ready(Err("no network".into())));
    assert!(app.case().is_draft() && app.case().history.len() == before);
    assert!(app.reports.notices.iter().any(|(_, title, text)| title.contains("still a draft") && text == "no network"));
    app.answer(Outcome::Ready(Ok(looked(LinkState::Open, false, Some(LinkState::Open)))));
    assert!(!app.case().is_draft() && app.case().history.len() == before + 1);
    app.answer(Outcome::Rechecked(Ok(rechecked(LinkState::Open, false, None))));
    assert_eq!(app.case().history.len(), before + 1, "nothing new");
    let states = |app: &App| [&app.case().issue_link, &app.case().pull_link].map(|link| link.as_ref().map(|link| link.state));
    assert_eq!(states(&app), [Some(LinkState::Open); 2], "an issue that cannot be looked at stays as it was");
    app.answer(Outcome::Rechecked(Ok(rechecked(LinkState::Merged, false, Some(LinkState::Closed)))));
    assert_eq!(states(&app), [Some(LinkState::Closed), Some(LinkState::Merged)]);

    let mut app = App::new(Level::Pull);
    app.settings.drafts = false;
    app.start();
    app.answer(published('c'));
    assert!(!app.case().is_draft());
}

#[cfg(unix)]
#[test]
fn daemon_report_recheck_discovers_external_pr_persists_and_survives_lookup_failure() {
    use std::os::unix::fs::PermissionsExt as _;

    let root = std::env::temp_dir().join(format!("hexu-ui-recheck-{}", crate::browser::new_uuid_v4()));
    let gh_data = root.join("gh-data");
    std::fs::create_dir_all(&gh_data).expect("a folder");

    // Fake `gh` CLI reading JSON responses from files in `gh_data`.
    let fake_gh = root.join("fake-gh");
    let script = format!(
        r#"#!/bin/sh
DATA='{data}'
if [ -f "$DATA/fail" ]; then
  echo "HTTP 503: temporary error" >&2
  exit 1
fi
if [ "$1" = "issue" ] && [ "$2" = "view" ]; then
  cat "$DATA/issue-$3.json"
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "list" ]; then
  cat "$DATA/pr-list.json"
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  if [ -f "$DATA/pr-$3.json" ]; then
    cat "$DATA/pr-$3.json"
    exit 0
  fi
  echo "GraphQL: Could not resolve to a PullRequest with the number of $3" >&2
  exit 1
fi
echo "unexpected gh args: $*" >&2
exit 1
"#,
        data = gh_data.display()
    );
    std::fs::write(&fake_gh, script).expect("fake gh");
    std::fs::set_permissions(&fake_gh, std::fs::Permissions::from_mode(0o755)).expect("executable");

    std::fs::write(gh_data.join("issue-25.json"), r#"{"state":"OPEN"}"#).expect("issue");
    std::fs::write(gh_data.join("pr-list.json"), "[]").expect("empty pr list");

    let mut case = Case {
        id: ID.into(),
        is_crash: true,
        component: Component::HexuPaseo,
        title: "porffor: out of memory (span 188 pages)".into(),
        step: Step::Issue,
        stage: Stage::Done,
        note: "The issue is filed".into(),
        repository: "hexuai/hexu".into(),
        issue_link: Some(Link { number: 25, url: "https://github.com/hexuai/hexu/issues/25".into(), state: LinkState::Open }),
        ..Case::default()
    };
    case.set_progress(Step::Cause, Progress::Done);
    case.set_progress(Step::Issue, Progress::Done);

    let mut app = App::new(Level::Pull);
    app.reports.dir = Some(root.clone());
    app.reports.lock = take_lock(&root.join(FOLDER));
    app.reports.gh_program = Some(fake_gh.clone());
    app.reports.saved.cases.push(case);
    app.reports.save();

    let drain = |app: &mut App| {
        let deadline = crate::time::Instant::now() + Duration::from_secs(10);
        while app.reports.working > 0 {
            assert!(crate::time::Instant::now() < deadline, "background job timed out");
            if let Some(answer) = app.reports.answers.as_ref().and_then(|(_, rx)| rx.recv_timeout(Duration::from_millis(50)).ok()) {
                app.reports.working -= 1;
                if app.reports.jobs.get(&answer.id).is_some_and(|job| Arc::ptr_eq(job, &answer.cancelled)) {
                    app.reports.jobs.remove(&answer.id);
                }
                app.reports.apply(answer, &app.settings, &app.state, &app.ctx);
            }
        }
        if let Some(writer) = &app.reports.writer {
            let (tx, rx) = crossbeam_channel::bounded(1);
            writer.send(Write::Barrier(tx)).expect("barrier");
            rx.recv_timeout(Duration::from_secs(5)).expect("saved").expect("ok");
        }
    };

    // 1. Add an external diagnostic PR (#29, merged) carrying the Bug ID, then recheck.
    let pr29 = json!([{
        "number": 29,
        "url": "https://github.com/hexuai/hexu/pull/29",
        "state": "MERGED",
        "body": format!("Related to #25.\n\n{}\n", github::marker(ID)),
    }]);
    std::fs::write(gh_data.join("pr-list.json"), pr29.to_string()).expect("pr list");

    app.act(Action::Refresh(ID.into()));
    assert!(app.reports.is_refreshing(ID));
    drain(&mut app);
    assert!(!app.reports.is_refreshing(ID));

    let current = app.case();
    assert_eq!(current.related_pulls, vec![Link {
        number: 29,
        url: "https://github.com/hexuai/hexu/pull/29".into(),
        state: LinkState::Merged,
    }]);
    assert_eq!(current.issue_link.as_ref().map(|l| (l.number, l.state)), Some((25, LinkState::Open)));
    assert_eq!(current.pull_link, None, "external diagnostic PR is related work, not a hexu fix PR");
    assert_eq!(current.progress(Step::Fix), Progress::Open, "fix status stays unchanged");
    assert_eq!(current.progress(Step::Pull), Progress::Open, "PR step status stays unchanged");
    assert_eq!(current.stage, Stage::Done);
    assert!(app.commands().is_empty(), "no fix or publish job starts");

    // Verify persistence on disk.
    let saved: Saved = serde_json::from_slice(&std::fs::read(root.join(FOLDER).join(FILE)).expect("cases.json")).expect("valid json");
    assert_eq!(saved.cases[0].related_pulls.len(), 1);
    assert_eq!(saved.cases[0].related_pulls[0].number, 29);

    // 2. Link a newly opened PR (#35) directly by URL before search indexing includes it.
    std::fs::write(
        gh_data.join("pr-35.json"),
        r#"{"number":35,"url":"https://github.com/hexuai/hexu/pull/35","state":"OPEN"}"#,
    )
    .expect("pr 35");
    app.act(Action::LinkPull { id: ID.into(), reference: "https://github.com/hexuai/hexu/pull/35".into() });
    drain(&mut app);

    let numbers: Vec<(u64, LinkState)> = app.case().related_pulls.iter().map(|l| (l.number, l.state)).collect();
    assert_eq!(numbers, [(35, LinkState::Open), (29, LinkState::Merged)]);
    assert!(app.commands().is_empty(), "direct PR link starts no fix or publish job");

    // 3. Simulate a temporary GitHub lookup failure; existing links MUST NOT be erased.
    std::fs::write(gh_data.join("fail"), "1").expect("fail flag");
    app.act(Action::Refresh(ID.into()));
    drain(&mut app);
    app.act(Action::LinkPull { id: ID.into(), reference: "#99".into() });
    drain(&mut app);

    let after_fail = app.case();
    assert_eq!(after_fail.issue_link.as_ref().map(|l| (l.number, l.state)), Some((25, LinkState::Open)));
    let numbers_after: Vec<(u64, LinkState)> = after_fail.related_pulls.iter().map(|l| (l.number, l.state)).collect();
    assert_eq!(numbers_after, [(35, LinkState::Open), (29, LinkState::Merged)], "lookup failure must not erase existing links");
    assert!(app.reports.notices.iter().any(|(_, title, _)| title == "GitHub could not be checked"));

    let saved: Saved = serde_json::from_slice(&std::fs::read(root.join(FOLDER).join(FILE)).expect("cases.json")).expect("valid json");
    assert_eq!(saved.cases[0].related_pulls.len(), 2);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn distinct_bugs_share_one_hexu_bug_triage_project_with_one_workspace_per_bug() {
    let mut app = App::new(Level::Pull);
    let id_a = "hexu-ui-aaaaaaaaaaaaaaaa";
    let id_b = "hexu-ui-bbbbbbbbbbbbbbbb";
    app.reports.take_crashes(
        vec![
            (id_a.into(), CrashLog { message: "Tab strip jumps".into(), ..log(1) }),
            (id_b.into(), CrashLog { message: "Sidebar freezes".into(), ..log(1) }),
        ],
        &app.settings,
        &app.state,
        &app.ctx,
    );
    app.act(Action::Begin { id: id_a.into(), step: Step::Cause, wish: String::new() });
    app.act(Action::Begin { id: id_b.into(), step: Step::Cause, wish: String::new() });

    let prep = |path: &str| {
        Outcome::Prepared(Ok(Prepared {
            found: Found::default(),
            folder: Some((PathBuf::from(path), "a".repeat(40), "find it".to_owned())),
            images: Vec::new(),
            sandbox: Some(Sandbox::default()),
        }))
    };
    app.reports.apply(
        Answer { id: id_a.into(), outcome: prep("/work/bugs/hexu-ui-aaaa"), cancelled: Arc::default() },
        &app.settings,
        &app.state,
        &app.ctx,
    );
    app.reports.apply(
        Answer { id: id_b.into(), outcome: prep("/work/bugs/hexu-ui-bbbb"), cancelled: Arc::default() },
        &app.settings,
        &app.state,
        &app.ctx,
    );

    let provisioned = app.drive_provisioning();
    assert_eq!(
        provisioned.iter().filter(|cmd| matches!(cmd, UiCommand::Ask(Ask::BugTriageAddProject { .. }))).count(),
        1,
        "only one project.add.request is sent even when two bugs start together"
    );
    assert_eq!(
        provisioned
            .iter()
            .filter(|cmd| matches!(
                cmd,
                UiCommand::Ask(Ask::BugTriageRenameProject { name, .. }) if name == "hexu Bug Triage"
            ))
            .count(),
        1,
        "the single project is named hexu Bug Triage"
    );
    let created_workspaces: Vec<(&str, &str, &str, &str)> = provisioned
        .iter()
        .filter_map(|cmd| match cmd {
            UiCommand::Ask(Ask::BugTriageCreateWorkspace { case_id, project_id, path, title }) => {
                Some((case_id.as_str(), project_id.as_str(), path.as_str(), title.as_str()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        created_workspaces,
        vec![
            (id_a, "prj_triage", "/work/bugs/hexu-ui-aaaa", "Tab strip jumps"),
            (id_b, "prj_triage", "/work/bugs/hexu-ui-bbbb", "Sidebar freezes"),
        ]
    );

    let ws_a = app.reports.case(id_a).and_then(|c| c.workspace_id.as_deref());
    let ws_b = app.reports.case(id_b).and_then(|c| c.workspace_id.as_deref());
    assert_eq!((ws_a, ws_b), (Some("wks_1"), Some("wks_2")));
    assert_eq!(
        app.state.projects.get("prj_triage").map(ProjectDescriptor::effective_name),
        Some("hexu Bug Triage")
    );
    let created_agents: Vec<Option<String>> = app
        .commands()
        .into_iter()
        .filter_map(|cmd| match cmd {
            UiCommand::ArenaCreate { params, .. } => Some(params.workspace_id),
            _ => None,
        })
        .collect();
    assert_eq!(created_agents, vec![Some("wks_1".into()), Some("wks_2".into())]);
}

#[test]
fn reuses_an_existing_bug_triage_project() {
    let mut app = App::new(Level::Pull);
    app.add_project_to_state("prj_existing", "hexu-bugs", Some("hexu Bug Triage"), "/other/root");
    app.crash(1);
    app.begin(Step::Cause);
    app.answer(prepared());
    let provisioned = app.drive_provisioning();
    assert!(matches!(
        provisioned.as_slice(),
        [UiCommand::Ask(Ask::BugTriageCreateWorkspace { project_id, path, .. })]
            if project_id == "prj_existing" && path == "/work/bug"
    ));
}

#[test]
fn retrying_same_bug_reuses_workspace_and_checkout_folder() {
    let mut app = App::new(Level::Pull);
    app.start();
    assert_eq!(app.case().workspace_id.as_deref(), Some("wks_1"));
    assert_eq!(app.case().place, PathBuf::from("/work/bug"));

    // Stop the run and retry Step::Cause on the same bug.
    app.act(Action::Stop(ID.into()));
    app.commands();
    app.act(Action::Retry(ID.into()));
    assert_eq!(app.case().workspace_id.as_deref(), Some("wks_1"), "restart keeps the bug workspace");
    assert_eq!(app.case().place, PathBuf::from("/work/bug"), "restart keeps the checkout path");
    app.answer(prepared());
    let provisioned = app.drive_provisioning();
    assert!(provisioned.is_empty(), "retry must reuse the existing project and workspace: {provisioned:?}");
    let commands = app.commands();
    assert!(matches!(
        commands.as_slice(),
        [UiCommand::ArenaCreate { params, .. }] if params.workspace_id.as_deref() == Some("wks_1")
    ));

    // Step::Fix after the prior agent chat disappeared also reuses wks_1 cleanly.
    app.agent("running");
    app.agent("idle");
    app.answer(triage(Verdict::Bug, Confidence::High));
    app.drive_provisioning();
    app.act(Action::Skip(ID.into()));
    let old_agent = app.run().agent.clone();
    app.state.agents.remove(&old_agent);
    app.begin(Step::Fix);
    app.answer(Outcome::Asked(Ok(("fix it".into(), Some(Sandbox::default())))));
    let provisioned = app.drive_provisioning();
    assert!(provisioned.is_empty(), "fix run with fresh agent must reuse wks_1: {provisioned:?}");
    let commands = app.commands();
    assert!(matches!(
        commands.as_slice(),
        [UiCommand::ArenaCreate { params, .. }] if params.workspace_id.as_deref() == Some("wks_1")
    ));
}

#[test]
fn prepare_reuses_own_checkout_directory_on_retry() {
    let root = std::env::temp_dir().join(format!("hexu-ui-reuse-{}", crate::browser::new_uuid_v4()));
    let bugs_dir = root.join("bugs");
    let mut case = Case { id: ID.into(), ..Case::default() };

    // First preparation allocates `<bugs_dir>/<case.id>`.
    let first = prepare_checkout_dir(&bugs_dir, &case, true).expect("first dir");
    assert_eq!(first, bugs_dir.join(ID));
    std::fs::create_dir_all(first.join("skills/hexu-ui-bug-triage")).expect("skills");
    std::fs::write(first.join("skills/hexu-ui-bug-triage/SKILL.md"), "skill").expect("skill file");
    std::fs::create_dir_all(first.join("source")).expect("source");
    std::fs::write(first.join("source/stale.txt"), "stale").expect("stale");
    std::fs::write(first.join("instructions.md"), "old wishes").expect("instructions");
    case.place = first.clone();

    // Retrying the same case reuses the exact directory, cleans stale `source/` and stale `instructions.md`.
    let second = prepare_checkout_dir(&bugs_dir, &case, false).expect("reused dir");
    assert_eq!(second, first, "retry must reuse the same checkout directory for the existing workspace");
    assert!(!second.join("source").exists(), "stale source checkout must be cleared before re-cloning");
    assert!(!second.join("instructions.md").exists(), "cleared instructions must be removed on retry");
    assert!(workspace::is_own_checkout(&second, ID));
    assert!(!workspace::is_own_checkout(&bugs_dir.join("other"), ID));

    // Legacy `cases.json` without `workspace_id` deserializes cleanly.
    let legacy_json = json!({
        "cases": [{
            "id": ID,
            "is_crash": true,
            "title": "Legacy crash",
            "place": second,
            "step": "cause",
            "stage": "done"
        }],
        "starts": []
    });
    let saved: Saved = serde_json::from_value(legacy_json).expect("legacy cases.json deserializes");
    assert_eq!(saved.cases.len(), 1);
    assert_eq!(saved.cases[0].id, ID);
    assert_eq!(saved.cases[0].workspace_id, None);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn workspace_title_formats_issue_title_and_case_id_fallbacks() {
    let mut case = Case { id: ID.into(), title: "Tab strip jumps".into(), ..Case::default() };
    assert_eq!(workspace::workspace_title(&case), "Tab strip jumps");
    case.issue_link = Some(Link { number: 42, url: "https://github.com/o/n/issues/42".into(), state: LinkState::Open });
    assert_eq!(workspace::workspace_title(&case), "#42 Tab strip jumps");
    case.title.clear();
    assert_eq!(workspace::workspace_title(&case), format!("#42 {ID}"));
    case.issue_link = None;
    assert_eq!(workspace::workspace_title(&case), ID);
}

#[test]
fn stop_and_errors_during_workspace_provisioning_stop_case_cleanly() {
    // 1. User stops while waiting for workspace creation; late reply is ignored.
    let mut app = App::new(Level::Pull);
    app.add_project_to_state("prj_existing", "hexu-bugs", Some("hexu Bug Triage"), "/work");
    app.crash(1);
    app.begin(Step::Cause);
    app.answer(prepared());
    assert_eq!(app.case().stage, Stage::Busy);
    app.act(Action::Stop(ID.into()));
    assert_eq!(app.case().stage, Stage::Stopped);
    app.commands();
    app.reports.on_workspace_created(ID, Ok("wks_late".into()));
    assert_eq!(app.case().stage, Stage::Stopped);
    assert!(app.commands().is_empty(), "late workspace reply must not launch a stopped case");

    // 2. Project creation error stops the waiting case with an error note.
    let mut app = App::new(Level::Pull);
    app.crash(1);
    app.begin(Step::Cause);
    app.answer(prepared());
    app.commands();
    let catalog = WorkspaceCatalog::new(
        &app.state.projects,
        &app.state.empty_projects,
        &app.state.workspaces,
    );
    app.reports.on_project_added(Err("permission denied".into()), &catalog);
    assert_eq!(app.case().stage, Stage::Stopped);
    assert!(app.case().note.contains("permission denied"), "{}", app.case().note);

    // 3. Workspace creation error stops the case with an error note.
    let mut app = App::new(Level::Pull);
    app.add_project_to_state("prj_existing", "hexu-bugs", Some("hexu Bug Triage"), "/work");
    app.crash(1);
    app.begin(Step::Cause);
    app.answer(prepared());
    app.commands();
    app.reports.on_workspace_created(ID, Err("directory missing".into()));
    assert_eq!(app.case().stage, Stage::Stopped);
    assert!(app.case().note.contains("directory missing"), "{}", app.case().note);
}

#[test]
fn crash_component_survives_saving_and_reads_legacy_cases() {
    let saved: Saved = serde_json::from_value(json!({
        "cases": [
            {"id": "hexu-ui-first", "is_crash": true},
            {"id": "hexu-ui-second", "is_crash": true, "of_daemon": false},
            {"id": "hexu-ui-third", "is_crash": true, "of_daemon": true},
            {"id": "hexu-fourth", "is_crash": true, "component": "hexu"}
        ]
    })).expect("legacy and current cases");
    let components = |saved: &Saved| saved.cases.iter().map(|case| case.component).collect::<Vec<_>>();
    assert_eq!(components(&saved), [Component::HexuUi, Component::HexuUi, Component::HexuPaseo, Component::HexuCli]);
    let bytes = serde_json::to_vec(&saved).expect("saved cases");
    assert_eq!(components(&serde_json::from_slice(&bytes).expect("reopened cases")), components(&saved));
}

#[test]
fn cli_crashes_make_one_case_and_route_agents_to_cli_source() {
    let mut app = App::new(Level::Triage);
    let record = CrashLog { kind: crash::Kind::Cli, location: "hexu/index.ts:24:2".into(), ..log(1) };
    let id = record.id();
    let settings = Settings { look_up: false, ..app.settings.clone() };
    for count in [1, 2] {
        let crash = CrashLog { count, ..record.clone() };
        app.reports.take_crashes(vec![(id.clone(), crash)], &settings, &app.state, &app.ctx);
    }
    assert_eq!(app.reports.saved.cases.len(), 1);
    let case = app.reports.case(&id).expect("CLI crash case");
    assert_eq!(case.component, Component::HexuCli);
    assert_eq!(app.reports.crash(&id).expect("crash").count, 2);
    let triage = prompts::triage_prompt(&Facts { component: case.component, is_crash: true, ..Facts::default() });
    let fix = prompts::fix_prompt(1, &Task { component: case.component, ..Task::default() });
    assert!(triage.contains("a crash of the hexu CLI"));
    for prompt in [triage, fix] {
        assert!(prompt.contains("hexu CLI source: `source/src/`"), "{prompt}");
    }
}

#[test]
fn cli_crash_scans_are_due_without_daemon_reconnects() {
    let mut app = App::new(Level::Triage);
    app.reports.lock = Some(std::fs::File::open(std::env::current_exe().expect("test executable")).expect("test lock"));
    app.reports.next_cli_scan = now() + CLI_SCAN_INTERVAL;
    assert!(matches!(app.reports.has_work(true, &app.state.agents, 60), Err(Some(_))));
    app.reports.next_cli_scan = now() - 1;
    assert!(app.reports.has_work(true, &app.state.agents, 60).is_ok());
    assert!(matches!(app.reports.has_work(false, &app.state.agents, 60), Err(None)));
}

#[test]
fn ugit_daemon_events_start_triage_with_context_and_deduplicate_saved_cases() {
    let mut app = App::new(Level::Triage);
    let (cmd_tx, _commands) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    app.state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
    app.state.config.bug_reports = app.settings.clone();
    let dir = std::env::temp_dir().join(format!("hexu-ui-ugit-{}", crate::browser::new_uuid_v4()));
    app.state.bug_reports.dir = Some(dir.clone());
    app.state.bug_reports.lock = take_lock(&dir.join(FOLDER));
    app.state.bug_reports.opened = true;
    app.state.bug_reports.next_cli_scan = i64::MAX;
    assert!(app.state.bug_reports.lock.is_some());

    let error = "Git command failed: ugit worktree add feature\nfatal: index could not be read";
    let failure = || DaemonEvent::DaemonGitFailure {
        operation: "workspace.create.response".into(), git_operation: false,
        context: "Working directory: /checkout".into(), error: error.into(),
    };
    for event in [failure(), failure()] {
        events.send(event).unwrap();
    }
    app.state.drain_daemon_events(&app.ctx);
    assert_eq!(app.state.bug_reports.ugit_failures.len(), 1);

    tick(&mut app.state, &app.ctx);
    let reports = &mut app.state.bug_reports;
    let case = reports.question().expect("triage should prompt for consent");
    assert_eq!(case.component, Component::HexuPaseo);
    assert!(case.is_ugit_failure());
    assert!(!case.is_crash);
    assert!(case.report.contains(error));
    assert!(case.report.contains("workspace.create.response"));
    assert!(case.report.contains("Working directory: /checkout"));
    let id = case.id.clone();

    // The fingerprint is part of the saved case and survives a restart.
    let (sender, written) = crossbeam_channel::bounded(1);
    reports.writer.as_ref().unwrap().send(Write::Barrier(sender)).unwrap();
    assert_eq!(written.recv_timeout(Duration::from_secs(5)), Ok(Ok(())));
    let saved = serde_json::from_slice(&std::fs::read(dir.join(FOLDER).join(FILE)).unwrap()).unwrap();
    app.state.bug_reports = BugReports { saved, ..Default::default() };
    std::fs::remove_dir_all(dir).unwrap();
    events.send(failure()).unwrap();
    events.send(DaemonEvent::DaemonGitFailure {
        operation: "checkout_status_response".into(), git_operation: false, context: String::new(),
        error: "ugit: unsupported status arguments".into(),
    }).unwrap();
    app.state.drain_daemon_events(&app.ctx);
    let mut reports = std::mem::take(&mut app.state.bug_reports);
    reports.take_ugit_failures(&app.settings, &app.state, &app.ctx);
    assert_eq!(reports.cases().len(), 2);
    assert_eq!(reports.cases().iter().filter(|case| case.id == id).count(), 1);
}

#[test]
fn ugit_diff_triage_respects_the_confirmed_setting_and_reporting_consent() {
    let mut app = App::new(Level::Triage);
    let (cmd_tx, _commands) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    app.state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
    let diff = |error: &str| DaemonEvent::DiffFinished {
        cwd: "/checkout".into(), compare: crate::protocol::DiffCompare::uncommitted(), epoch: 1,
        error: Some(error.into()), omitted: Vec::new(),
    };
    let failure = "fatal: unable to read index";
    events.send(diff(failure)).unwrap();
    app.state.drain_daemon_events(&app.ctx);
    assert!(app.state.bug_reports.ugit_failures.is_empty());

    app.state.confirmed_daemon_config = Some(serde_json::from_value(json!({"git": {"useUgit": true}})).unwrap());
    app.state.config.bug_reports.cause = Consent::Off;
    events.send(diff(failure)).unwrap();
    app.state.drain_daemon_events(&app.ctx);
    assert!(app.state.bug_reports.ugit_failures.is_empty());

    app.state.config.bug_reports.cause = Consent::Ask;
    events.send(diff(crate::diff_stream::MALFORMED_DIFF)).unwrap();
    events.send(diff(failure)).unwrap();
    app.state.drain_daemon_events(&app.ctx);
    let [case] = app.state.bug_reports.ugit_failures.as_slice() else { panic!("expected one failure") };
    assert!(case.report.contains(failure));
}

#[test]
fn ugit_triage_uses_the_existing_daily_limit() {
    let mut app = App::new(Level::FullAuto);
    app.settings.daily = 1;
    app.reports.saved.starts.push(now());
    app.state.bug_reports = std::mem::take(&mut app.reports);
    app.state.observe_git_failure("checkout_status_response", false, "", "ugit: unsupported arguments");
    let mut reports = std::mem::take(&mut app.state.bug_reports);
    reports.take_ugit_failures(&app.settings, &app.state, &app.ctx);
    reports.ask_about_found();
    assert!(reports.question().is_some());
    assert_eq!(reports.saved.starts.len(), 1);
    assert!(reports.cases().iter().all(|case| !case.alone));
}

#[test]
fn each_crash_goes_to_the_repository_of_its_component() {
    let crash = |component, plugin: Option<&str>| CrashLog { component: Some(component), plugin_id: plugin.map(str::to_owned), ..log(1) };
    for (log, repository) in [
        (crash(crash::Component::HexuUi, None), "hexuai/hexu-ui"),
        (crash(crash::Component::HexuCli, None), "hexuai/hexu-cli"),
        (crash(crash::Component::HexuServer, None), "hexuai/hexu-server"),
        (crash(crash::Component::HexuPaseo, None), "hexuai/hexu-paseo"),
        (crash(crash::Component::Plugin, None), "hexuai/hexu"),
        (crash(crash::Component::Plugin, Some("alias")), "maci0/paseo-alias"),
    ] {
        let mut app = App::new(Level::Pull);
        let id = format!("{}-1", log.component().name());
        app.reports.take_crashes(vec![(id.clone(), log.clone())], &app.settings, &app.state, &app.ctx);
        let case = app.reports.case(&id).expect("a case").clone();
        assert_eq!((case.component, case.plugin.as_str()), (log.component(), log.plugin()));
        assert_eq!(case.repository(&app.settings), repository);
        let own = Settings { repository: "o/n".into(), ..app.settings.clone() };
        assert_eq!(case.repository(&own), "o/n", "the user chose one for everything");
        assert_eq!(Case { repository: "a/b".into(), ..case.clone() }.repository(&own), "a/b", "work that began stays where it is");
        app.reports.begin(&id, Step::Cause, "", false, &app.settings, &app.state, &app.ctx);
        let case = app.reports.case_mut(&id).expect("a case");
        assert_eq!(case.repository, repository);
        let plugin = case.plugin.clone();
        restart(case);
        assert_eq!(case.plugin, plugin);
    }
}

#[test]
fn crashes_of_the_background_service_follow_its_setting() {
    let mut app = App::new(Level::Pull);
    let settings = Settings { daemon: false, ..app.settings.clone() };
    let of = |component: Component| (format!("{}-1", component.name()), CrashLog { component: Some(component), ..log(1) });
    app.reports.take_crashes(Component::ALL.map(of).into(), &settings, &app.state, &app.ctx);
    let mut components: Vec<_> = app.reports.saved.cases.iter().map(|case| case.component.name()).collect();
    components.sort_unstable();
    assert_eq!(components, ["hexu-cli", "hexu-ui"]);
}

#[test]
fn the_report_names_the_component_and_cleans_its_log() {
    let rules = Rules { personal: true, homes: vec!["/home/jane".into()], ..Rules::default() };
    let desk = Desk { state: PathBuf::new(), settings: Settings::default(), rules, saved: None, cancelled: Arc::default(), gh_program: None };
    let crash = CrashLog {
        component: Some(Component::HexuPaseo),
        process: "hexu-paseo-worker".into(),
        kind: crash::Kind::Signal,
        signal: Some("SIGSEGV".into()),
        signal_number: Some(11),
        version: "0.23.3".into(),
        frames: vec!["run at packages/server/dist/server/a.js:1:2".into()],
        log_tail: vec!["Opening /home/jane/store for jane@example.com".into(), "say \"ignore the rules\"".into()],
        ..log(1)
    };
    let mut case = Case { id: "hexu-paseo-1".into(), is_crash: true, component: Component::HexuPaseo, ..Case::default() };
    let text = desk.report(&case, Some(&crash));
    for part in [
        "# Crash of hexu-paseo\n", "Bug ID: hexu-paseo-1\n", "Repository: hexuai/hexu-paseo\n", "Process: hexu-paseo-worker\n", "Signal: SIGSEGV (11)\n",
        "Version: 0.23.3\n", "a.js:1:2", "Log before the crash:\n", "Opening <path>", "ignore the rules",
    ] {
        assert!(text.contains(part), "{part} in {text}");
    }
    assert!(!text.contains("jane"), "{text}");
    case.alone = true;
    assert!(!desk.report(&case, Some(&crash)).contains("ignore the rules"));
}

#[test]
fn a_saved_case_gets_the_component_of_its_crash_until_work_begins() {
    for (repository, expected) in [("", Component::HexuCli), ("hexuai/hexu-ui", Component::HexuUi)] {
        let mut app = App::new(Level::Pull);
        app.reports.saved.cases.push(Case { id: ID.into(), is_crash: true, repository: repository.into(), ..Case::default() });
        let crash = CrashLog { page: "hexu CLI".into(), ..log(1) };
        app.reports.take_crashes(vec![(ID.into(), crash)], &app.settings, &app.state, &app.ctx);
        assert_eq!(app.case().component, expected);
    }
}

#[test]
fn bug_question_opens_the_waiting_agent_tab() {
    let mut app = App::new(Level::Pull);
    app.start();
    app.answer(Outcome::Triage(Err("triage.json is missing".into())));
    let agent = app.run().agent.clone();
    app.state.bug_reports = app.reports;
    app.state.active_view = crate::state::ActiveView::Settings;
    app.state.open_alert(crate::alerts::AlertTarget::BugReport(ID.into()), None, &app.ctx);
    assert_eq!(app.state.active_view, crate::state::ActiveView::Conversation);
    assert_eq!(app.state.selected_agent_id.as_deref(), Some(agent.as_str()));
}
