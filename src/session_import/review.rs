//! Import metadata supplied by the host. Never resolve remote paths against this computer.
use super::{Entry, Session, SHOWN, single_line_summary};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

pub(super) const REVIEW_LIMIT: u32 = 5000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    All,
    Ready,
    Partial,
    Imported,
    Missing,
    Skipped,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All statuses",
            Self::Ready => "Ready",
            Self::Partial => "Partial",
            Self::Imported => "Already imported",
            Self::Missing => "Missing folder",
            Self::Skipped => "Skipped",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Filters {
    pub status: Status,
    pub days: i64,
    pub hide_tiny: bool,
    pub by_folder: bool,
}

#[derive(Clone, Copy, Default)]
pub struct Totals {
    pub ready: usize,
    pub partial: usize,
    pub missing: usize,
    pub imported: usize,
    pub skipped: usize,
}

impl Totals {
    pub(super) fn add(&mut self, status: Status) {
        match status {
            Status::Ready => self.ready += 1,
            Status::Partial => self.partial += 1,
            Status::Missing => self.missing += 1,
            Status::Imported => self.imported += 1,
            Status::Skipped => self.skipped += 1,
            Status::All => {}
        }
    }
}

pub(super) fn folder_key(folder: &str) -> String {
    let drive = folder.as_bytes().get(1) == Some(&b':');
    if !drive && !folder.starts_with(r"\\") && !folder.starts_with("//") {
        return folder.trim_end_matches('/').to_owned() + "/";
    }
    let normalized = folder.replace('\\', "/").to_lowercase();
    let path = normalized.strip_prefix("//?/").unwrap_or(&normalized);
    let path = path.strip_prefix("unc/").map_or_else(|| path.to_owned(), |share| format!("//{share}"));
    format!("{}/", path.trim_end_matches('/'))
}

pub(super) fn session_key(provider: &str, handle: &str) -> String {
    // Some providers use the file path itself as their native handle.
    if handle.starts_with(r"\\") || handle.starts_with("//")
        || (handle.as_bytes().get(1) == Some(&b':') && matches!(handle.as_bytes().get(2).copied(), Some(b'/' | b'\\')))
    {
        format!("{provider}\0{}", folder_key(handle))
    } else {
        format!("{provider}\0{handle}")
    }
}

pub(super) fn reason(text: &str) -> String {
    let lower = text.to_lowercase();
    if lower.contains("ebusy") || lower.contains("sharing violation") {
        return "File in use. Close the other app and refresh.".into();
    }
    if lower.contains("eacces") || lower.contains("eperm") {
        return "Access denied. Check file permissions.".into();
    }
    if lower.contains("json") || lower.contains("syntaxerror") || text.trim_start().starts_with(['{', '[']) {
        return "Unreadable session data. Check the source file and refresh.".into();
    }
    single_line_summary(text, SHOWN)
}

pub(super) struct Parsed {
    pub sessions: Vec<Arc<Session>>,
    pub hidden: usize,
    pub warning: Option<String>,
    pub can_review: bool,
}

pub(super) fn parse(provider: &str, mut answer: Value) -> Parsed {
    let warning = answer.pointer("/providerErrors/0").map(|error| {
        reason(error.get("message").and_then(Value::as_str).unwrap_or("Provider unavailable"))
    });
    let mut rows = Vec::<Arc<Session>>::new();
    let mut seen = HashMap::<String, usize>::new();
    if let Some(entries) = answer.get_mut("entries").and_then(Value::as_array_mut) {
        for (i, value) in entries.drain(..).enumerate() {
            let mut session = match Entry::deserialize(value) {
                Ok(entry) if entry.provider_id == provider && !entry.provider_handle_id.trim().is_empty()
                    && !entry.cwd.trim().is_empty() && !entry.cwd.contains('\0')
                    && !entry.provider_handle_id.contains('\0') =>
                {
                    Session::from(entry)
                }
                Ok(entry) if entry.provider_id == provider && entry.skipped.is_some() => Session::from(entry),
                _ => Session {
                    provider: provider.into(),
                    title: format!("Session record {}", i + 1),
                    skipped: Some("Missing or invalid session details.".into()),
                    ..Default::default()
                },
            };
            if session.skipped.is_some() {
                session.key = format!("{provider}\0\0skipped-{i}");
                session.at = None;
            } else if let Some(&index) = seen.get(&session.key) {
                let other = &rows[index];
                if session.at > other.at {
                    session.already_imported |= other.already_imported;
                    rows[index] = Arc::new(session);
                } else if session.already_imported {
                    Arc::make_mut(&mut rows[index]).already_imported = true;
                }
                continue;
            } else {
                seen.insert(session.key.clone(), rows.len());
            }
            rows.push(Arc::new(session));
        }
    }
    Parsed {
        sessions: rows,
        hidden: answer.get("filteredAlreadyImportedCount").and_then(Value::as_u64).unwrap_or(0) as usize,
        warning,
        can_review: answer.get("reviewLimit").and_then(Value::as_u64).is_some_and(|n| n >= REVIEW_LIMIT.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ask::Ask;
    use crate::session_import::tests::{answer, asks, connected, entry, follow};
    use serde_json::json;

    #[test]
    fn project_keys_work_for_remote_and_local_hosts() {
        assert_eq!(folder_key(r"\\?\C:\Users\Dev\APP"), folder_key("c:/users/dev/App/"));
        assert_eq!(folder_key(r"\\?\UNC\Srv\Share\repo"), folder_key("//srv/share/REPO"));
        assert_eq!(folder_key(r"\\SRV\Share/mix"), folder_key("//srv/share/Mix/"));
        assert_eq!(folder_key(r"D:\"), folder_key("d:/"));
        assert_eq!(session_key("omp", r"\\?\C:\Folder\A.jsonl"), session_key("omp", "c:/folder/a.jsonl"));
        assert_ne!(session_key("omp", "ABC"), session_key("omp", "abc"));
        assert_ne!(folder_key("/work/Repo"), folder_key("/work/repo"));
        assert_ne!(folder_key("/work/a"), folder_key("/work/ab"));
    }

    #[test]
    fn review_is_negotiated_and_search_stays_local() {
        let (mut state, mut sent) = connected(&["codex"]);
        follow(&mut state);
        assert!(matches!(asks(&mut sent)[..], [Ask::ImportableSessions { limit: 25, .. }]));
        assert!(!state.session_import.can_review);
        let generation = state.session_import.generation;
        state.take_importable("codex", generation, Ok(json!({"entries": [], "reviewLimit": 5000})));
        assert!(state.session_import.can_review);
        state.session_import.review = true;
        follow(&mut state);
        assert!(matches!(asks(&mut sent)[..], [Ask::ImportableSessions { limit: 5000, .. }]));
        let mut rows = Vec::new();
        for i in 0..1500 {
            let mut item = entry("codex", &i.to_string(), i % 60);
            item["cwd"] = if i % 2 == 0 { json!(r"C:\Projects\One") } else { json!("/work/two") };
            rows.push(item);
        }
        answer(&mut state, "codex", &rows);
        let import = &mut state.session_import;
        assert_eq!(import.rows().len(), 1500);
        import.query = r"c:\projects/ONE".into();
        import.arrange();
        assert_eq!(import.rows().len(), 750);
        import.select_matching(false);
        import.select_matching(false);
        assert_eq!(import.ticked.len(), 750);
        // An unchanged paint uses the already arranged list.
        let passes = import.arrangements;
        import.arrange();
        assert_eq!(passes, import.arrangements);
        import.filters.by_folder = true;
        import.arrange();
        assert_eq!(passes + 1, import.arrangements);
        follow(&mut state);
        assert!(asks(&mut sent).is_empty());
    }

    #[test]
    fn partial_provider_failure_duplicates_and_invalid_rows_do_not_poison_bulk_import() {
        let (mut state, mut sent) = connected(&["claude"]);
        follow(&mut state);
        asks(&mut sent);
        let mut missing = entry("claude", "gone", 2);
        missing["cwd"] = json!(r"Z:\missing");
        missing["missingFolder"] = json!(true);
        let mut held = entry("claude", "held", 3);
        held["alreadyImported"] = json!(true);
        let mut recovered = entry("claude", "recovered", 4);
        recovered["partial"] = json!("Unreadable records skipped.");
        let output = json!({
            "entries": [entry("claude", "one", 1), entry("claude", "one", 5), missing, held,
                recovered, {"cwd": 0}, null],
            "providerErrors": [{"message":"EBUSY: sharing violation"}]
        });
        state.take_importable("claude", state.session_import.generation, Ok(output));
        let import = &mut state.session_import;
        import.arrange();
        assert_eq!(import.rows().len(), 6);
        assert_eq!(import.totals.skipped, 2);
        assert_eq!(import.totals.ready, 1);
        assert_eq!(import.totals.partial, 1);
        assert_eq!(import.totals.missing, 1);
        assert_eq!(import.totals.imported, 1);
        assert!(import.failures().next().unwrap().1.contains("in use"));
        import.filters.status = Status::Missing;
        import.arrange();
        assert_eq!(import.rows()[0].handle, "gone");
        import.select_matching(false);
        assert!(import.ticked.is_empty());
        import.filters.status = Status::All;
        import.arrange();
        import.select_matching(false);
        assert_eq!(import.ticked.len(), 2);
        let selection = import.ticked.clone();
        state.import_sessions(selection);
        let sent_first = asks(&mut sent);
        let [Ask::ImportSession { handle, key, .. }] = &sent_first[..] else { panic!() };
        assert_eq!(handle, "one");
        state.take_import(key, Err("Provider session is already imported".into()));
        assert_eq!(state.session_import.batch.skipped, 1);
        assert!(matches!(&asks(&mut sent)[..], [Ask::ImportSession { handle, .. }] if handle == "recovered"));
    }

    #[test]
    fn folder_selection_recency_and_refresh_respect_status_changes() {
        let (mut state, _sent) = connected(&["grok"]);
        follow(&mut state);
        let mut a = entry("grok", "a", 3);
        let mut b = entry("grok", "b", 2);
        let mut c = entry("grok", "c", 1);
        a["cwd"] = json!(r"\\?\C:\Work\Project");
        b["cwd"] = json!("c:/work/PROJECT/");
        b["tiny"] = json!(true);
        c["lastActivityAt"] = json!("2026-12-10T10:00:00.000Z");
        answer(&mut state, "grok", &[a.clone(), b.clone(), c.clone()]);
        let import = &mut state.session_import;
        import.now = import.rows()[0].at.unwrap();
        import.cursor = Some(0);
        import.select_matching(true);
        assert_eq!(import.ticked.len(), 2);
        import.filters.days = 7;
        import.arrange();
        assert_eq!(import.rows().len(), 2);
        import.filters.days = 30;
        import.filters.hide_tiny = true;
        import.arrange();
        assert_eq!(import.rows().len(), 2);
        a["missingFolder"] = json!(true);
        b["alreadyImported"] = json!(true);
        answer(&mut state, "grok", &[a, b, c]);
        assert!(state.session_import.ticked.is_empty());
    }
}
