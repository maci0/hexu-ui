//! Plans one Sweep batch and tracks the daemon's per-workspace results.

use crate::ask::Ask;
use crate::client::{NOT_CONNECTED, UiCommand};
use crate::display::plural;
use crate::state::{AppState, ConnectionState};
use crate::time::Duration;
use crate::toast::Toast;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    pub ids: Vec<String>,
    agents: usize,
}

impl Preview {
    pub fn new(state: &AppState, ids: impl IntoIterator<Item = String>) -> Self {
        let mut distinct = HashSet::new();
        let ids: Vec<_> = ids
            .into_iter()
            .filter(|id| {
                state.workspaces.contains_key(id)
                    && !state.pending_workspace_archives.contains_key(id)
                    && distinct.insert(id.clone())
            })
            .collect();
        let agents = state
            .agents
            .values()
            .filter(|agent| {
                agent.snapshot.archived_at.is_none()
                    && agent
                        .snapshot
                        .workspace_id
                        .as_ref()
                        .is_some_and(|id| distinct.contains(id))
            })
            .count();
        Self { ids, agents }
    }

    pub fn summary(&self) -> String {
        if self.agents == 0 {
            plural(self.ids.len(), "workspace")
        } else {
            format!(
                "{} and {}",
                plural(self.ids.len(), "workspace"),
                plural(self.agents, "agent")
            )
        }
    }

    pub fn recheck(&self, state: &AppState) -> Self {
        let quiet: HashSet<_> = state
            .quiet_workspaces()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        Self::new(
            state,
            self.ids.iter().filter(|id| quiet.contains(*id)).cloned(),
        )
    }
}

#[derive(Default)]
pub(crate) struct BulkArchive {
    pub force: HashSet<String>,
    pub offer: Vec<String>,
    pending: HashSet<String>,
    completed: Vec<String>,
    failed: usize,
    error: Option<String>,
    pub warning: Option<String>,
    undoing: bool,
}

impl BulkArchive {
    pub fn busy(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.pending.contains(id)
    }
}

impl AppState {
    pub(crate) fn send_bulk_archive(&mut self, ids: Vec<String>, undoing: bool) {
        if ids.is_empty() || self.sweep.bulk.busy() {
            return;
        }
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            self.show_toast(
                Toast::warning(if undoing {
                    "Not restored"
                } else {
                    "Not archived"
                })
                .detail(NOT_CONNECTED),
            );
            return;
        }
        let force = std::mem::take(&mut self.sweep.bulk.force);
        self.sweep.bulk = BulkArchive {
            undoing,
            ..Default::default()
        };
        for workspace_id in ids {
            let ask = if undoing {
                Ask::UndoArchive {
                    workspace_id: workspace_id.clone(),
                }
            } else {
                Ask::ArchiveWorkspace {
                    force: force.contains(&workspace_id),
                    workspace_id: workspace_id.clone(),
                }
            };
            if self.try_send_cmd(UiCommand::Ask(ask)) {
                self.sweep.bulk.pending.insert(workspace_id);
            } else {
                self.sweep.bulk.failed += 1;
                self.sweep.bulk.error = Some(NOT_CONNECTED.into());
            }
        }
        if self.sweep.bulk.busy() {
            let count = self.sweep.bulk.pending.len();
            let action = if undoing { "Restoring" } else { "Archiving" };
            self.show_toast(Toast::working(format!("{action} {}", plural(count, "workspace"))));
        } else {
            self.finish_bulk_archive();
        }
    }

    /// Consumes only replies for this batch and leaves single-workspace handling in place.
    pub(crate) fn take_bulk_archive_reply(
        &mut self,
        id: &str,
        undoing: bool,
        result: Result<(), String>,
    ) -> bool {
        let bulk = &mut self.sweep.bulk;
        if bulk.undoing != undoing || !bulk.pending.remove(id) {
            return false;
        }
        match result {
            Ok(()) => bulk.completed.push(id.to_owned()),
            Err(error) => {
                bulk.failed += 1;
                bulk.error.get_or_insert(error);
            }
        }
        if !bulk.busy() {
            self.finish_bulk_archive();
        }
        true
    }

    fn finish_bulk_archive(&mut self) {
        let bulk = std::mem::take(&mut self.sweep.bulk);
        let count = bulk.completed.len();
        if bulk.undoing {
            self.sweep.note_bulk_restored(count);
        } else {
            self.sweep.note_bulk_archived(count);
        }
        if matches!(self.connection, ConnectionState::Connected(_)) {
            self.send_cmd(UiCommand::RefreshAll);
        }
        let verb = if bulk.undoing { "restored" } else { "archived" };
        let title = format!("{} {verb}", plural(count, "workspace"));
        let toast = match bulk.error {
            Some(error) if count == 0 => {
                let action = if bulk.undoing { "restore" } else { "archive" };
                Toast::failed(format!("Failed to {action} {}", plural(bulk.failed, "workspace")))
                    .detail(error)
            }
            Some(error) => Toast::failed(format!("{title}, {} failed", bulk.failed)).detail(error),
            None => match bulk.warning {
                Some(warning) => Toast::warning(title).detail(warning),
                None => Toast::done(title),
            },
        };
        self.show_toast(toast);
        if !bulk.undoing && count > 0 && self.features().workspace_archive_undo {
            self.sweep.bulk.offer = bulk.completed;
            if let Some(toast) = &mut self.toast {
                toast.until = crate::time::Instant::now() + Duration::from_secs(8);
            }
        }
    }
}

/// Find the shortest component suffix unique among distinct paths with the same displayed name.
/// Include the root when an absolute path also matches a complete relative path.
pub(crate) fn path_suffixes<'a>(
    workspaces: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>,
) -> HashMap<String, String> {
    let mut by_name: HashMap<&str, HashMap<&str, Vec<&str>>> = HashMap::new();
    for (id, name, path) in workspaces {
        let path = path.trim_end_matches(['/', '\\']);
        if !path.is_empty() {
            by_name
                .entry(name)
                .or_default()
                .entry(path)
                .or_default()
                .push(id);
        }
    }
    let mut result = HashMap::new();
    for paths in by_name.into_values().filter(|paths| paths.len() > 1) {
        let suffixes = |path: &'a str| {
            path.match_indices(['/', '\\'])
                .rev()
                .map(move |(at, _)| &path[at + 1..])
                .chain([path])
        };
        let mut counts = HashMap::new();
        for &path in paths.keys() {
            for suffix in suffixes(path) {
                *counts.entry(suffix).or_insert(0usize) += 1;
            }
        }
        for (path, ids) in paths {
            let suffix = suffixes(path)
                .find(|suffix| counts[suffix] == 1)
                .unwrap_or(path);
            for id in ids {
                result.insert(id.to_owned(), suffix.to_owned());
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_name_paths_get_shortest_distinct_suffixes() {
        let suffixes = path_suffixes([
            ("a", "Fix", "/clients/alpha/dev/fix"),
            ("b", "Fix", "/clients/beta/dev/fix"),
            ("c", "Fix", "/clients/gamma/fix/"),
            ("d", "Fix", "/clients/alpha/dev/fix"),
            ("e", "Docs", "/clients/delta/dev/fix"),
            ("f", "Test", r"C:\\one\\foo"),
            ("g", "Test", r"D:\\two\\foo"),
        ]);
        assert_eq!(suffixes["a"], "alpha/dev/fix");
        assert_eq!(suffixes["b"], "beta/dev/fix");
        assert_eq!(suffixes["c"], "gamma/fix");
        assert_eq!(suffixes["d"], suffixes["a"]);
        assert!(!suffixes.contains_key("e"));
        assert_ne!(suffixes["f"], suffixes["g"]);
    }

    #[test]
    fn a_full_relative_path_can_also_be_an_absolute_path_suffix() {
        let suffixes = path_suffixes([("a", "Fix", "dev/fix"), ("b", "Fix", "/dev/fix")]);
        assert_eq!(suffixes["a"], "dev/fix");
        assert_eq!(suffixes["b"], "/dev/fix");
    }

    #[test]
    fn all_failed_bulk_archive_reports_failure_clearly() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        state.sweep.bulk = BulkArchive {
            failed: 2,
            error: Some("Refused".into()),
            undoing: false,
            ..Default::default()
        };
        state.finish_bulk_archive();
        assert_eq!(
            state.toast_text().as_deref(),
            Some("Failed to archive 2 workspaces: Refused")
        );
    }

    #[test]
    fn all_failed_bulk_restore_reports_failure_clearly() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        state.sweep.bulk = BulkArchive {
            failed: 1,
            error: Some("Missing".into()),
            undoing: true,
            ..Default::default()
        };
        state.finish_bulk_archive();
        assert_eq!(
            state.toast_text().as_deref(),
            Some("Failed to restore 1 workspace: Missing")
        );
    }

    #[test]
    fn empty_bulk_archive_batch_is_a_no_op() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        state.connection = ConnectionState::Connected(Default::default());
        state.send_bulk_archive(Vec::new(), false);
        assert!(!state.sweep.bulk.busy());
        assert!(state.toast.is_none());
    }
}
