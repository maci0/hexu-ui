//! Short messages that appear above the message box for a few seconds.

use crate::time::{Duration, Instant};

/// What a toast tells. Decides its icon, its color and how long it stays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A hint, or what is chosen now.
    Note,
    /// Something is done.
    Done,
    /// Something runs.
    Working,
    /// Something was refused or needs a look.
    Warning,
    /// Something went wrong.
    Failed,
}

/// The commands whose name can begin a message.
const COMMANDS: [&str; 6] = ["clang", "gh", "git", "npm", "hexu", "ugit"];

#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    pub kind: Kind,
    pub title: String,
    /// The reason or the consequence, on lines of its own.
    pub detail: String,
    /// How much of the work is done, from 0 to 1.
    pub share: Option<f32>,
    /// When the first of several toasts that replaced each other appeared.
    pub appeared: Instant,
    /// When this one took its place.
    pub since: Instant,
    pub until: Instant,
    /// Whether the pointer rests on it, which keeps it.
    pub held: bool,
    pub open_alert: Option<crate::alerts::AlertTarget>,
    pub open_manager: Option<crate::manager::ManagerNoticeTarget>,
}

impl Toast {
    fn new(kind: Kind, title: impl Into<String>) -> Self {
        let now = Instant::now();
        Self {
            kind,
            title: tidy(&title.into()),
            detail: String::new(),
            share: None,
            appeared: now,
            since: now,
            until: now,
            held: false,
            open_alert: None,
            open_manager: None,
        }
    }

    pub fn note(title: impl Into<String>) -> Self {
        Self::new(Kind::Note, title)
    }

    pub fn done(title: impl Into<String>) -> Self {
        Self::new(Kind::Done, title)
    }

    pub fn working(title: impl Into<String>) -> Self {
        Self::new(Kind::Working, title)
    }

    pub fn warning(title: impl Into<String>) -> Self {
        Self::new(Kind::Warning, title)
    }

    pub fn failed(title: impl Into<String>) -> Self {
        Self::new(Kind::Failed, title)
    }

    /// Adds the reason or the consequence, which begins with a capital letter as it has its own line.
    pub fn detail(mut self, detail: impl std::fmt::Display) -> Self {
        let detail = tidy(&detail.to_string());
        let word = detail.split_whitespace().next().unwrap_or_default();
        let bare = word.trim_end_matches(',');
        // A path, a name or a command such as `git:` keeps its letters.
        let is_word = !bare.is_empty() && bare.chars().all(|c| c.is_ascii_lowercase()) && !COMMANDS.contains(&bare);
        self.detail = if is_word { crate::display::capitalize(&detail) } else { detail };
        self
    }

    pub const fn share(mut self, share: f32) -> Self {
        let share = if share.is_nan() || share < 0.0 {
            0.0
        } else if share > 1.0 {
            1.0
        } else {
            share
        };
        self.share = Some(share);
        self
    }

    pub fn open_manager(mut self, target: crate::manager::ManagerNoticeTarget) -> Self {
        self.open_manager = Some(target);
        self
    }

    /// The whole message on one line.
    pub fn text(&self) -> String {
        if self.detail.is_empty() {
            self.title.clone()
        } else if self.title.is_empty() {
            self.detail.clone()
        } else {
            format!("{}: {}", self.title, self.detail)
        }
    }

    /// Long enough to read it, and to notice that something went wrong.
    fn stay(&self) -> Duration {
        let least = if matches!(self.kind, Kind::Warning | Kind::Failed) { 7.0 } else { 4.0 };
        let letters = self.title.chars().count() + self.detail.chars().count();
        Duration::from_secs_f32((2.0 + letters as f32 * 0.06).clamp(least, 15.0))
    }

    /// Starts the clock. A toast that takes the place of `shown` does not appear anew, and one that
    /// goes on working does not change at all.
    pub fn replacing(mut self, shown: Option<Self>) -> Self {
        let now = Instant::now();
        (self.appeared, self.since) = (now, now);
        if let Some(shown) = shown.filter(|shown| now < shown.until || shown.held) {
            self.appeared = shown.appeared;
            if self.kind == Kind::Working && shown.kind == Kind::Working && self.title == shown.title {
                self.since = shown.since;
            }
        }
        self.until = now + self.stay();
        self
    }
}

/// The text as a toast shows it. A single sentence has no period at its end.
fn tidy(text: &str) -> String {
    let text = text.trim();
    let sentence = text
        .strip_suffix('.')
        .filter(|rest| !rest.is_empty() && !rest.ends_with('.') && !rest.contains(". ") && !rest.contains(".\n") && !rest.contains(".\r"));
    sentence.unwrap_or(text).to_owned()
}

impl From<String> for Toast {
    fn from(title: String) -> Self {
        Self::note(title)
    }
}

impl From<&str> for Toast {
    fn from(title: &str) -> Self {
        Self::note(title)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_begins_with_a_capital_letter_unless_it_names_something() {
        let detail = |text: &str| Toast::failed("No").detail(text).detail;
        assert_eq!(detail("the daemon is busy."), "The daemon is busy");
        assert_eq!(detail("/tmp/a is gone"), "/tmp/a is gone");
        assert_eq!(detail("git: not a repository"), "git: not a repository");
        assert_eq!(detail("hexu-server is not installed"), "hexu-server is not installed");
        assert_eq!(detail("git, not found"), "git, not found");
        assert_eq!(detail("It ended. Start it again."), "It ended. Start it again.");
        assert_eq!(detail("It ended.\nStart it again."), "It ended.\nStart it again.");
        assert_eq!(detail("."), ".");
    }

    #[test]
    fn detail_only_text_has_no_stray_colon() {
        assert_eq!(Toast::note("").detail("the daemon is busy.").text(), "The daemon is busy");
    }

    #[test]
    fn note_replaced_by_working_with_same_title_refreshes_since() {
        let note = Toast::note("Uploading").replacing(None);
        let working = Toast::working("Uploading").replacing(Some(note.clone()));
        assert_eq!(working.appeared, note.appeared);
        assert!(working.since >= note.since);
        assert_ne!(working.kind, note.kind);
    }

    #[test]
    fn a_toast_that_goes_on_working_does_not_appear_anew() {
        let first = Toast::working("Uploading a.png").replacing(None);
        let next = Toast::working("Uploading a.png").share(0.4).replacing(Some(first.clone()));
        assert_eq!((next.appeared, next.since), (first.appeared, first.since));
        let done = Toast::done("Uploaded a.png").replacing(Some(next));
        assert_eq!(done.appeared, first.appeared);
        assert!(done.since > first.since);
        let later = Toast::done("Copied link").replacing(Some(Toast { until: first.appeared, ..first.clone() }));
        assert!(later.appeared > first.appeared);
    }

    #[test]
    fn a_long_message_stays_until_it_is_read() {
        let stay = |toast: Toast| toast.stay().as_secs();
        assert_eq!(stay(Toast::done("Copied link")), 4);
        assert_eq!(stay(Toast::failed("Not renamed")), 7);
        assert!(stay(Toast::note("CI").detail("a few words ".repeat(12))) > 9);
        assert_eq!(stay(Toast::failed("No").detail("words ".repeat(500))), 15);
    }

    #[test]
    fn share_is_clamped_to_unit_interval() {
        assert_eq!(Toast::working("Sync").share(f32::NAN).share, Some(0.0));
        assert_eq!(Toast::working("Sync").share(-0.25).share, Some(0.0));
        assert_eq!(Toast::working("Sync").share(0.5).share, Some(0.5));
        assert_eq!(Toast::working("Sync").share(1.75).share, Some(1.0));
    }

    #[test]
    fn whitespace_detail_is_treated_as_empty() {
        let toast = Toast::done("Saved.").detail("   ");
        assert_eq!(toast.title, "Saved");
        assert_eq!(toast.detail, "");
        assert_eq!(toast.text(), "Saved");
    }
}
