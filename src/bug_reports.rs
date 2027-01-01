//! Has an agent find the cause of a crash or of a bug that the user reports, and takes the result to
//! an issue and a pull request.
//!
//! A case goes through four steps. Each can wait for the user, go on by itself, or be left out. The
//! agent works in a folder of its own and only writes files. The app checks them, shows them and
//! publishes them, so nothing leaves the computer that was not cleaned and, unless the user turned
//! that off, approved.
//!
//! [`tick`] drives everything from the UI thread. Files, programs and GitHub are for [`Desk`] jobs on
//! threads of their own. What the page wants done goes through [`BugReports::act`].

pub mod github;
pub mod needs;
pub mod prompts;
pub mod sandbox;
pub mod tools;
pub mod workspace;

pub use workspace::{TRIAGE_PROJECT_NAME, WorkspaceCatalog};

mod ugit;

use crate::alerts::AlertTarget;
use crate::ask::Ask;
use crate::client::UiCommand;
use crate::crash::{self, Component, CrashLog};
use crate::protocol::{AgentSnapshot, CreateAgentParams, ProjectDescriptor, ProviderSnapshotEntry, Sandbox, ServerFeatures};
use crate::redact::Rules;
use crate::state::{ActiveView, AgentEntry, AppState, ConnectionState};
use github::{Change, Found, Link, LinkState, Looked, PullStatus, Rechecked, Repository};
use needs::{AgentChoice, Check, Need};
use prompts::{Confidence, Facts, Fix, FollowUp, Task, Triage, Verdict, one_line};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

pub const PLUGIN_ID: &str = "hexu-ui-bug-reports";
pub const TRIAGE_SKILL: &str = include_str!("../skills/hexu-ui-bug-triage/SKILL.md");
pub const FIX_SKILL: &str = include_str!("../skills/hexu-ui-bug-fix/SKILL.md");
const HOME_REPOSITORY: &str = "hexuai/hexu-ui";
/// The folder in the state folder.
const FOLDER: &str = "bug-reports";
const FILE: &str = "cases.json";
/// Starts the ID of a request, so that its answer comes to [`BugReports::on_created`].
const CREATE: &str = "arena-bug-";
const MOST_CASES: usize = 150;
const MOST_EVENTS: usize = 60;
const MOST_TEXT: usize = 8000;
/// How long an agent may take to begin with a message.
const PATIENCE: i64 = 90;
/// The age at which the state of a pull request is asked for again when the page is open.
const STATUS_AGE: i64 = 600;
/// How long a window waits before it tries again to take care of the cases, in seconds. After a crash
/// the old process keeps the lock until the system has written its memory to disk.
const LOCK_RETRY: i64 = 10;
const CLI_SCAN_INTERVAL: i64 = 15;
/// How long the crates for a build may take, for each of the two projects.
const DOWNLOAD: Duration = Duration::from_secs(600);
const STOPPED: &str = "Stopped by you";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    #[default]
    Cause,
    Issue,
    Fix,
    Pull,
}

impl Step {
    pub const ALL: [Self; 4] = [Self::Cause, Self::Issue, Self::Fix, Self::Pull];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Cause => "Find the cause",
            Self::Issue => "File an issue",
            Self::Fix => "Write a fix",
            Self::Pull => "Open a pull request",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Consent {
    Off,
    #[default]
    Ask,
    Automatic,
}

/// How far a case goes, as presets of the four steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Triage,
    Issue,
    Pull,
    FullAuto,
}

impl Level {
    pub const ALL: [(Self, &'static str); 4] =
        [(Self::Triage, "Triage"), (Self::Issue, "Issue"), (Self::Pull, "Pull request"), (Self::FullAuto, "Full auto")];

    const fn steps(self) -> [Consent; 4] {
        use Consent::{Ask, Automatic, Off};
        match self {
            Self::Triage => [Ask, Off, Off, Off],
            Self::Issue => [Ask, Ask, Off, Off],
            Self::Pull => [Ask; 4],
            Self::FullAuto => [Automatic; 4],
        }
    }

    pub const fn summary(self) -> &'static str {
        match self {
            Self::Triage => "An agent finds the cause. Nothing leaves this computer.",
            Self::Issue => "An agent finds the cause, and hexu files an issue. It asks before each step.",
            Self::Pull => "From the cause to an issue, a fix and a pull request. hexu asks before each step.",
            Self::FullAuto => "All steps run without you. hexu asks only when the agent is not sure.",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub cause: Consent,
    pub issue: Consent,
    pub fix: Consent,
    pub pull: Consent,
    pub agent: AgentChoice,
    /// The permissions of the agent. `None` for what [`needs::choose_mode`] picks.
    pub mode: Option<String>,
    /// Whether the agent is kept in a sandbox where that is possible, and begins without the user only
    /// there.
    pub sandbox: bool,
    /// Whether Paseo daemon crashes and ugit failures count too.
    pub daemon: bool,
    pub repository: String,
    /// Where checkouts go. Empty for a folder in the home folder.
    pub folder: String,
    pub drafts: bool,
    /// Whether personal data is taken out of texts. Secrets always are.
    pub remove_personal: bool,
    /// More words to take out, separated by commas or lines.
    pub words: String,
    /// What the user wants the agent to keep in mind.
    pub instructions: String,
    /// Whether commits have the address from the git settings instead of the private one of GitHub.
    pub own_address: bool,
    /// Whether GitHub is asked for the Bug ID before the user is.
    pub look_up: bool,
    /// How many failures are analyzed per day without the user.
    pub daily: u32,
    /// How long an agent may work on a step, in minutes.
    pub minutes: u32,
}

impl Default for Settings {
    fn default() -> Self {
        let [cause, issue, fix, pull] = Level::Pull.steps();
        Self {
            cause,
            issue,
            fix,
            pull,
            agent: AgentChoice::default(),
            mode: None,
            sandbox: true,
            daemon: true,
            repository: HOME_REPOSITORY.into(),
            folder: String::new(),
            drafts: true,
            remove_personal: true,
            words: String::new(),
            instructions: String::new(),
            own_address: false,
            look_up: true,
            daily: 3,
            minutes: 120,
        }
    }
}

impl Settings {
    /// Repairs what a file can hold and the page cannot.
    pub fn clamp(&mut self) {
        if self.cause == Consent::Off {
            self.cause = Consent::Ask;
        }
        if self.fix == Consent::Off {
            self.pull = Consent::Off;
        }
        if matches!(self.repository.as_str(), "maci0/hexu" | "maci0/hexu-ui" | "hexuai/hexu")
            || !github::is_repository_name(&self.repository)
        {
            self.repository = HOME_REPOSITORY.into();
        }
        self.daily = self.daily.clamp(1, 20);
        self.minutes = self.minutes.clamp(10, 600);
        for text in [&mut self.words, &mut self.instructions, &mut self.folder] {
            if text.chars().count() > MOST_TEXT {
                *text = tools::clip(text, MOST_TEXT).to_owned();
            }
        }
    }

    pub const fn consent(&self, step: Step) -> Consent {
        match step {
            Step::Cause => self.cause,
            Step::Issue => self.issue,
            Step::Fix => self.fix,
            Step::Pull => self.pull,
        }
    }

    pub fn set_consent(&mut self, step: Step, consent: Consent) {
        match step {
            Step::Cause => self.cause = consent,
            Step::Issue => self.issue = consent,
            Step::Fix => self.fix = consent,
            Step::Pull => self.pull = consent,
        }
        // A pull request needs a fix.
        if step == Step::Pull && consent != Consent::Off && self.fix == Consent::Off {
            self.fix = Consent::Ask;
        }
        self.clamp();
    }

    /// `None` if the steps match no preset.
    pub fn level(&self) -> Option<Level> {
        let steps = Step::ALL.map(|step| self.consent(step));
        Level::ALL.into_iter().map(|(level, _)| level).find(|level| level.steps() == steps)
    }

    pub fn set_level(&mut self, level: Level) {
        [self.cause, self.issue, self.fix, self.pull] = level.steps();
    }

    /// Whether something can be published that the user has not seen.
    pub fn publishes_alone(&self) -> bool {
        self.issue == Consent::Automatic || self.pull == Consent::Automatic
    }

    pub fn folder(&self) -> PathBuf {
        let home = crate::plugins::real_user_home();
        match self.folder.trim() {
            "" => home.join("hexu-bugs"),
            folder => folder.strip_prefix("~/").map_or_else(|| home.join(folder), |inside| home.join(inside)),
        }
    }

    fn words(&self) -> Vec<String> {
        self.words.split([',', '\n']).map(str::trim).filter(|word| !word.is_empty()).map(str::to_owned).collect()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Nothing was started.
    #[default]
    New,
    /// The app does what comes before or after the work of the agent.
    Busy,
    /// The agent works.
    Working,
    /// The agent ended its turn without results, most likely with a question.
    Answer,
    /// The user decides whether the step begins.
    Ready,
    Stopped,
    Done,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Progress {
    #[default]
    Open,
    Done,
    Skipped,
}

/// A text that is published after the user has seen it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Draft {
    pub title: String,
    pub body: String,
    /// What was taken out of it, such as "2 paths".
    pub removed: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Event {
    pub at: i64,
    pub text: String,
    pub url: String,
}

/// The work of an agent on one step.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Run {
    pub agent: String,
    pub choice: AgentChoice,
    mode: Option<String>,
    /// The agent is kept in a sandbox.
    pub confined: bool,
    sandbox: Option<Sandbox>,
    /// The agent began while nobody was there to answer it.
    alone: bool,
    /// The step that the results are for.
    pub step: Step,
    prompt: String,
    /// The daemon has the agent.
    created: bool,
    /// When the last message went out.
    sent: i64,
    /// The agent began with that message.
    seen: bool,
    pub begun: i64,
    reminded: bool,
    /// The user stopped it, and it may need a moment to notice.
    halted: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Case {
    /// The Bug ID, such as `hexu-ui-0123456789abcdef`.
    pub id: String,
    pub is_crash: bool,
    #[serde(default, alias = "of_daemon", deserialize_with = "case_component")]
    pub component: Component,
    /// The plugin that crashed, if it is known.
    pub plugin: String,
    pub title: String,
    /// What the user wrote.
    pub report: String,
    pub pictures: u32,
    pub created: i64,
    pub updated: i64,
    pub muted: bool,
    /// How often the crash had happened when the user last decided about it.
    asked: u32,
    pub step: Step,
    pub stage: Stage,
    /// Why it stopped, or what the user should know now.
    pub note: String,
    progress: [Progress; 4],
    /// It was started without the user.
    pub alone: bool,
    repository: String,
    attempt: u32,
    /// The attempt that has the diagnosis.
    diagnosis: u32,
    pub place: PathBuf,
    /// The Paseo workspace for this bug inside the "hexu Bug Triage" project.
    pub workspace_id: Option<String>,
    base: String,
    /// The daemon that has the agent.
    daemon: String,
    /// It began again by itself after the app was gone.
    resumed: bool,
    pub run: Option<Run>,
    pub triage: Option<Triage>,
    pub issue: Draft,
    pub fix: Option<Fix>,
    pub pull: Draft,
    pub change: Option<Change>,
    pub issue_link: Option<Link>,
    pub pull_link: Option<Link>,
    /// External or follow-up pull requests associated with this case on GitHub.
    pub related_pulls: Vec<Link>,
    pub status: Option<PullStatus>,
    checked: i64,
    /// The repository and the branch that the pull request is from, and the commit there.
    target: String,
    branch: String,
    pushed: String,
    /// Preserved commit timestamp for idempotent PR publish retries after a push succeeds.
    pull_commit_time: i64,
    pub history: Vec<Event>,
}

fn case_component<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Component, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Component(Component),
        Legacy(bool),
    }
    Ok(match Stored::deserialize(deserializer)? {
        Stored::Component(component) => component,
        Stored::Legacy(true) => Component::HexuPaseo,
        Stored::Legacy(false) => Component::HexuUi,
    })
}

impl Case {
    pub fn is_ugit_failure(&self) -> bool {
        self.id.starts_with(ugit::ID_PREFIX)
    }

    /// Whether the bug is in the background service. Whether an update has reached it is not known here.
    pub const fn is_service(&self) -> bool {
        self.component.is_service()
    }

    pub const fn progress(&self, step: Step) -> Progress {
        self.progress[step as usize]
    }

    /// Whether the user has something to decide or to answer.
    pub const fn waits_for_user(&self) -> bool {
        matches!(self.stage, Stage::Ready | Stage::Answer)
    }

    pub const fn is_under_way(&self) -> bool {
        matches!(self.stage, Stage::Busy | Stage::Working)
    }

    /// The change is for a pull request that is open already.
    /// The pull request is a draft, as far as it is known.
    pub fn is_draft(&self) -> bool {
        self.status.as_ref().is_some_and(|status| status.draft)
    }

    pub const fn is_update(&self) -> bool {
        !self.pushed.is_empty()
    }

    fn note(&mut self, text: impl Into<String>, url: &str) {
        let at = now();
        self.updated = at;
        self.history.push(Event { at, text: text.into(), url: url.to_owned() });
        let old = self.history.len().saturating_sub(MOST_EVENTS);
        self.history.drain(..old);
    }

    fn stop(&mut self, reason: &str) {
        self.stage = Stage::Stopped;
        self.note = one_line(reason, 400);
        self.note(format!("Stopped: {}", self.note), "");
    }

    fn end(&mut self, note: &str) {
        self.stage = Stage::Done;
        self.note = note.to_owned();
        self.updated = now();
    }

    /// Whether the results so far call for `step`.
    fn calls_for(&self, step: Step) -> bool {
        let triage = self.triage.as_ref().filter(|triage| triage.verdict == Verdict::Bug);
        match step {
            Step::Cause => true,
            Step::Issue => triage.is_some(),
            Step::Fix => triage.is_some_and(|triage| triage.fixable),
            Step::Pull => self.has_fix(),
        }
    }

    fn has_fix(&self) -> bool {
        self.change.is_some() && self.fix.as_ref().is_some_and(|fix| fix.fixed)
    }

    /// What is missing before the user can take `step`. A fix can be tried also if the diagnosis does not
    /// call for one.
    pub fn lacks(&self, step: Step) -> Option<Lack> {
        let Some(triage) = self.triage.as_ref() else {
            return (step != Step::Cause).then_some(Lack::Cause);
        };
        match step {
            Step::Cause => None,
            _ if triage.verdict != Verdict::Bug => Some(Lack::Bug),
            Step::Fix if self.place.as_os_str().is_empty() => Some(Lack::Checkout),
            Step::Pull if !self.has_fix() => Some(Lack::Fix),
            _ => None,
        }
    }

    /// Why `step` must not begin without the user, whatever the settings are.
    fn doubt(&self, step: Step) -> Option<String> {
        if step == Step::Cause {
            return None;
        }
        if self.triage.as_ref().is_none_or(|triage| triage.confidence != Confidence::High) {
            return Some("The agent is not sure about the cause, so have a look".into());
        }
        if step != Step::Pull {
            return None;
        }
        let file = self.change.as_ref().and_then(Change::sensitive_file);
        let fix = self.fix.as_ref().and_then(Fix::doubt);
        let is_hard = self.triage.as_ref().is_some_and(|triage| !triage.fixable);
        fix.map(|doubt| format!("{doubt}, so have a look"))
            .or_else(|| file.map(|file| format!("The change touches {file}, which can run on other computers")))
            .or_else(|| self.is_service().then(|| format!("The change is for {}, so have a look", self.component.in_words())))
            .or_else(|| is_hard.then(|| "The diagnosis saw no simple fix, so have a look".to_owned()))
    }

    /// The repository that the work is published to.
    pub fn repository<'a>(&'a self, settings: &'a Settings) -> &'a str {
        if !self.repository.is_empty() {
            &self.repository
        } else if settings.repository != HOME_REPOSITORY {
            // The user chose one place for everything.
            &settings.repository
        } else {
            self.component.repository(&self.plugin)
        }
    }

    /// Merges discovered or explicitly linked pull requests as related work without altering the
    /// issue state, fix progress, or primary pull request.
    fn merge_related(&mut self, pulls: Vec<Link>) {
        let primary = self.pull_link.as_ref().map(|link| link.number);
        for pull in pulls {
            if primary == Some(pull.number) {
                continue;
            }
            if let Some(existing) = self.related_pulls.iter_mut().find(|link| link.number == pull.number) {
                existing.url = pull.url;
                if std::mem::replace(&mut existing.state, pull.state) != pull.state {
                    let what = match pull.state {
                        LinkState::Closed => format!("Related pull request #{} was closed", pull.number),
                        LinkState::Merged => format!("Related pull request #{} was merged", pull.number),
                        LinkState::Open => format!("Related pull request #{} is open again", pull.number),
                    };
                    let url = existing.url.clone();
                    self.note(what, &url);
                }
            } else {
                let text = format!("Related pull request #{}", pull.number);
                let url = pull.url.clone();
                self.related_pulls.push(pull);
                self.note(text, &url);
            }
        }
        self.related_pulls.sort_by_key(|link| (std::cmp::Reverse(github::state_rank(link.state)), std::cmp::Reverse(link.number)));
    }
}

/// Why a step cannot be taken yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lack {
    Cause,
    Bug,
    Checkout,
    Fix,
    /// The crash was a test.
    Test,
}

impl Lack {
    /// In two or three words.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cause => "Needs the cause",
            Self::Bug => "Not needed",
            Self::Checkout => "No checkout",
            Self::Fix => "Needs a fix",
            Self::Test => "Not for a test",
        }
    }

    pub const fn reason(self) -> &'static str {
        match self {
            Self::Cause => "The cause has to be known first",
            Self::Bug => "The diagnosis found no bug here",
            Self::Checkout => "The checkout was deleted. A fix needs a new one, so start over",
            Self::Fix => "A pull request needs a fix first",
            Self::Test => "A test is never published",
        }
    }
}

/// What the page wants done.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Begins with a case, or with the step that waits for the user. The text is for the agent.
    Begin { id: String, step: Step, wish: String },
    /// Begins although there is a pull request already.
    Anyway(String),
    /// Shows what `step` would publish, for the user to decide.
    Review { id: String, step: Step },
    NotNow { id: String, mute: bool },
    Mute { id: String, mute: bool },
    Skip(String),
    Stop(String),
    Retry(String),
    FollowUp { id: String, what: FollowUp, wish: String },
    Refresh(String),
    /// Checks and links an explicit pull request URL or number to a case.
    LinkPull { id: String, reference: String },
    /// Makes a pull request of a draft.
    Ready(String),
    ShowChange(String),
    /// Files what is in the form.
    Report,
    Check,
    TestCrash,
    DeleteCheckout(String),
    Delete(String),
}

/// What the user is writing.
#[derive(Default)]
pub struct Form {
    pub open: bool,
    pub text: String,
    pub pictures: Vec<crate::clipboard::PastedImage>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    cases: Vec<Case>,
    /// When analyses began without the user.
    starts: Vec<i64>,
}

enum Write {
    Save(Saved),
    /// Answers once everything before it is on disk.
    Barrier(crossbeam_channel::Sender<Result<(), String>>),
}

struct Answer {
    id: String,
    outcome: Outcome,
    /// Set if the user stopped the job.
    cancelled: Arc<AtomicBool>,
}

enum Outcome {
    Opened(Box<Opened>),
    /// Another window still has the lock.
    Elsewhere,
    Crashes(Vec<(String, CrashLog)>),
    Checked { checks: Vec<Check>, used: Vec<AgentChoice> },
    Known(Result<Found, String>),
    Prepared(Result<Prepared, String>),
    /// What the agent is told next, and what a new one is started with.
    Asked(Result<(String, Option<Sandbox>), String>),
    Triage(Result<(Triage, Draft), String>),
    Fix(Result<(Fix, Draft, Option<Change>), String>),
    Issue(Result<Link, String>),
    Pull(Result<Published, String>),
    Rechecked(Result<Rechecked, String>),
    LinkedPull(Result<Link, String>),
    Ready(Result<Looked, String>),
    Diff(Result<Vec<String>, String>),
    Deleted(Result<(), String>),
}

struct Opened {
    /// `None` if another window has it.
    lock: Option<std::fs::File>,
    saved: Saved,
    crashes: Vec<(String, CrashLog)>,
    rules: Rules,
    used: Vec<AgentChoice>,
    sandbox: Option<Check>,
}

struct Prepared {
    found: Found,
    /// `None` if there is a pull request already.
    folder: Option<(PathBuf, String, String)>,
    images: Vec<(String, String)>,
    sandbox: Option<Sandbox>,
}

struct Published {
    link: Link,
    target: String,
    branch: String,
    commit: String,
}

struct PendingLaunch {
    images: Vec<(String, String)>,
    is_talk: bool,
    workspace_requested: bool,
}

#[derive(Default)]
pub struct BugReports {
    /// The state folder of the app. `None` in tests and before the start is over.
    pub dir: Option<PathBuf>,
    /// Counts the changes of what is shown.
    pub revision: u64,
    pub form: Form,
    /// The case that the page shows.
    pub open_case: Option<String>,
    saved: Saved,
    crashes: HashMap<String, CrashLog>,
    /// Failures collected while the report store opens or waits for its lock.
    ugit_failures: Vec<Case>,
    checks: Vec<Check>,
    /// Whether this computer can make a sandbox. `None` while that is not known.
    sandbox: Option<Check>,
    used: Vec<AgentChoice>,
    rules: Rules,
    /// Failures that the user is asked about, one after the other.
    questions: VecDeque<String>,
    /// Failures to ask about once GitHub has answered for all of them.
    found: Vec<String>,
    /// The lines of changes that were looked at.
    diffs: HashMap<String, Result<Vec<String>, String>>,
    todo: Vec<Action>,
    lock: Option<std::fs::File>,
    opened: bool,
    /// The plugin was turned off.
    is_off: bool,
    /// The user agreed that turning it off stops the agents.
    may_stop: bool,
    /// The daemon answered, maybe after it was gone, so its log may have a crash.
    look_at_daemon: bool,
    /// When to try for the lock again.
    next_try: i64,
    next_cli_scan: i64,
    listed: bool,
    checking: bool,
    /// Cases whose results are being read.
    reading: HashSet<String>,
    /// Cases whose GitHub state is being rechecked.
    refreshing: HashSet<String>,
    /// Agents that were asked for on this connection.
    requested: HashSet<String>,
    /// Agents whose chat opens once they are there, as the user talks to them.
    talks: HashSet<String>,
    /// Cases that begin again once the daemon has listed its agents.
    resuming: Vec<String>,
    /// Pictures of a form that was filed, until they are on disk.
    pictures: HashMap<String, Vec<Vec<u8>>>,
    /// Cases waiting for the "hexu Bug Triage" project or their per-bug workspace.
    pending_launches: HashMap<String, PendingLaunch>,
    /// Whether a `project.add.request` for the bug triage root folder is in flight.
    project_adding: bool,
    /// Project ID currently being renamed to [`TRIAGE_PROJECT_NAME`].
    project_renaming: Option<String>,
    /// Projects whose rename failed on this connection, so rename is not retried in a loop.
    rename_failed_projects: HashSet<String>,
    jobs: HashMap<String, Arc<AtomicBool>>,
    working: usize,
    answers: Option<(crossbeam_channel::Sender<Answer>, crossbeam_channel::Receiver<Answer>)>,
    writer: Option<crossbeam_channel::Sender<Write>>,
    outbox: Vec<UiCommand>,
    /// What the user is told: the case, the news and what it is about.
    notices: Vec<(String, String, String)>,
    #[cfg(test)]
    gh_program: Option<PathBuf>,
}

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// What a job has at hand.
struct Desk {
    /// The state folder.
    state: PathBuf,
    settings: Settings,
    rules: Rules,
    saved: Option<crossbeam_channel::Receiver<Result<(), String>>>,
    cancelled: Arc<AtomicBool>,
    #[cfg(test)]
    gh_program: Option<PathBuf>,
}

impl Desk {
    fn dir(&self) -> PathBuf {
        self.state.join(FOLDER)
    }

    /// Waits until the state of the case is on disk, so that nothing is done twice after a crash.
    fn begin(&self) -> Result<(), String> {
        let written = self.saved.as_ref().ok_or("The state cannot be saved")?.recv();
        written.unwrap_or_else(|_| Err("The writer has ended".into())).map_err(|error| format!("The state cannot be saved: {error}"))
    }

    fn go_on(&self) -> Result<(), String> {
        if self.cancelled.load(Relaxed) { Err(STOPPED.into()) } else { Ok(()) }
    }

    fn repository(&self, case: &Case) -> Result<Repository, String> {
        #[cfg(test)]
        {
            let mut repository = Repository::new(case.repository(&self.settings), &self.dir())?;
            repository.gh_program = self.gh_program.clone();
            Ok(repository)
        }
        #[cfg(not(test))]
        {
            Repository::new(case.repository(&self.settings), &self.dir())
        }
    }

    /// A text without what is private and what does something on GitHub.
    fn draft(&self, title: &str, body: &str) -> Draft {
        let (title, body) = (self.rules.clean(title), self.rules.clean(&github::harmless(body)));
        let mut all = body.clone();
        for (kind, count) in title.removed {
            *all.removed.entry(kind).or_default() += count;
        }
        Draft { title: one_line(&title.text, 120), body: body.text, removed: all.summary() }
    }

    /// The approved text with what the app adds, in a file. Fails if the text is not clean.
    fn final_text(&self, case: &Case, draft: &Draft, end: &str) -> Result<PathBuf, String> {
        let clean = self.draft(&draft.title, &draft.body);
        if clean.title != draft.title || clean.body.trim() != draft.body.trim() {
            return Err(format!("The text has something private in it{}. It was not published", match clean.removed {
                Some(removed) => format!(": {removed}"),
                None => " or something that acts on GitHub".to_owned(),
            }));
        }
        let text = format!("{}\n\n{end}{}\n", draft.body.trim_end(), github::marker(&case.id));
        let folder = self.dir().join(&case.id);
        crate::session::write_private(&folder, "publish.md", text.as_bytes()).map_err(|error| error.to_string())?;
        Ok(folder.join("publish.md"))
    }

    fn open(&self, is_retry: bool) -> Outcome {
        let dir = self.dir();
        let lock = take_lock(&dir);
        if is_retry && lock.is_none() {
            return Outcome::Elsewhere;
        }
        let names = tools::identity().map(|(name, email)| vec![name, email]).unwrap_or_default();
        let saved = std::fs::read(dir.join(FILE)).ok().and_then(|bytes| {
            let read = serde_json::from_slice(&bytes);
            read.inspect_err(|error| {
                log::warn!("the bug reports cannot be read: {error}");
                // The next save would replace it.
                if lock.is_some() {
                    let _ = std::fs::rename(dir.join(FILE), dir.join(format!("{FILE}.broken")));
                }
            })
            .ok()
        });
        Outcome::Opened(Box::new(Opened {
            lock,
            saved: saved.unwrap_or_default(),
            crashes: crash::load(&self.state),
            rules: Rules::of_this_computer(true, names, Vec::new()),
            used: needs::most_used(&self.state),
            sandbox: self.settings.sandbox.then(needs::check_sandbox),
        }))
    }

    fn look_up(&self, case: &Case) -> Result<Found, String> {
        let revision = if case.component == Component::HexuUi { crash::REVISION } else { "" };
        self.repository(case)?.look_up(&case.id, revision)
    }

    /// Makes the folder that the agent works in.
    fn prepare(&self, case: &Case, log: Option<&CrashLog>, pictures: &[Vec<u8>], anyway: bool) -> Result<Prepared, String> {
        self.begin()?;
        let own = self.dir().join(&case.id);
        let text = |error: std::io::Error| format!("The folder cannot be written: {error}");
        for (at, picture) in pictures.iter().enumerate() {
            crate::session::write_private(&own, &format!("{}.png", at + 1), picture).map_err(text)?;
        }
        let repository = self.repository(case)?;
        let (branch, base) = repository.update()?;
        let known = if case.is_crash && tools::find("gh").is_some() { self.look_up(case) } else { Ok(Found::default()) };
        let words = known_text(&known);
        let found = known.unwrap_or_default();
        if !anyway && found.pull.as_ref().is_some_and(|pull| pull.state == LinkState::Open) {
            return Ok(Prepared { found, folder: None, images: Vec::new(), sandbox: None });
        }
        self.go_on()?;
        let root = self.settings.folder();
        let wishes = self.settings.instructions.trim();
        let place = prepare_checkout_dir(&root, case, !wishes.is_empty()).map_err(text)?;
        struct CleanupDir(Option<PathBuf>);
        impl Drop for CleanupDir {
            fn drop(&mut self) {
                if let Some(path) = self.0.take() {
                    let _ = std::fs::remove_dir_all(path);
                }
            }
        }
        let mut cleanup_place = CleanupDir(Some(place.clone()));
        let write = |name: &str, bytes: &[u8]| {
            let path = place.join(name);
            std::fs::create_dir_all(path.parent().unwrap_or(&place)).and_then(|()| std::fs::write(&path, bytes)).map_err(text)
        };
        write("report.md", self.report(case, log).as_bytes())?;
        write("skills/hexu-ui-bug-triage/SKILL.md", TRIAGE_SKILL.as_bytes())?;
        write("skills/hexu-ui-bug-fix/SKILL.md", FIX_SKILL.as_bytes())?;
        if !wishes.is_empty() {
            write("instructions.md", wishes.as_bytes())?;
        }
        let mut images = Vec::new();
        for at in 1..=case.pictures {
            use base64::Engine as _;
            let Ok(picture) = std::fs::read(own.join(format!("{at}.png"))) else { continue };
            write(&format!("pictures/{at}.png"), &picture)?;
            images.push((base64::engine::general_purpose::STANDARD.encode(&picture), "image/png".to_owned()));
        }
        std::fs::create_dir_all(place.join(prompts::out_folder(case.attempt))).map_err(text)?;
        repository.check_out(&place.join("source"))?;
        let sandbox = self.sandbox(case, &place);
        self.go_on()?;
        cleanup_place.0 = None;
        let facts = Facts {
            repository: repository.name,
            branch,
            base: base.clone(),
            revision: log.map_or(crash::REVISION, |log| &log.revision).to_owned(),
            is_crash: case.is_crash,
            is_ugit_failure: case.is_ugit_failure(),
            pictures: images.len(),
            has_wishes: !wishes.is_empty(),
            alone: case.alone,
            known: words,
            attempt: case.attempt,
            confined: sandbox.is_some(),
            component: case.component,
            process: log.map(|log| log.process.clone()).unwrap_or_default(),
            plugin: case.plugin.clone(),
            version: log.map(|log| log.version.clone()).unwrap_or_default(),
        };
        Ok(Prepared { found, folder: Some((place, base, prompts::triage_prompt(&facts))), images, sandbox })
    }

    /// What a new agent is started with if it is to be kept in a sandbox. It has no network, so what a
    /// build needs is downloaded before. If that fails, the agent finds out and says so.
    fn sandbox(&self, case: &Case, place: &Path) -> Option<Sandbox> {
        let run = case.run.as_ref().filter(|run| run.confined)?;
        let folder = place.join("source");
        if folder.join("Cargo.toml").is_file() && !self.cancelled.load(Relaxed) {
            let fetched = tools::run(tools::cargo().args(["fetch", "--locked", "--quiet"]).current_dir(&folder), DOWNLOAD);
            let _ = fetched.inspect_err(|error| log::info!("the agent has to do without some crates: {error}"));
        }
        Some(sandbox::of(place, run.alone))
    }

    fn report(&self, case: &Case, log: Option<&CrashLog>) -> String {
        let clean = |text: &str| self.rules.clean(text).text;
        match log {
            Some(log) => {
                // Nobody would notice if a quoted text told the agent to do something.
                let log = if case.alone { &log.without_quotes() } else { log };
                format!("# Crash of {}\n\nBug ID: {}\nRepository: {}\n\n{}\n",
                    case.component.name(), case.id, case.repository(&self.settings), github::quoted(&clean(&log.report())))
            }
            None => {
                let title = if case.is_ugit_failure() { "ugit failure reported by the daemon" } else { "Bug that the user reported" };
                format!("# {title}\n\nBug ID: {}\n\n{}\n\n## App\n\n{}\n",
                    case.id,
                    github::quoted(&clean(&case.report)),
                    github::quoted(&clean(&crash::environment()))
                )
            }
        }
    }

    /// Makes the folder for the results of a fix and says what the agent has to do.
    fn ask_for_fix(&self, case: &Case, what: Option<FollowUp>, wish: &str) -> Result<(String, Option<Sandbox>), String> {
        if case.place.as_os_str().is_empty() {
            return Err("The checkout was deleted".into());
        }
        self.begin()?;
        let text = match what {
            Some(FollowUp::Checks) => {
                let head = case.status.as_ref().map_or(case.pushed.as_str(), |status| status.head.as_str());
                Some(self.repository(case)?.failure_text(head)?)
            }
            Some(FollowUp::Review) => {
                let link = case.pull_link.as_ref().ok_or("There is no pull request")?;
                Some(self.repository(case)?.review_text(link.number)?)
            }
            _ => None,
        };
        let failed = |error: std::io::Error| format!("The folder cannot be written: {error}");
        let _ = std::fs::create_dir_all(self.settings.folder());
        std::fs::create_dir(case.place.join(prompts::out_folder(case.attempt))).map_err(failed)?;
        if let Some(text) = text {
            crate::session::write_private(&case.place, "follow-up.md", self.rules.clean(&text).text.as_bytes())
                .map_err(failed)?;
        }
        let (confined, refused) = case.run.as_ref().map_or((false, false), |run| (run.confined, run.alone));
        let task = Task {
            attempt: case.attempt,
            alone: case.alone,
            refused,
            confined,
            component: case.component,
            plugin: &case.plugin,
            repository: case.repository(&self.settings),
            is_hard: case.triage.as_ref().is_some_and(|triage| !triage.fixable),
            wish,
        };
        let prompt = match what {
            Some(what) => prompts::follow_up_prompt(what, &task),
            None => prompts::fix_prompt(case.diagnosis, &task),
        };
        let is_new = case.run.as_ref().is_some_and(|run| !run.created);
        Ok((prompt, if is_new { self.sandbox(case, &case.place) } else { None }))
    }

    fn read_triage(&self, case: &Case) -> Result<(Triage, Draft), String> {
        let (triage, body) = prompts::read_triage(&case.place.join(prompts::out_folder(case.diagnosis)))?;
        let draft = self.draft(&triage.title, &body);
        Ok((triage, draft))
    }

    fn read_fix(&self, case: &Case) -> Result<(Fix, Draft, Option<Change>), String> {
        let (fix, body) = prompts::read_fix(&case.place.join(prompts::out_folder(case.attempt)))?;
        let draft = self.draft(&fix.title, &body);
        if !fix.fixed {
            return Ok((fix, draft, None));
        }
        let parent = if case.is_update() { &case.pushed } else { &case.base };
        let change = self.repository(case)?.snapshot(&case.place.join("source"), parent, &self.rules)?;
        Ok((fix, draft, Some(change)))
    }

    fn file_issue(&self, case: &Case) -> Result<Link, String> {
        self.begin()?;
        let body = self.final_text(case, &case.issue, "")?;
        self.go_on()?;
        self.repository(case)?.file_issue(&case.id, &case.issue.title, &body)
    }

    fn open_pull(&self, case: &Case) -> Result<Published, String> {
        self.begin()?;
        let repository = self.repository(case)?;
        let change = case.change.as_ref().ok_or("There is no change to publish")?;
        let fixes = case.issue_link.as_ref().map(|issue| format!("Fixes #{}\n\n", issue.number)).unwrap_or_default();
        let body = self.final_text(case, &case.pull, &fixes)?;
        let who = github::account(self.settings.own_address)?;
        let summary = case.fix.as_ref().map(|fix| self.draft("", &fix.summary).body).unwrap_or_default();
        let commit_time = if case.pull_commit_time != 0 { case.pull_commit_time } else { case.updated };
        let commit = repository.commit(change, &who, &[&case.pull.title, &summary], commit_time)?;
        let target = if case.target.is_empty() { repository.place_for_branch()? } else { case.target.clone() };
        self.go_on()?;
        let before = Some(case.pushed.as_str()).filter(|commit| !commit.is_empty());
        repository.push(&target, &case.branch, &commit, before)?;
        let link = match &case.pull_link {
            Some(link) if case.is_update() => link.clone(),
            _ => repository.open_pull(&target, &case.branch, &case.pull.title, &body, self.settings.drafts)?,
        };
        Ok(Published { link, target, branch: case.branch.clone(), commit })
    }

    /// Looks at the pull request, and at the issue, which GitHub closes with it.
    fn look(&self, case: &Case, number: u64) -> Result<Looked, String> {
        let repository = self.repository(case)?;
        let (pull, status) = repository.status(number)?;
        let issue = case.issue_link.as_ref().map(|issue| repository.issue_state(issue.number));
        Ok(Looked { pull, status, issue: issue.and_then(Result::ok) })
    }

    /// Rechecks GitHub for the issue, primary pull request, and any pull requests carrying the Bug ID.
    fn recheck(&self, case: &Case) -> Result<Rechecked, String> {
        let repository = self.repository(case)?;
        let pull = match &case.pull_link {
            Some(link) => Some(repository.status(link.number)?),
            None => None,
        };
        let issue = match &case.issue_link {
            Some(link) => Some(Link { state: repository.issue_state(link.number)?, ..link.clone() }),
            None => None,
        };
        let mut related = repository.find_pulls(&case.id)?;
        for known in &case.related_pulls {
            if !related.iter().any(|link| link.number == known.number) {
                let updated = repository.pull(known.number).unwrap_or_else(|_| known.clone());
                related.push(updated);
            }
        }
        Ok(Rechecked { issue, pull, related })
    }

    /// Checks a pull request directly by number so it can be linked without waiting for search indexing.
    fn link_pull(&self, case: &Case, number: u64) -> Result<Link, String> {
        self.repository(case)?.pull(number)
    }

    /// Deletes a folder that this app made, and nothing else.
    fn delete(&self, case: &Case) -> Result<(), String> {
        let is_folder = std::fs::symlink_metadata(&case.place).is_ok_and(|data| data.is_dir());
        if !is_folder {
            return Ok(());
        }
        if !workspace::is_own_checkout(&case.place, &case.id) {
            return Err("The folder does not look like one of hexu, so it stays".into());
        }
        std::fs::remove_dir_all(&case.place).map_err(|error| format!("The checkout cannot be deleted: {error}"))
    }
}

/// Allocates or reuses a bug's checkout directory inside `root`.
fn prepare_checkout_dir(root: &Path, case: &Case, has_instructions: bool) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(root)?;
    let can_reuse = workspace::is_own_checkout(&case.place, &case.id) && case.place.parent() == Some(root);
    if can_reuse {
        let source = case.place.join("source");
        if let Ok(meta) = std::fs::symlink_metadata(&source) {
            if meta.is_dir() {
                std::fs::remove_dir_all(&source)?;
            } else {
                std::fs::remove_file(&source)?;
            }
        }
        if !has_instructions {
            let instructions = case.place.join("instructions.md");
            if instructions.is_file() {
                let _ = std::fs::remove_file(&instructions);
            }
        }
        return Ok(case.place.clone());
    }
    let names = (1..100).map(|at| if at == 1 { case.id.clone() } else { format!("{}-{at}", case.id) });
    let place = names
        .map(|name| root.join(name))
        .find(|place| std::fs::symlink_metadata(place).is_err())
        .ok_or_else(|| std::io::Error::other("There are too many checkouts for this bug"))?;
    std::fs::create_dir(&place)?;
    Ok(place)
}

fn known_text(found: &Result<Found, String>) -> String {
    let state = |link: &Link| match link.state {
        LinkState::Open => "open",
        LinkState::Closed => "closed",
        LinkState::Merged => "merged",
    };
    match found {
        Err(_) => "not checked for this Bug ID.".into(),
        Ok(Found { issue: None, pull: None, .. }) => "no issue or pull request has this Bug ID.".into(),
        Ok(Found { issue, pull, .. }) => {
            let issue = issue.as_ref().map(|link| format!("issue #{} ({})", link.number, state(link)));
            let pull = pull.as_ref().map(|link| format!("pull request #{} ({})", link.number, state(link)));
            let all: Vec<String> = issue.into_iter().chain(pull).collect();
            format!("this Bug ID is in {}.", all.join(" and "))
        }
    }
}

/// Two windows that drive one case would do everything twice. The system frees the lock when the
/// window that holds it ends.
fn take_lock(dir: &Path) -> Option<std::fs::File> {
    let open = || {
        std::fs::create_dir_all(dir)?;
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).truncate(false).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        opts.open(dir.join("lock"))
    };
    let file = open().inspect_err(|error| log::warn!("the bug reports cannot be locked: {error}")).ok()?;
    file.try_lock().ok().map(|()| file)
}

/// Writes the state in the order it changes. Ends with the sender.
fn write_all(dir: &Path, receiver: &crossbeam_channel::Receiver<Write>) {
    let mut last = Ok(());
    while let Ok(write) = receiver.recv() {
        match write {
            Write::Save(saved) => {
                let json = serde_json::to_vec(&saved).map_err(std::io::Error::from);
                last = json.and_then(|json| crate::session::write_private(dir, FILE, &json)).map_err(|error| error.to_string());
                if let Err(error) = &last {
                    log::warn!("the bug reports cannot be saved: {error}");
                }
            }
            Write::Barrier(sender) => {
                let _ = sender.send(last.clone());
            }
        }
    }
}

/// Why no agent can work here, if so.
pub fn obstacle(state: &AppState) -> Option<String> {
    let ConnectionState::Connected(info) = &state.connection else {
        return Some("hexu is not connected to a daemon".into());
    };
    let url = &state.daemon_url;
    let is_local = crate::local_diff::is_local_daemon(url) || url.starts_with("tp3+unix://") || url.starts_with("tp3+shm://");
    let first = |name: &str| name.split('.').next().unwrap_or_default().to_ascii_lowercase();
    let host = crate::redact::host_name();
    // A tunnel leads to another computer although its address is a local one.
    let is_here = info.hostname.is_empty() || host.is_empty() || first(&info.hostname) == first(&host);
    if !is_local || !is_here {
        return Some("The agent has to work on this computer, and this window is connected to another one".into());
    }
    None
}

impl BugReports {
    /// Asks for something. It happens in the next [`tick`].
    pub fn act(&mut self, action: Action) {
        self.todo.push(action);
    }

    pub fn cases(&self) -> &[Case] {
        &self.saved.cases
    }

    pub fn case(&self, id: &str) -> Option<&Case> {
        self.saved.cases.iter().find(|case| case.id == id)
    }

    fn case_mut(&mut self, id: &str) -> Option<&mut Case> {
        self.saved.cases.iter_mut().find(|case| case.id == id)
    }

    pub fn crash(&self, id: &str) -> Option<&CrashLog> {
        self.crashes.get(id)
    }

    pub fn crashes(&self) -> impl Iterator<Item = &CrashLog> {
        self.crashes.values()
    }

    pub fn checks(&self) -> &[Check] {
        &self.checks
    }

    pub const fn is_checking(&self) -> bool {
        self.checking
    }

    pub fn is_refreshing(&self, id: &str) -> bool {
        self.refreshing.contains(id)
    }

    /// Whether another window takes care of the cases.
    pub const fn is_elsewhere(&self) -> bool {
        self.opened && self.lock.is_none() && self.dir.is_some()
    }

    #[cfg(test)]
    pub fn set_diff(&mut self, id: &str, diff: Result<Vec<String>, String>) {
        self.diffs.insert(id.into(), diff);
    }

    pub fn diff(&self, id: &str) -> Option<Result<&[String], &str>> {
        self.diffs.get(id).map(|diff| diff.as_deref().map_err(String::as_str))
    }

    /// The crash that the user is asked about now.
    pub fn question(&self) -> Option<&Case> {
        self.case(self.questions.front().filter(|_| !self.is_off)?)
    }

    /// Whether the plugin was turned off while an agent is at work. Everything waits for the user.
    pub fn asks_to_stop(&self) -> bool {
        self.is_off && !self.may_stop && self.saved.cases.iter().any(Case::is_under_way)
    }

    /// The answer to [`Self::asks_to_stop`]. The next [`tick`] stops the work.
    pub const fn stop_all(&mut self) {
        self.may_stop = true;
    }

    /// What is missing before the user can take `step`.
    pub fn lacks(&self, case: &Case, step: Step) -> Option<Lack> {
        let is_test = step != Step::Cause && self.crashes.get(&case.id).is_some_and(CrashLog::is_test);
        if is_test { Some(Lack::Test) } else { case.lacks(step) }
    }

    /// The steps that the user can take now although nothing goes on by itself. The first one is what
    /// suggests itself, and those that the user skipped come last.
    pub fn next_steps(&self, case: &Case) -> Vec<Step> {
        if !matches!(case.stage, Stage::Done | Stage::Stopped) {
            return Vec::new();
        }
        let is_open = |step: &Step| {
            let is_published = *step == Step::Pull && case.pull_link.is_some();
            case.progress(*step) != Progress::Done && !is_published && self.lacks(case, *step).is_none()
        };
        let mut steps: Vec<Step> = [Step::Pull, Step::Issue, Step::Fix].into_iter().filter(is_open).collect();
        steps.sort_by_key(|step| case.progress(*step) == Progress::Skipped);
        steps
    }

    /// How many cases wait for the user.
    pub fn waiting(&self) -> usize {
        let is_new = |case: &Case| case.stage == Stage::New && !case.muted && self.crashes.get(&case.id).is_some_and(|log| log.count > case.asked);
        self.saved.cases.iter().filter(|case| case.waits_for_user() || is_new(case)).count()
    }

    /// The agent that would do the work now.
    pub fn agent(&self, settings: &Settings, providers: &[ProviderSnapshotEntry]) -> Option<AgentChoice> {
        needs::choose(&settings.agent, &self.used, providers)
    }

    /// The agent that begins without the user. With the sandbox on, that is only one that stays in it.
    pub fn agent_alone(&self, settings: &Settings, providers: &[ProviderSnapshotEntry], features: ServerFeatures) -> Option<AgentChoice> {
        if !settings.sandbox {
            return self.agent(settings, providers);
        }
        let is_confined = |choice: &AgentChoice| self.loose(choice, settings, features).is_none();
        let used: Vec<AgentChoice> = self.used.iter().filter(|choice| is_confined(choice)).cloned().collect();
        needs::choose(&settings.agent, &used, providers).filter(is_confined)
    }

    /// Why `agent` would work without a sandbox, if so.
    pub fn loose(&self, agent: &AgentChoice, settings: &Settings, features: ServerFeatures) -> Option<&'static str> {
        if settings.sandbox { sandbox::problem(&agent.provider, self.sandbox.as_ref(), features) } else { Some("The sandbox is turned off") }
    }

    /// Why hexu-ui asks before an agent begins although a step is set to go on by itself, if so.
    pub fn asks_anyway(&self, settings: &Settings, providers: &[ProviderSnapshotEntry], features: ServerFeatures) -> Option<&'static str> {
        let is_automatic = settings.cause == Consent::Automatic || settings.fix == Consent::Automatic;
        if !is_automatic || self.agent_alone(settings, providers, features).is_some() {
            return None;
        }
        self.loose(&self.agent(settings, providers)?, settings, features)
    }

    /// Whether `agent` belongs to a bug report run managed from the Bug Reports view.
    pub fn owns(&self, agent: &str) -> bool {
        self.saved.cases.iter().filter_map(|case| case.run.as_ref()).any(|run| run.agent == agent)
    }

    /// Whether `agent` is one that works on a bug in a sandbox. What it asks for is for a person to
    /// decide.
    pub fn is_kept_in(&self, agent: &str) -> bool {
        self.saved.cases.iter().filter_map(|case| case.run.as_ref()).any(|run| run.confined && run.agent == agent)
    }

    /// What keeps `step` from beginning, as far as it is known.
    pub fn problem(&self, step: Step, settings: &Settings, state: &AppState) -> Option<String> {
        if self.is_elsewhere() {
            return Some("Another hexu window takes care of the bug reports".into());
        }
        if let Some(check) = self.missing(step) {
            let text = check.text.strip_prefix("Not ").map_or_else(|| check.text.clone(), |rest| format!("not {rest}"));
            return Some(format!("{}: {text}", check.need.label()));
        }
        if matches!(step, Step::Issue | Step::Pull) {
            return None;
        }
        obstacle(state).or_else(|| {
            let is_chosen = self.agent(settings, &state.providers).is_some();
            (!is_chosen).then(|| "Choose an agent in the settings first".to_owned())
        })
    }

    fn missing(&self, step: Step) -> Option<&Check> {
        self.checks.iter().find(|check| !check.met && check.need.is_needed_for(step))
    }

    /// Whether the user can solve [`Self::problem`] in the settings of the plugin.
    pub fn is_solved_in_settings(&self, step: Step, settings: &Settings, state: &AppState) -> bool {
        let is_there = self.missing(step).is_some() || obstacle(state).is_none();
        is_there && !self.is_elsewhere() && self.problem(step, settings, state).is_some()
    }

    /// The report of a crash as the agent gets it.
    pub fn clean_report(&self, id: &str, settings: &Settings) -> String {
        let text = self.crashes.get(id).map(CrashLog::report).unwrap_or_default();
        let repository = self.case(id).map(|case| case.repository(settings)).unwrap_or_default();
        format!("Bug ID: {id}\nRepository: {repository}\n{}", self.rules_for(settings).clean(&text).text)
    }

    /// Changes the text of a draft that waits for the user. It is saved once the user is `done`.
    pub fn edit(&mut self, id: &str, step: Step, title: &str, body: &str, done: bool) {
        let Some(case) = self.case_mut(id).filter(|case| case.stage != Stage::Busy) else { return };
        let draft = if step == Step::Issue { &mut case.issue } else { &mut case.pull };
        if draft.title != title || draft.body != body {
            title.clone_into(&mut draft.title);
            body.clone_into(&mut draft.body);
            self.touch();
        }
        if done {
            self.save();
        }
    }

    fn rules_for(&self, settings: &Settings) -> Rules {
        Rules { personal: settings.remove_personal, words: settings.words(), ..self.rules.clone() }
    }

    fn touch(&mut self) {
        self.revision += 1;
    }

    fn save(&mut self) {
        self.touch();
        let (Some(dir), true) = (&self.dir, self.lock.is_some()) else { return };
        let writer = self.writer.get_or_insert_with(|| {
            let (sender, receiver) = crossbeam_channel::unbounded();
            let dir = dir.join(FOLDER);
            let spawned = std::thread::Builder::new().name("hexu-ui-bug-writer".into()).spawn(move || write_all(&dir, &receiver));
            if let Err(error) = spawned {
                log::warn!("the bug reports cannot be saved: {error}");
            }
            sender
        });
        let _ = writer.send(Write::Save(self.saved.clone()));
    }

    /// Does `work` on a thread of its own.
    fn job(&mut self, id: &str, settings: &Settings, ctx: &egui::Context, work: impl FnOnce(&Desk) -> Outcome + Send + 'static) {
        let Some(state) = self.dir.clone() else { return };
        let saved = self.writer.as_ref().map(|writer| {
            let (sender, receiver) = crossbeam_channel::bounded(1);
            let _ = writer.send(Write::Barrier(sender));
            receiver
        });
        let cancelled = Arc::new(AtomicBool::new(false));
        self.jobs.insert(id.to_owned(), Arc::clone(&cancelled));
        let desk = Desk {
            state,
            settings: settings.clone(),
            rules: self.rules_for(settings),
            saved,
            cancelled,
            #[cfg(test)]
            gh_program: self.gh_program.clone(),
        };
        let sender = self.answers.get_or_insert_with(crossbeam_channel::unbounded).0.clone();
        let (id, ctx) = (id.to_owned(), ctx.clone());
        let spawned = std::thread::Builder::new().name("hexu-ui-bug-report".into()).spawn(move || {
            let outcome = work(&desk);
            let _ = sender.send(Answer { id, outcome, cancelled: desk.cancelled });
            ctx.request_repaint();
        });
        match spawned {
            Ok(_) => self.working += 1,
            Err(error) => log::warn!("no thread for a bug report: {error}"),
        }
    }

    pub fn on_listed(&mut self) {
        self.listed = true;
        self.look_at_daemon = true;
        self.requested.clear();
    }

    pub fn disconnected(&mut self) {
        self.listed = false;
        self.project_adding = false;
        self.project_renaming = None;
        self.rename_failed_projects.clear();
    }

    pub fn on_created(&mut self, request: &str, agent: Option<&str>, error: Option<String>) {
        let Some(key) = request.strip_prefix(CREATE) else { return };
        let is_it = |case: &&mut Case| case.run.as_ref().is_some_and(|run| run.agent == key);
        let Some(case) = self.saved.cases.iter_mut().find(is_it) else { return };
        match (agent, error) {
            (Some(_), _) => {
                if let Some(run) = &mut case.run {
                    run.created = true;
                }
            }
            (None, error) => case.stop(&error.unwrap_or_else(|| "The daemon did not start the agent".into())),
        }
        self.save();
    }

    /// Stops everything, for when the plugin is turned off.
    fn halt(&mut self) {
        self.questions.clear();
        self.found.clear();
        self.todo.clear();
        let ids: Vec<String> = self.saved.cases.iter().filter(|case| case.is_under_way()).map(|case| case.id.clone()).collect();
        for id in ids {
            self.stop(&id, "Bug reports were turned off");
        }
    }

    fn stop(&mut self, id: &str, reason: &str) {
        if let Some(job) = self.jobs.get(id) {
            job.store(true, Relaxed);
        }
        let cancelled_launch = self.pending_launches.remove(id).is_some();
        let Some(case) = self.case_mut(id).filter(|case| case.is_under_way()) else { return };
        // A job that is at work says itself how it ended, as it may have published something.
        if case.stage == Stage::Working {
            case.stop(reason);
            if let Some(run) = &mut case.run {
                run.halted = true;
                let agent = run.agent.clone();
                self.outbox.push(UiCommand::CancelAgent { agent_id: agent });
            }
        } else if cancelled_launch {
            case.stop(reason);
        }
        self.save();
    }

    /// Takes crash logs, and finds out about those that the user has not decided on.
    fn take_crashes(&mut self, logs: Vec<(String, CrashLog)>, settings: &Settings, state: &AppState, ctx: &egui::Context) {
        self.crashes = logs.into_iter().collect();
        let mut fresh = Vec::new();
        let mut known: Vec<(&String, &CrashLog)> = self.crashes.iter().collect();
        known.sort_by_key(|(_, log)| std::cmp::Reverse(log.last()));
        for (id, log) in known {
            let case = self.saved.cases.iter_mut().find(|case| case.id == *id);
            let case = if let Some(case) = case { case } else {
                if log.component().is_service() && !settings.daemon {
                    continue;
                }
                let case = Case {
                    id: id.clone(), is_crash: true, component: log.component(), plugin: log.plugin().to_owned(), title: log.title(),
                    created: log.last(), updated: log.last(), ..Case::default()
                };
                self.saved.cases.push(case);
                self.saved.cases.last_mut().expect("the case that was just added")
            };
            // Older versions took crashes of the CLI for those of the app.
            if case.repository.is_empty() {
                case.component = log.component();
                log.plugin().clone_into(&mut case.plugin);
            }
            let is_settled = match case.pull_link.as_ref().map(|link| link.state) {
                Some(LinkState::Open) => true,
                Some(_) => case.stage != Stage::Done,
                None => case.stage != Stage::New,
            };
            if case.muted || is_settled || log.count <= case.asked {
                continue;
            }
            fresh.push((id.clone(), log.is_test()));
        }
        self.trim();
        self.save();
        for (id, is_test) in fresh {
            if self.questions.contains(&id) || self.found.contains(&id) || self.jobs.contains_key(&id) {
                continue;
            }
            let Some(case) = self.case(&id).cloned() else { continue };
            if is_test {
                self.found.push(id);
            } else if settings.look_up {
                self.job(&id, settings, ctx, move |desk| Outcome::Known(desk.look_up(&case)));
            } else {
                self.on_known(&id, Ok(Found::default()), settings, state, ctx);
            }
        }
    }

    /// Forgets the oldest cases that are over.
    fn trim(&mut self) {
        while self.saved.cases.len() > MOST_CASES {
            // A crash that is still in the logs would come back as a new one.
            let is_over = |case: &Case| matches!(case.stage, Stage::Done | Stage::New) && !self.crashes.contains_key(&case.id);
            let over = self.saved.cases.iter().enumerate().filter(|(_, case)| is_over(case));
            let Some((at, _)) = over.min_by_key(|(_, case)| case.updated) else { break };
            self.saved.cases.remove(at);
        }
    }

    /// Decides whether to ask the user after checking what GitHub has.
    fn on_known(&mut self, id: &str, found: Result<Found, String>, settings: &Settings, state: &AppState, ctx: &egui::Context) {
        let count = self.crashes.get(id).map_or(0, |log| log.count);
        let Some(case) = self.case_mut(id) else { return };
        let count = count.max(u32::from(case.is_ugit_failure()));
        if case.muted {
            return;
        }
        // Without an answer from GitHub the user is asked. The agent looks again.
        let found = found.unwrap_or_default();
        link_found(case, &found);
        let ended = match (&found.pull, found.has_fix) {
            (Some(pull), _) if pull.state == LinkState::Open => Some("A pull request for this report is open"),
            (Some(pull), _) if pull.state == LinkState::Merged && case.is_ugit_failure() => {
                case.note = "A pull request for this failure was merged. Check for newer versions of the daemon and ugit".into();
                None
            }
            // Whether the background service has the change is not known.
            (Some(pull), _) if pull.state == LinkState::Merged && case.is_service() => {
                case.note = format!("A pull request for this crash was merged, so an update of {} may help", case.component.in_words());
                None
            }
            (Some(pull), _) if pull.state == LinkState::Merged && case.component == Component::HexuCli => {
                Some("A pull request for this crash was merged. Check for a newer hexu version")
            }
            (Some(pull), Some(false) | None) if pull.state == LinkState::Merged => {
                Some("This crash is fixed in a newer version. Update hexu to get it")
            }
            _ => None,
        };
        if let Some(note) = ended {
            case.asked = count;
            case.end(note);
            return self.save();
        }
        if found.has_fix == Some(true) && !case.is_service() {
            case.note = "It was fixed before and is back".into();
        }
        if case.stage == Stage::Done {
            restart(case);
        }
        self.save();
        let day = now() - 86400;
        let today = self.saved.starts.iter().filter(|at| **at > day).count();
        let may_start = settings.cause == Consent::Automatic && today < settings.daily as usize;
        let has_agent = self.agent_alone(settings, &state.providers, state.features()).is_some();
        if may_start && has_agent && self.problem(Step::Cause, settings, state).is_none() {
            self.saved.starts.retain(|at| *at > day);
            self.saved.starts.push(now());
            if let Some(case) = self.case_mut(id) {
                case.alone = true;
                case.asked = count;
            }
            self.begin(id, Step::Cause, "", false, settings, state, ctx);
        } else {
            self.found.push(id.to_owned());
        }
    }

    /// Asks about the failures that were looked up, newest first.
    fn ask_about_found(&mut self) {
        let is_new = |id: &String| self.case(id).is_some_and(|case| case.stage == Stage::New && !case.muted);
        if self.found.is_empty() || self.jobs.keys().any(is_new) {
            return;
        }
        let mut found = self.found.clone();
        found.retain(is_new);
        found.sort_by_key(|id| std::cmp::Reverse(
            self.crashes.get(id).map(CrashLog::last).or_else(|| self.case(id).map(|case| case.updated)),
        ));
        self.found.clear();
        self.questions.extend(found);
        self.touch();
    }

    /// Begins `step`. The reason why it cannot is kept in the case.
    #[expect(clippy::too_many_arguments, reason = "all of it comes from the tick")]
    fn begin(&mut self, id: &str, step: Step, wish: &str, anyway: bool, settings: &Settings, state: &AppState, ctx: &egui::Context) {
        let features = state.features();
        let is_alone = self.case(id).is_some_and(|case| case.alone);
        let agent = if is_alone { self.agent_alone(settings, &state.providers, features) } else { self.agent(settings, &state.providers) };
        let confined = agent.as_ref().is_some_and(|agent| self.loose(agent, settings, features).is_none());
        let problem = self.problem(step, settings, state).or_else(|| {
            let is_missing = agent.is_none() && matches!(step, Step::Cause | Step::Fix);
            is_missing.then(|| "No agent can begin without you, as none can be kept in a sandbox".to_owned())
        });
        let log = self.crashes.get(id).cloned();
        let pictures = self.pictures.remove(id).unwrap_or_default();
        let Some(case) = self.saved.cases.iter_mut().find(|case| case.id == id) else { return };
        if case.is_under_way() {
            return;
        }
        if step == Step::Cause && case.stage != Stage::New {
            restart(case);
        }
        if let Some(log) = &log {
            case.asked = log.count;
        }
        case.step = step;
        if let Some(problem) = problem {
            // The pictures are only in memory so far.
            if !pictures.is_empty() {
                self.pictures.insert(id.to_owned(), pictures);
            }
            case.stop(&problem);
            return self.save();
        }
        case.stage = Stage::Busy;
        case.note.clear();
        case.updated = now();
        case.progress[step as usize] = Progress::Open;
        if case.repository.is_empty() {
            case.repository = case.repository(settings).to_owned();
        }
        match step {
            Step::Cause => {
                case.attempt += 1;
                case.diagnosis = case.attempt;
                case.run = Some(new_run(Step::Cause, agent.unwrap_or_default(), confined, settings, state, case.alone));
                case.note("Looking for the cause", "");
                let case = case.clone();
                self.save();
                self.job(id, settings, ctx, move |desk| Outcome::Prepared(desk.prepare(&case, log.as_ref(), &pictures, anyway)));
            }
            Step::Fix => self.begin_fix(id, None, wish, agent, settings, state, ctx),
            Step::Issue => {
                let case = case.clone();
                self.save();
                self.job(id, settings, ctx, move |desk| Outcome::Issue(desk.file_issue(&case)));
            }
            Step::Pull => {
                if case.branch.is_empty() {
                    case.branch = format!("fix-{}-{}", case.id, case.attempt);
                }
                if case.pull_commit_time == 0 {
                    case.pull_commit_time = case.updated;
                }
                let case = case.clone();
                self.save();
                self.job(id, settings, ctx, move |desk| Outcome::Pull(desk.open_pull(&case)));
            }
        }
    }

    #[expect(clippy::too_many_arguments, reason = "all of it comes from the tick")]
    fn begin_fix(
        &mut self,
        id: &str,
        what: Option<FollowUp>,
        wish: &str,
        agent: Option<AgentChoice>,
        settings: &Settings,
        state: &AppState,
        ctx: &egui::Context,
    ) {
        let confined = agent.as_ref().is_some_and(|agent| self.loose(agent, settings, state.features()).is_none());
        let Some(case) = self.saved.cases.iter_mut().find(|case| case.id == id) else { return };
        case.step = Step::Fix;
        case.stage = Stage::Busy;
        case.note.clear();
        case.attempt += 1;
        // The agent that found the cause goes on, as long as its chat is there.
        let known = case.run.take().filter(|run| state.agents.contains_key(&run.agent));
        let fresh = new_run(Step::Fix, agent.unwrap_or_default(), confined, settings, state, case.alone);
        case.run = Some(match known {
            Some(run) => {
                let Run { agent, choice, mode, confined, sandbox, alone, .. } = run;
                Run { agent, choice, mode, confined, sandbox, alone, created: true, ..fresh }
            }
            None => fresh,
        });
        case.note(if what.is_some() { "Going on with the fix" } else { "Writing a fix" }, "");
        let (case, wish) = (case.clone(), wish.to_owned());
        self.save();
        self.job(id, settings, ctx, move |desk| Outcome::Asked(desk.ask_for_fix(&case, what, &wish)));
    }

    /// Goes to the step after `done`.
    fn go_on(&mut self, id: &str, done: Step, settings: &Settings, state: &AppState, ctx: &egui::Context) {
        let is_test = self.crashes.get(id).is_some_and(CrashLog::is_test);
        let Some(case) = self.case_mut(id) else { return };
        case.progress[done as usize] = Progress::Done;
        case.resumed = false;
        let is_next = |step: &Step| {
            *step > done && settings.consent(*step) != Consent::Off && case.progress(*step) == Progress::Open && case.calls_for(*step)
        };
        let next = Step::ALL.into_iter().find(is_next).filter(|_| !is_test);
        let Some(next) = next else {
            let verdict = case.triage.as_ref().map_or(Verdict::Unclear, |triage| triage.verdict);
            let note = match (done, verdict) {
                _ if is_test => "The test went well. A test is never published",
                (Step::Pull, _) if case.is_draft() => "The pull request is open as a draft",
                (Step::Pull, _) => "The pull request is open",
                (Step::Cause, Verdict::Bug) => "The cause is known",
                (Step::Cause, verdict) => verdict.label(case.component),
                (Step::Issue, _) => "The issue is filed",
                (Step::Fix, _) => "The fix is in the checkout",
            };
            case.end(note);
            let title = case.title.clone();
            self.notices.push((id.to_owned(), note.to_owned(), title));
            return self.save();
        };
        case.step = next;
        case.stage = Stage::Ready;
        case.updated = now();
        let is_automatic = settings.consent(next) == Consent::Automatic;
        let is_loose = settings.sandbox && !case.run.as_ref().is_some_and(|run| run.confined);
        let held = if !is_automatic || next != Step::Fix {
            None
        } else if case.is_service() {
            Some("The crash is in the background service, so the agent goes on only when you say so")
        } else {
            is_loose.then_some("The agent is not in a sandbox, so it goes on only when you say so")
        };
        let doubt = case.doubt(next).or_else(|| held.map(str::to_owned));
        case.note = doubt.clone().unwrap_or_default();
        if is_automatic && doubt.is_none() {
            return self.begin(id, next, "", false, settings, state, ctx);
        }
        let title = case.title.clone();
        let ask = match next {
            Step::Issue => "The issue is ready for you",
            Step::Fix => "The fix can begin",
            _ => "The pull request is ready for you",
        };
        self.notices.push((id.to_owned(), ask.to_owned(), title));
        self.save();
    }

    fn apply(&mut self, answer: Answer, settings: &Settings, state: &AppState, ctx: &egui::Context) {
        let Answer { id, outcome, cancelled } = answer;
        let is_cancelled = cancelled.load(Relaxed);
        if !matches!(outcome, Outcome::Elsewhere) {
            self.touch();
        }
        let failed = |this: &mut Self, error: &str| {
            let text = this.rules_for(settings).clean(error).text;
            if let Some(case) = this.case_mut(&id) {
                case.stop(&text);
                let title = case.title.clone();
                this.notices.push((id.clone(), "A bug report stopped".to_owned(), title));
            }
            this.save();
        };
        match outcome {
            Outcome::Opened(opened) => {
                let Opened { lock, saved, crashes, rules, used, sandbox } = *opened;
                (self.lock, self.saved, self.rules, self.used, self.sandbox) = (lock, saved, rules, used, sandbox);
                self.opened = true;
                self.next_try = now() + LOCK_RETRY;
                self.next_cli_scan = now() + CLI_SCAN_INTERVAL;
                if self.lock.is_some() {
                    self.resume();
                    self.take_crashes(crashes, settings, state, ctx);
                    if settings.daemon && settings.cause != Consent::Off {
                        self.found.extend(self.saved.cases.iter().filter(|case| {
                            case.is_ugit_failure() && case.stage == Stage::New && !case.muted && case.asked == 0
                        }).map(|case| case.id.clone()));
                    }
                } else {
                    self.crashes = crashes.into_iter().collect();
                }
            }
            Outcome::Elsewhere => self.next_try = now() + LOCK_RETRY,
            Outcome::Crashes(logs) => {
                let changed = logs.len() != self.crashes.len()
                    || logs.iter().any(|(id, log)| self.crashes.get(id) != Some(log));
                if self.lock.is_some() && changed {
                    self.take_crashes(logs, settings, state, ctx);
                }
            }
            Outcome::Checked { checks, used } => {
                if let Some(sandbox) = checks.iter().find(|check| check.need == Need::Sandbox) {
                    self.sandbox = Some(sandbox.clone());
                }
                (self.checks, self.used, self.checking) = (checks, used, false);
            }
            Outcome::Known(found) => self.on_known(&id, found, settings, state, ctx),
            Outcome::Prepared(Ok(_)) | Outcome::Asked(Ok(_)) if is_cancelled => failed(self, STOPPED),
            Outcome::Prepared(Err(error)) | Outcome::Asked(Err(error)) | Outcome::Issue(Err(error)) | Outcome::Pull(Err(error)) => {
                failed(self, &error);
            }
            Outcome::Prepared(Ok(prepared)) => {
                let Some(case) = self.case_mut(&id) else { return };
                link_found(case, &prepared.found);
                let Some((place, base, prompt)) = prepared.folder else {
                    case.end("A pull request for this crash is open");
                    return self.save();
                };
                (case.place, case.base) = (place, base);
                server(state).clone_into(&mut case.daemon);
                self.ask_agent(&id, prompt, prepared.images, prepared.sandbox, settings, state);
            }
            Outcome::Asked(Ok((prompt, sandbox))) => self.ask_agent(&id, prompt, Vec::new(), sandbox, settings, state),
            Outcome::Triage(_) | Outcome::Fix(_) if self.case(&id).is_none_or(|case| case.stage != Stage::Working) => {
                self.reading.remove(&id);
            }
            Outcome::Triage(read) => {
                self.reading.remove(&id);
                match read {
                    Ok((triage, draft)) => {
                        let Some(case) = self.case_mut(&id) else { return };
                        case.title.clone_from(&draft.title);
                        let how = triage.confidence.label().to_lowercase();
                        case.note(format!("{}: {} ({how})", triage.verdict.label(case.component), triage.title), "");
                        (case.triage, case.issue) = (Some(triage), draft);
                        self.sync_workspace_title(&id, state);
                        self.go_on(&id, Step::Cause, settings, state, ctx);
                    }
                    Err(error) => self.no_results(&id, &error),
                }
            }
            Outcome::Fix(read) => {
                self.reading.remove(&id);
                self.diffs.remove(&id);
                match read {
                    Ok((fix, draft, change)) => {
                        let Some(case) = self.case_mut(&id) else { return };
                        let is_fixed = fix.fixed;
                        let summary = fix.summary.clone();
                        (case.fix, case.pull, case.change) = (Some(fix), draft, change);
                        case.pull_commit_time = 0;
                        if !is_fixed {
                            return failed(self, &format!("No fix: {summary}"));
                        }
                        case.note("The fix is written", "");
                        if case.is_update() {
                            case.progress[Step::Pull as usize] = Progress::Open;
                        }
                        self.go_on(&id, Step::Fix, settings, state, ctx);
                    }
                    Err(error) => self.no_results(&id, &error),
                }
            }
            Outcome::Issue(Ok(link)) => {
                let Some(case) = self.case_mut(&id) else { return };
                case.note(format!("Filed issue #{}", link.number), &link.url);
                case.issue_link = Some(link);
                self.sync_workspace_title(&id, state);
                if is_cancelled {
                    let Some(case) = self.case_mut(&id) else { return };
                    case.progress[Step::Issue as usize] = Progress::Done;
                    return failed(self, STOPPED);
                }
                self.go_on(&id, Step::Issue, settings, state, ctx);
            }
            Outcome::Pull(Ok(published)) => {
                let Some(case) = self.case_mut(&id) else { return };
                let Published { link, target, branch, commit } = published;
                let what = if case.is_update() { "Updated" } else { "Opened" };
                case.note(format!("{what} pull request #{}", link.number), &link.url);
                let is_draft = if case.is_update() { case.is_draft() } else { settings.drafts };
                case.status = is_draft.then(|| PullStatus { draft: true, ..PullStatus::default() });
                (case.target, case.branch, case.pushed) = (target, branch, commit);
                case.pull_commit_time = 0;
                (case.pull_link, case.checked) = (Some(link), 0);
                self.go_on(&id, Step::Pull, settings, state, ctx);
            }
            Outcome::Ready(Err(error)) => self.notices.push((id, "The pull request is still a draft".into(), error)),
            Outcome::Ready(Ok(Looked { pull, status, issue })) => {
                let Some(case) = self.case_mut(&id) else { return };
                case.checked = now();
                if let (Some(link), Some(state)) = (&mut case.issue_link, issue) {
                    link.state = state;
                }
                update_pull_status(case, pull, status);
                self.save();
            }
            Outcome::Rechecked(result) => {
                self.refreshing.remove(&id);
                match result {
                    Ok(Rechecked { issue, pull, related }) => {
                        let Some(case) = self.case_mut(&id) else { return };
                        case.checked = now();
                        if let (Some(link), Some(updated)) = (&mut case.issue_link, issue) {
                            link.state = updated.state;
                        }
                        if let Some((pull, status)) = pull {
                            update_pull_status(case, pull, status);
                        }
                        case.merge_related(related);
                        self.save();
                    }
                    Err(error) => {
                        log::info!("GitHub could not be checked: {error}");
                        self.notices.push((id, "GitHub could not be checked".into(), error));
                    }
                }
            }
            Outcome::LinkedPull(result) => {
                self.refreshing.remove(&id);
                match result {
                    Ok(link) => {
                        let Some(case) = self.case_mut(&id) else { return };
                        case.checked = now();
                        if let Some(primary) = &mut case.pull_link && primary.number == link.number {
                            primary.url = link.url;
                            primary.state = link.state;
                        } else {
                            case.merge_related(vec![link]);
                        }
                        self.save();
                    }
                    Err(error) => {
                        log::info!("the pull request cannot be linked: {error}");
                        self.notices.push((id, "The pull request could not be linked".into(), error));
                    }
                }
            }
            Outcome::Diff(diff) => {
                self.diffs.insert(id, diff);
            }
            Outcome::Deleted(result) => match result {
                Ok(()) => {
                    if let Some(case) = self.case_mut(&id) {
                        case.place = PathBuf::new();
                        case.workspace_id = None;
                        case.note("Deleted the checkout", "");
                    }
                    self.save();
                }
                Err(error) => self.notices.push((id, "The checkout is still there".into(), error)),
            },
        }
    }

    /// The agent ended its turn, and its files cannot be used.
    fn no_results(&mut self, id: &str, error: &str) {
        let Some(case) = self.saved.cases.iter_mut().find(|case| case.id == id) else { return };
        let Some(run) = case.run.as_mut().filter(|_| case.stage == Stage::Working) else { return };
        let is_missing = error.ends_with("is missing");
        // Without its files the agent most likely has a question. Nobody is there to answer it in a
        // case that goes on alone.
        if !run.reminded && (case.alone || !is_missing) {
            run.reminded = true;
            (run.sent, run.seen) = (now(), false);
            let message = send(&run.agent, prompts::reminder(error));
            self.outbox.push(message);
        } else if case.alone || !is_missing {
            case.stop(&format!("The agent gave no results: {error}"));
        } else {
            case.stage = Stage::Answer;
            case.note = "The agent waits for you in the chat".into();
            case.updated = now();
            let title = case.title.clone();
            self.notices.push((id.to_owned(), "The agent has a question about a bug".to_owned(), title));
        }
        self.save();
    }

    /// Gives the agent of a case its work, ensuring its workspace lives under the
    /// "hexu Bug Triage" project first when starting a new agent.
    fn ask_agent(
        &mut self,
        id: &str,
        prompt: String,
        images: Vec<(String, String)>,
        sandbox: Option<Sandbox>,
        settings: &Settings,
        state: &AppState,
    ) {
        let Some(case) = self.saved.cases.iter_mut().find(|case| case.id == id) else { return };
        let is_talk = !case.is_crash && !case.is_ugit_failure() && case.step == Step::Cause;
        let Some(run) = &mut case.run else { return };
        let is_there = state.agents.contains_key(&run.agent);
        run.sandbox = sandbox.or_else(|| run.sandbox.take());
        if !is_there && run.confined && run.sandbox.is_none() {
            case.stop("The sandbox for the agent is missing");
            return self.save();
        }
        run.prompt = prompt;
        case.updated = now();
        if is_there {
            (run.sent, run.begun, run.seen) = (now(), now(), false);
            case.stage = Stage::Working;
            self.outbox.push(send(&run.agent, run.prompt.clone()));
            if is_talk {
                self.talks.insert(run.agent.clone());
            }
            self.save();
            return;
        }
        let catalog = WorkspaceCatalog::new(&state.projects, &state.empty_projects, &state.workspaces);
        self.ensure_workspace_and_launch(id, images, is_talk, &settings.folder(), &catalog);
    }

    fn ensure_workspace_and_launch(
        &mut self,
        id: &str,
        images: Vec<(String, String)>,
        is_talk: bool,
        root: &Path,
        catalog: &WorkspaceCatalog<'_>,
    ) {
        match workspace::find_triage_project(catalog, root, &self.rename_failed_projects) {
            Some((project_id, false)) => {
                if let Some(ws_id) = self.case(id).and_then(|case| workspace::find_case_workspace(catalog, case, &project_id)) {
                    self.sync_workspace_title_with(id, &ws_id, catalog);
                    self.launch_agent_in_workspace(id, ws_id, images, is_talk);
                } else {
                    let Some(case) = self.case(id) else { return };
                    let path = case.place.to_string_lossy().into_owned();
                    let title = workspace::workspace_title(case);
                    self.pending_launches.insert(id.to_owned(), PendingLaunch { images, is_talk, workspace_requested: true });
                    self.outbox.push(UiCommand::Ask(Ask::BugTriageCreateWorkspace {
                        case_id: id.to_owned(),
                        project_id,
                        path,
                        title,
                    }));
                    self.save();
                }
            }
            Some((project_id, true)) => {
                self.pending_launches.insert(id.to_owned(), PendingLaunch { images, is_talk, workspace_requested: false });
                if self.project_renaming.is_none() {
                    self.project_renaming = Some(project_id.clone());
                    self.outbox.push(UiCommand::Ask(Ask::BugTriageRenameProject {
                        project_id,
                        name: TRIAGE_PROJECT_NAME.to_owned(),
                    }));
                }
                self.save();
            }
            None => {
                self.pending_launches.insert(id.to_owned(), PendingLaunch { images, is_talk, workspace_requested: false });
                if !self.project_adding {
                    self.project_adding = true;
                    self.outbox.push(UiCommand::Ask(Ask::BugTriageAddProject {
                        cwd: root.to_string_lossy().into_owned(),
                    }));
                }
                self.save();
            }
        }
    }

    pub fn on_project_added(&mut self, result: Result<ProjectDescriptor, String>, catalog: &WorkspaceCatalog<'_>) {
        self.project_adding = false;
        let project = match result {
            Ok(project) => project,
            Err(error) => {
                self.fail_pending_launches(&format!("Could not create the {TRIAGE_PROJECT_NAME} project: {error}"));
                return;
            }
        };
        let needs_rename = project.effective_name().trim() != TRIAGE_PROJECT_NAME;
        let project_id = project.project_id;
        let has_waiting = self.pending_launches.values().any(|launch| !launch.workspace_requested);
        if !has_waiting {
            return;
        }
        if needs_rename && !self.rename_failed_projects.contains(&project_id) {
            if self.project_renaming.is_none() {
                self.project_renaming = Some(project_id.clone());
                self.outbox.push(UiCommand::Ask(Ask::BugTriageRenameProject {
                    project_id,
                    name: TRIAGE_PROJECT_NAME.to_owned(),
                }));
                self.touch();
            }
            return;
        }
        self.advance_pending_launches(&project_id, catalog);
    }

    pub fn on_project_renamed(&mut self, project_id: &str, result: Result<(), String>, catalog: &WorkspaceCatalog<'_>) {
        if self.project_renaming.as_deref() == Some(project_id) {
            self.project_renaming = None;
        }
        if let Err(reason) = result {
            if !self.listed || reason == crate::client::NOT_CONNECTED {
                self.fail_pending_launches(&format!("Could not rename the {TRIAGE_PROJECT_NAME} project: {reason}"));
                return;
            }
            log::warn!("bug triage project rename failed for {project_id}: {reason}");
            self.rename_failed_projects.insert(project_id.to_owned());
        }
        self.advance_pending_launches(project_id, catalog);
    }

    pub fn on_workspace_created(&mut self, case_id: &str, result: Result<String, String>) {
        let Some(launch) = self.pending_launches.remove(case_id) else { return };
        match result {
            Ok(workspace_id) => self.launch_agent_in_workspace(case_id, workspace_id, launch.images, launch.is_talk),
            Err(error) => {
                if let Some(case) = self.case_mut(case_id) {
                    case.stop(&format!("Could not create a bug triage workspace: {error}"));
                    let title = case.title.clone();
                    self.notices.push((case_id.to_owned(), "A bug report stopped".to_owned(), title));
                }
                self.save();
            }
        }
    }

    fn advance_pending_launches(&mut self, project_id: &str, catalog: &WorkspaceCatalog<'_>) {
        let mut waiting: Vec<String> = self
            .pending_launches
            .iter()
            .filter(|(_, launch)| !launch.workspace_requested)
            .map(|(id, _)| id.clone())
            .collect();
        waiting.sort();
        for case_id in waiting {
            let Some(case) = self.case(&case_id).filter(|case| case.stage == Stage::Busy) else {
                self.pending_launches.remove(&case_id);
                continue;
            };
            if let Some(ws_id) = workspace::find_case_workspace(catalog, case, project_id) {
                let Some(launch) = self.pending_launches.remove(&case_id) else { continue };
                self.sync_workspace_title_with(&case_id, &ws_id, catalog);
                self.launch_agent_in_workspace(&case_id, ws_id, launch.images, launch.is_talk);
            } else {
                let path = case.place.to_string_lossy().into_owned();
                let title = workspace::workspace_title(case);
                if let Some(launch) = self.pending_launches.get_mut(&case_id) {
                    launch.workspace_requested = true;
                }
                self.outbox.push(UiCommand::Ask(Ask::BugTriageCreateWorkspace {
                    case_id,
                    project_id: project_id.to_owned(),
                    path,
                    title,
                }));
                self.touch();
            }
        }
    }

    fn launch_agent_in_workspace(&mut self, id: &str, workspace_id: String, images: Vec<(String, String)>, is_talk: bool) {
        let Some(case) = self.saved.cases.iter_mut().find(|case| case.id == id) else { return };
        let Some(run) = &mut case.run else { return };
        case.workspace_id = Some(workspace_id.clone());
        (run.sent, run.begun, run.seen) = (now(), now(), false);
        case.stage = Stage::Working;
        case.updated = now();
        self.requested.insert(run.agent.clone());
        self.outbox.push(create(&case.title, &case.place, Some(&workspace_id), run, images));
        if is_talk {
            self.talks.insert(run.agent.clone());
        }
        self.save();
    }

    fn fail_pending_launches(&mut self, reason: &str) {
        let mut waiting: Vec<String> = self
            .pending_launches
            .iter()
            .filter(|(_, launch)| !launch.workspace_requested)
            .map(|(id, _)| id.clone())
            .collect();
        waiting.sort();
        if waiting.is_empty() {
            return;
        }
        for case_id in waiting {
            self.pending_launches.remove(&case_id);
            if let Some(case) = self.case_mut(&case_id) {
                case.stop(reason);
                let title = case.title.clone();
                self.notices.push((case_id, "A bug report stopped".to_owned(), title));
            }
        }
        self.save();
    }

    fn sync_workspace_title(&mut self, case_id: &str, state: &AppState) {
        let Some(ws_id) = self.case(case_id).and_then(|case| case.workspace_id.clone()) else { return };
        let catalog = WorkspaceCatalog::new(&state.projects, &state.empty_projects, &state.workspaces);
        self.sync_workspace_title_with(case_id, &ws_id, &catalog);
    }

    fn sync_workspace_title_with(&mut self, case_id: &str, workspace_id: &str, catalog: &WorkspaceCatalog<'_>) {
        let Some(case) = self.case(case_id) else { return };
        let Some(existing) = catalog.workspaces.get(workspace_id) else { return };
        let desired = workspace::workspace_title(case);
        if !desired.is_empty() && existing.title.as_deref() != Some(desired.as_str()) {
            self.outbox.push(UiCommand::Ask(Ask::BugTriageRenameWorkspace {
                workspace_id: workspace_id.to_owned(),
                title: desired,
            }));
        }
    }

    /// Puts cases where they can go on after the app was gone.
    fn resume(&mut self) {
        for case in &mut self.saved.cases {
            if case.stage != Stage::Busy {
                continue;
            }
            if case.alone && !case.resumed {
                self.resuming.push(case.id.clone());
            }
            // It is not known how far the job got. Each looks first for what is there already.
            case.stop(match case.step {
                Step::Issue | Step::Pull => "hexu ended while it published. Try again: it first looks for what is on GitHub",
                _ => "hexu ended while it prepared the work",
            });
        }
    }

    /// Looks at the agents.
    fn follow(&mut self, agents: &HashMap<String, AgentEntry>, server: &str, settings: &Settings, ctx: &egui::Context) {
        let now = now();
        let mut reads = Vec::new();
        let mut changed = false;
        for case in &mut self.saved.cases {
            let can_go_on = matches!(case.stage, Stage::Working | Stage::Answer | Stage::Ready | Stage::Stopped);
            if !can_go_on || case.daemon != server {
                continue;
            }
            let Some(run) = &mut case.run else { continue };
            let Some(agent) = agents.get(&run.agent).map(|entry| &entry.snapshot) else {
                if case.stage != Stage::Working {
                    continue;
                }
                if run.created {
                    case.stop("The chat of the agent is gone");
                    changed = true;
                } else if self.requested.insert(run.agent.clone()) {
                    // The connection was lost before the answer. Reload persisted pictures so the
                    // retried create request matches the original fingerprint in CreationService.
                    let images = load_case_pictures(&case.place, case.pictures);
                    self.outbox.push(create(&case.title, &case.place, case.workspace_id.as_deref(), run, images));
                }
                continue;
            };
            if agent.is_running() {
                if run.halted {
                    continue;
                }
                if !run.seen || case.stage != Stage::Working {
                    // The user went on with the agent in the chat, so its results are not final.
                    (run.seen, run.created) = (true, true);
                    if case.stage != Stage::Working {
                        run.begun = now;
                        run.reminded = false;
                        case.step = run.step;
                        case.stage = Stage::Working;
                        case.note.clear();
                    }
                    changed = true;
                }
            } else if run.halted {
                run.halted = false;
                changed = true;
            }
            if case.stage != Stage::Working {
                continue;
            }
            if now - run.begun > i64::from(settings.minutes) * 60 {
                run.halted = true;
                self.outbox.push(UiCommand::CancelAgent { agent_id: run.agent.clone() });
                case.stop(&format!("The agent took longer than {} minutes", settings.minutes));
                changed = true;
                continue;
            }
            run.seen |= has_begun(agent, run.sent);
            if !run.seen {
                if now - run.sent > PATIENCE && !agent.has_pending_permissions() {
                    case.stop("The agent did not begin");
                    changed = true;
                }
                continue;
            }
            if let Some(error) = crate::arena::finished_error(agent) {
                case.stop(&error);
                changed = true;
            } else if agent.is_finished() && self.reading.insert(case.id.clone()) {
                reads.push(case.clone());
            }
        }
        if changed {
            self.save();
        }
        for case in reads {
            let id = case.id.clone();
            self.job(&id, settings, ctx, move |desk| match case.run.as_ref().map(|run| run.step) {
                Some(Step::Fix) => Outcome::Fix(desk.read_fix(&case)),
                _ => Outcome::Triage(desk.read_triage(&case)),
            });
        }
    }

    fn check(&mut self, settings: &Settings, ctx: &egui::Context) {
        if self.checking || self.dir.is_none() {
            return;
        }
        self.checking = true;
        self.touch();
        self.job("", settings, ctx, |desk| Outcome::Checked {
            checks: needs::check_all(&desk.settings),
            used: needs::most_used(&desk.state),
        });
    }

    pub(crate) fn ensure_checks(&mut self) {
        if self.checks.is_empty() && !self.checking
            && !self.todo.iter().any(|action| matches!(action, Action::Check))
        {
            self.act(Action::Check);
        }
    }

    /// Asks for what the page shows if that is old. The page calls it once a minute.
    pub fn on_page_shown(&mut self) {
        self.ensure_checks();
        let old = now() - STATUS_AGE;
        let is_old = |case: &&Case| case.checked < old && case.pull_link.as_ref().is_some_and(|link| link.state == LinkState::Open);
        let ids: Vec<String> = self.saved.cases.iter().filter(is_old).take(10).map(|case| case.id.clone()).collect();
        self.todo.extend(ids.into_iter().map(Action::Refresh));
    }

    fn perform(&mut self, action: Action, settings: &Settings, state: &AppState, ctx: &egui::Context) {
        let count = |this: &Self, id: &str| this.crashes.get(id).map_or(0, |log| log.count);
        match action {
            Action::Begin { id, step, wish } => {
                self.questions.retain(|other| *other != id);
                self.meet(&id, step);
                self.begin(&id, step, &wish, false, settings, state, ctx);
            }
            Action::Anyway(id) => {
                self.questions.retain(|other| *other != id);
                if let Some(case) = self.case_mut(&id) {
                    case.alone = false;
                }
                self.begin(&id, Step::Cause, "", true, settings, state, ctx);
            }
            Action::Review { id, step } => {
                let is_ready = self.case(&id).is_some_and(|case| !case.is_under_way() && self.lacks(case, step).is_none());
                if let Some(case) = self.case_mut(&id).filter(|_| is_ready) {
                    case.step = step;
                    case.stage = Stage::Ready;
                    case.progress[step as usize] = Progress::Open;
                    case.note = case.doubt(step).unwrap_or_default();
                }
                self.save();
            }
            Action::NotNow { id, mute } => {
                self.questions.retain(|other| *other != id);
                let count = count(self, &id);
                if let Some(case) = self.case_mut(&id) {
                    case.asked = count.max(u32::from(case.is_ugit_failure()));
                    case.muted |= mute;
                    case.updated = now();
                }
                self.save();
            }
            Action::Mute { id, mute } => {
                if let Some(case) = self.case_mut(&id) {
                    case.muted = mute;
                }
                self.save();
            }
            Action::Skip(id) => {
                let Some(case) = self.case_mut(&id).filter(|case| case.stage == Stage::Ready) else { return };
                let step = case.step;
                case.progress[step as usize] = Progress::Skipped;
                case.note(format!("Skipped: {}", step.label().to_lowercase()), "");
                let is_next = |next: &Step| *next > step && settings.consent(*next) != Consent::Off && case.calls_for(*next);
                match Step::ALL.into_iter().find(is_next) {
                    Some(next) => {
                        case.step = next;
                        case.note = case.doubt(next).unwrap_or_default();
                    }
                    None => case.end("Nothing more to do"),
                }
                self.save();
            }
            Action::Stop(id) => self.stop(&id, STOPPED),
            Action::Retry(id) => {
                let Some(step) = self.case(&id).map(|case| case.step) else { return };
                self.meet(&id, step);
                self.begin(&id, step, "", false, settings, state, ctx);
            }
            Action::FollowUp { id, what, wish } => {
                let agent = self.agent(settings, &state.providers);
                if let Some(problem) = self.problem(Step::Fix, settings, state) {
                    self.notices.push((id, "The agent cannot begin".into(), problem));
                } else if self.case(&id).is_some_and(|case| !case.is_under_way()) {
                    self.meet(&id, Step::Fix);
                    self.begin_fix(&id, Some(what), &wish, agent, settings, state, ctx);
                }
            }
            Action::Refresh(id) => {
                let Some(case) = self.case(&id).cloned() else { return };
                if !self.jobs.contains_key(&id) {
                    self.refreshing.insert(id.clone());
                    self.touch();
                    self.job(&id, settings, ctx, move |desk| Outcome::Rechecked(desk.recheck(&case)));
                }
            }
            Action::LinkPull { id, reference } => {
                let Some(case) = self.case(&id).cloned() else { return };
                let number = match github::parse_pull_ref(&reference, case.repository(settings)) {
                    Ok(number) => number,
                    Err(error) => {
                        self.notices.push((id, "The pull request could not be linked".into(), error));
                        return;
                    }
                };
                if !self.jobs.contains_key(&id) {
                    self.refreshing.insert(id.clone());
                    self.touch();
                    self.job(&id, settings, ctx, move |desk| Outcome::LinkedPull(desk.link_pull(&case, number)));
                }
            }
            Action::Ready(id) => {
                let Some(case) = self.case(&id).cloned() else { return };
                let Some(number) = case.pull_link.as_ref().map(|link| link.number) else { return };
                if !self.jobs.contains_key(&id) {
                    self.job(&id, settings, ctx, move |desk| {
                        let marked = desk.repository(&case).and_then(|repository| repository.mark_ready(number));
                        Outcome::Ready(marked.and_then(|()| desk.look(&case, number)))
                    });
                }
            }
            Action::ShowChange(id) => {
                let Some(case) = self.case(&id).cloned() else { return };
                if let Some(change) = case.change.clone()
                    && !matches!(self.diffs.get(&id), Some(Ok(_)))
                    && !self.jobs.contains_key(&id)
                {
                    self.job(&id, settings, ctx, move |desk| {
                        let diff = desk.repository(&case).and_then(|repository| repository.diff(&change));
                        Outcome::Diff(diff.map(|diff| diff.lines().map(str::to_owned).collect()))
                    });
                }
            }
            Action::Report => self.file_report(settings, state, ctx),
            Action::Check => self.check(settings, ctx),
            Action::TestCrash => {
                // An earlier test must not keep the question away.
                if let Some(id) = self.crashes.iter().find(|(_, log)| log.is_test()).map(|(id, _)| id.clone())
                    && let Some(case) = self.case_mut(&id).filter(|case| !case.is_under_way())
                {
                    case.muted = false;
                    restart(case);
                }
                crash::test();
            }
            Action::DeleteCheckout(id) => {
                let Some(case) = self.case(&id).filter(|case| !case.is_under_way()).cloned() else { return };
                self.job(&id, settings, ctx, move |desk| Outcome::Deleted(desk.delete(&case)));
            }
            Action::Delete(id) => {
                self.stop(&id, "Deleted");
                self.questions.retain(|other| *other != id);
                self.crashes.remove(&id);
                self.diffs.remove(&id);
                let Some(at) = self.saved.cases.iter().position(|case| case.id == id) else { return };
                let case = self.saved.cases.remove(at);
                self.save();
                self.job(&id, settings, ctx, move |desk| {
                    crash::forget(&desk.state, &case.id);
                    if case.id.starts_with("hexu-ui-") && !case.id.contains(['/', '\\']) {
                        let _ = std::fs::remove_dir_all(desk.dir().join(&case.id));
                    }
                    Outcome::Deleted(desk.delete(&case))
                });
            }
        }
    }

    /// The user began the work on `step`, so the agent can talk to somebody.
    fn meet(&mut self, id: &str, step: Step) {
        if let Some(case) = self.case_mut(id).filter(|_| matches!(step, Step::Cause | Step::Fix)) {
            case.alone = false;
        }
    }

    fn file_report(&mut self, settings: &Settings, state: &AppState, ctx: &egui::Context) {
        let Form { text, pictures, .. } = std::mem::take(&mut self.form);
        let id = format!("hexu-ui-{}", &crate::browser::new_uuid_v4().replace('-', "")[..16]);
        let title = text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("A bug in a picture");
        let case = Case {
            id: id.clone(),
            title: one_line(title, 120),
            report: tools::clip(&text, MOST_TEXT * 4).to_owned(),
            pictures: pictures.len() as u32,
            created: now(),
            ..Case::default()
        };
        self.saved.cases.push(case);
        self.trim();
        self.pictures.insert(id.clone(), pictures.into_iter().map(|picture| picture.png_bytes.to_vec()).collect());
        self.open_case = Some(id.clone());
        self.begin(&id, Step::Cause, "", false, settings, state, ctx);
    }

    /// Whether [`tick`] has something to do. Otherwise the time until that is so without anything new.
    fn has_work(&self, is_on: bool, agents: &HashMap<String, AgentEntry>, limit: i64) -> Result<(), Option<Duration>> {
        if !is_on {
            let is_busy = !self.questions.is_empty() || !self.todo.is_empty() || self.saved.cases.iter().any(Case::is_under_way);
            return if is_busy || self.working > 0 { Ok(()) } else { Err(None) };
        }
        let has_resumed = self.listed && !self.resuming.is_empty();
        let looks = (self.look_at_daemon || !self.ugit_failures.is_empty()) && self.lock.is_some();
        if !self.opened || self.working > 0 || looks || !self.todo.is_empty() || !self.outbox.is_empty() || has_resumed {
            return Ok(());
        }
        if self.is_elsewhere() {
            let left = self.next_try - now();
            return if left <= 0 { Ok(()) } else { Err(Some(Duration::from_secs(left.unsigned_abs()))) };
        }
        let mut wait = self.lock.as_ref().map(|_| self.next_cli_scan);
        for case in &self.saved.cases {
            let Some(run) = &case.run else { continue };
            let agent = agents.get(&run.agent).map(|entry| &entry.snapshot);
            let is_running = agent.is_some_and(AgentSnapshot::is_running);
            match case.stage {
                Stage::Working if !is_running || !run.seen => {
                    // Without an agent list there is nothing to look at. Results that are being read
                    // come by themselves.
                    if self.listed && !self.reading.contains(&case.id) {
                        let is_quiet = agent.is_some_and(|agent| !run.seen && !has_begun(agent, run.sent) || agent.has_pending_permissions());
                        if !is_quiet {
                            return Ok(());
                        }
                    }
                    wait = Some(wait.unwrap_or(i64::MAX).min(run.sent + PATIENCE + 1).max(now()));
                }
                Stage::Working => wait = Some(wait.unwrap_or(i64::MAX).min(run.begun + limit + 1)),
                Stage::Answer | Stage::Ready | Stage::Stopped if is_running != run.halted && self.listed => return Ok(()),
                _ => {}
            }
        }
        let Some(at) = wait else { return Err(None) };
        let left = at - now();
        if left <= 0 { Ok(()) } else { Err(Some(Duration::from_secs(left.unsigned_abs()))) }
    }
}

fn update_pull_status(case: &mut Case, pull: LinkState, status: PullStatus) {
    let was_draft = case.is_draft();
    if let Some(link) = &mut case.pull_link {
        let what = match pull {
            LinkState::Closed => "The pull request was closed",
            LinkState::Merged => "The pull request was merged",
            LinkState::Open if link.state != pull => "The pull request is open again",
            LinkState::Open => "The pull request is ready for review",
        };
        let is_ready = pull == LinkState::Open && was_draft && !status.draft;
        if std::mem::replace(&mut link.state, pull) != pull || is_ready {
            let url = link.url.clone();
            case.note(what, &url);
            if case.stage == Stage::Done {
                what.clone_into(&mut case.note);
            }
        }
    }
    case.status = Some(status);
}

fn link_found(case: &mut Case, found: &Found) {
    if let Some(issue) = &found.issue
        && case.issue_link.as_ref() != Some(issue)
    {
        case.note(format!("Issue #{} is about this", issue.number), &issue.url);
        case.issue_link = Some(issue.clone());
        if issue.state == LinkState::Open {
            case.progress[Step::Issue as usize] = Progress::Done;
        }
    }
    if let Some(pull) = &found.pull
        && case.pull_link.as_ref() != Some(pull)
    {
        case.note(format!("Pull request #{} is about this", pull.number), &pull.url);
        case.pull_link = Some(pull.clone());
    }
}

/// Puts a case back to its beginning. What was published stays in the history, and its checkout
/// folder and workspace stay linked so a retry can reuse them cleanly.
fn restart(case: &mut Case) {
    let keep_issue = case.issue_link.as_ref().is_some_and(|link| link.state == LinkState::Open);
    *case = Case {
        id: std::mem::take(&mut case.id),
        is_crash: case.is_crash,
        component: case.component,
        plugin: std::mem::take(&mut case.plugin),
        title: std::mem::take(&mut case.title),
        report: std::mem::take(&mut case.report),
        pictures: case.pictures,
        created: case.created,
        updated: now(),
        alone: case.alone,
        resumed: case.resumed,
        note: std::mem::take(&mut case.note),
        attempt: case.attempt,
        place: std::mem::take(&mut case.place),
        workspace_id: case.workspace_id.take(),
        issue_link: case.issue_link.take().filter(|_| keep_issue),
        history: std::mem::take(&mut case.history),
        ..Case::default()
    };
    if keep_issue {
        case.progress[Step::Issue as usize] = Progress::Done;
    }
}

fn new_run(step: Step, choice: AgentChoice, confined: bool, settings: &Settings, state: &AppState, alone: bool) -> Run {
    let provider = state.providers.iter().find(|provider| provider.provider == choice.provider);
    // A mode was chosen for the agent that was chosen with it.
    let chosen = settings.mode.as_deref().filter(|_| !settings.agent.provider.is_empty());
    let usual = || provider.and_then(|provider| needs::choose_mode(chosen, provider, alone));
    let mode = if confined { Some(sandbox::MODE.to_owned()) } else { usual() };
    Run { agent: crate::browser::new_uuid_v4(), choice, mode, confined, alone, step, begun: now(), ..Run::default() }
}

fn load_case_pictures(place: &Path, count: u32) -> Vec<(String, String)> {
    use base64::Engine as _;
    let mut images = Vec::new();
    for at in 1..=count {
        if let Ok(picture) = std::fs::read(place.join(format!("pictures/{at}.png"))) {
            images.push((
                base64::engine::general_purpose::STANDARD.encode(&picture),
                "image/png".to_owned(),
            ));
        }
    }
    images
}

fn create(title: &str, place: &Path, workspace_id: Option<&str>, run: &Run, images: Vec<(String, String)>) -> UiCommand {
    UiCommand::ArenaCreate {
        request_id: format!("{CREATE}{}", run.agent),
        params: CreateAgentParams {
            system_prompt: None,
            profile_name: None,
            provider: run.choice.provider.clone(),
            cwd: place.to_string_lossy().into_owned(),
            workspace_id: workspace_id.map(str::to_owned),
            model: run.choice.model.clone(),
            mode_id: run.mode.clone(),
            thinking_option_id: run.choice.thinking.clone(),
            provider_options: serde_json::Map::new(),
            subscription_account_id: None,
            daybreak: None,
            initial_prompt: Some(run.prompt.clone()),
            client_message_id: None,
            images,
            agent_id: Some(run.agent.clone()),
            title: Some(one_line(&format!("Bug: {title}"), 80)),
            sandbox: run.sandbox.clone(),
        },
    }
}

fn send(agent: &str, text: String) -> UiCommand {
    UiCommand::SendMessage {
        agent_id: agent.to_owned(),
        text,
        client_message_id: crate::browser::new_uuid_v4(),
        active_turn_behavior: "queue".to_owned(),
        images: Vec::new(),
    }
}

/// Whether the agent has the message that went out at `sent`.
fn has_begun(agent: &AgentSnapshot, sent: i64) -> bool {
    let at = agent.last_user_message_at.as_deref().and_then(crate::display::parse_iso_secs);
    agent.is_running() || at.is_some_and(|at| at >= sent - 1)
}

fn server(state: &AppState) -> &str {
    match &state.connection {
        ConnectionState::Connected(info) => &info.server_id,
        _ => "",
    }
}

/// Drives the cases. Called for every frame, and while the window is hidden.
pub fn tick(state: &mut AppState, ctx: &egui::Context) {
    let is_on = state.config.builtin_plugin_uis.use_bug_reports();
    let reports = &mut state.bug_reports;
    if reports.dir.is_none() || (!is_on && !reports.opened) {
        return;
    }
    (reports.is_off, reports.may_stop) = (!is_on, !is_on && reports.may_stop);
    if reports.asks_to_stop() {
        return;
    }
    let has_news = is_on && crash::take_news();
    if !has_news && let Err(wait) = reports.has_work(is_on, &state.agents, i64::from(state.config.bug_reports.minutes) * 60) {
        if let Some(wait) = wait {
            ctx.request_repaint_after(wait);
        }
        return;
    }
    let mut reports = std::mem::take(&mut state.bug_reports);
    let settings = state.config.bug_reports.clone();
    let before = reports.revision;
    if !is_on {
        reports.halt();
    } else if (!reports.opened || (reports.is_elsewhere() && now() >= reports.next_try)) && !reports.jobs.contains_key("open") {
        let is_retry = reports.opened;
        reports.job("open", &settings, ctx, move |desk| desk.open(is_retry));
    }
    while let Some(answer) = reports.answers.as_ref().and_then(|(_, answers)| answers.try_recv().ok()) {
        reports.working -= 1;
        if reports.jobs.get(&answer.id).is_some_and(|job| Arc::ptr_eq(job, &answer.cancelled)) {
            reports.jobs.remove(&answer.id);
        }
        reports.apply(answer, &settings, state, ctx);
    }
    if is_on && reports.lock.is_some() {
        reports.take_ugit_failures(&settings, state, ctx);
    }
    reports.ask_about_found();
    if is_on && reports.lock.is_some() {
        let scanning = reports.jobs.contains_key("crashes");
        let looks = !scanning && std::mem::take(&mut reports.look_at_daemon) && settings.daemon && obstacle(state).is_none();
        let scan_cli = now() >= reports.next_cli_scan;
        if !scanning && (has_news || looks || scan_cli) {
            reports.next_cli_scan = now() + CLI_SCAN_INTERVAL;
            let daemon = crate::places::paseo_home().filter(|_| looks).map(|home| (home, server(state).to_owned()));
            reports.job("crashes", &settings, ctx, move |desk| {
                if let Some((home, server)) = daemon {
                    crash::daemon::collect(&desk.state, &home, &server);
                }
                Outcome::Crashes(crash::load(&desk.state))
            });
        }
        if reports.listed {
            for id in std::mem::take(&mut reports.resuming) {
                let Some(case) = reports.case_mut(&id) else { continue };
                case.resumed = true;
                let step = case.step;
                reports.begin(&id, step, "", false, &settings, state, ctx);
            }
            reports.follow(&state.agents, server(state), &settings, ctx);
        }
        for action in std::mem::take(&mut reports.todo) {
            reports.perform(action, &settings, state, ctx);
        }
    } else if reports.is_elsewhere() {
        reports.todo.clear();
    }
    let commands = std::mem::take(&mut reports.outbox);
    let notices = std::mem::take(&mut reports.notices);
    let chat = reports.talks.iter().find(|agent| state.agents.contains_key(*agent)).cloned();
    if let Some(agent) = &chat {
        reports.talks.remove(agent);
    }
    // The user may have gone somewhere else in the meantime.
    let is_open = |agent: &String| {
        let case = reports.open_case.as_deref().and_then(|id| reports.case(id));
        state.active_view == ActiveView::BugReports && case.and_then(|case| case.run.as_ref()).is_some_and(|run| run.agent == *agent)
    };
    let chat = chat.filter(is_open);
    let has_changed = reports.revision != before;
    state.bug_reports = reports;
    if has_changed {
        state.changes.everything();
    }
    for command in commands {
        if let UiCommand::ArenaCreate { params, .. } = &command {
            // Its chat opens from the case, so that the tab strip stays as it is.
            state.closed_tabs.extend(params.agent_id.clone());
        }
        state.send_cmd(command);
    }
    if let Some(agent) = chat {
        state.select_agent(agent);
    }
    let shown = state.bug_reports.open_case.clone().filter(|_| state.active_view == ActiveView::BugReports);
    let is_focused = ctx.input(|i| i.focused);
    for (id, title, body) in notices {
        if is_focused && shown.as_ref() == Some(&id) {
            continue;
        }
        state.plugin_alert(format!("bug:{id}"), AlertTarget::BugReport(id), title, body, true);
    }
}

#[cfg(test)]
mod tests;
