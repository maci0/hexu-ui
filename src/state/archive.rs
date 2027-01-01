use super::{ActiveView, AppState, ConnectionState};
use crate::client::{ArchiveTarget, UiCommand};
use crate::display::plural;
use crate::protocol::ProviderSubagentDescriptor;
use crate::toast::Toast;
use crate::time::{Duration, Instant};

#[cfg(test)]
thread_local! {
    static ARCHIVE_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl AppState {
    /// Archives an agent. The daemon does the same to its subagents in that workspace, and the ones
    /// in other workspaces stand on their own from then on.
    pub fn archive_agent(&mut self, agent_id: String) {
        let label = if self.subagents.owner(&agent_id).is_some() { "subagent" } else { "agent" };
        self.request_archives(vec![ArchiveTarget::Agent(agent_id)], label);
    }

    pub(super) fn remove_archived_agent(&mut self, agent_id: &str) {
        let page = self.active_view;
        let had_selection = self.selected_agent_id.is_some();
        let parent_for_redirect = self
            .agents
            .get(agent_id)
            .and_then(|a| crate::subagents::parent_id(&a.snapshot))
            .map(ToOwned::to_owned);
        let ws_for_redirect = self
            .agents
            .get(agent_id)
            .and_then(|a| a.snapshot.workspace_id.clone());
        let mut gone = vec![agent_id.to_owned()];
        while let Some(id) = gone.pop() {
            let workspace = |id: &String| self.agents.get(id)?.snapshot.workspace_id.as_deref();
            let goes_too = |child: &&String| {
                let (own, its) = (workspace(&id), workspace(child));
                self.subagents.owner(child).is_some() && (own.is_none() || its.is_none() || own == its)
            };
            gone.extend(self.subagents.of(&id).iter().filter(goes_too).cloned());
            if let Some(mut entry) = self.agents.remove(&id) {
                entry
                    .snapshot
                    .archived_at
                    .get_or_insert_with(|| jiff::Timestamp::now().to_string());
                self.graph.add_archived([entry]);
            }
            self.staged_switches.remove(&id);
            self.cancelling_closed_tabs.remove(&id);
            self.yolo_approved.retain(|(aid, _)| aid != &id);
            self.close_tab(&id);
            self.closed_tabs.remove(&id);
            self.timelines.remove(&id);
            self.evict_cached_timeline(&id);
        }
        self.rebuild_sorted_agents();
        self.rebuild_sorted_workspaces();
        if had_selection && self.selected_agent_id.is_none() {
            let is_open = |id: &String| self.agents.contains_key(id) && !self.closed_tabs.contains(id);
            if let Some(parent) = parent_for_redirect.filter(is_open) {
                self.select_agent(parent);
            } else if let Some(ws_id) = ws_for_redirect
                && let Some(next) = self.agents_in(&ws_id).iter().find(|id| !self.closed_tabs.contains(*id)).cloned()
            {
                self.select_agent(next);
            }
        }
        self.stay_on(page);
    }

    /// Says that something was archived, and counts what was archived right before it. Returns the number.
    pub(super) fn tell_archived(&mut self, what: &'static str) -> usize {
        const TOGETHER: Duration = Duration::from_secs(1);
        let before = self.last_archived.take().filter(|last| last.0 == what && last.1.elapsed() < TOGETHER);
        let count = before.map_or(0, |last| last.2) + 1;
        self.last_archived = Some((what, Instant::now(), count));
        self.show_toast(Toast::done(match count {
            1 => format!("{what} archived"),
            _ => format!("{count} {}s archived", what.to_lowercase()),
        }));
        count
    }

    /// Returns to the page on which something was archived, once what was selected gave way to another.
    pub(super) fn stay_on(&mut self, page: ActiveView) {
        if page != ActiveView::Conversation {
            self.active_view = page;
        }
    }

    /// A batch checks many child IDs under the same parent. Borrow small sets directly and
    /// reuse one owned lookup key for large sets, including sparse sets after a bulk archive.
    fn archive_probe(&self, provider_parent: Option<&str>) -> impl FnMut(&str) -> bool {
        let pending = &self.pending_archives;
        let mut key = None;
        move |id| {
            if pending.is_empty() {
                return false;
            }
            if pending.capacity() <= 16 {
                return pending.iter().any(|target| {
                    #[cfg(test)]
                    ARCHIVE_CHECKS.set(ARCHIVE_CHECKS.get() + 1);
                    match target {
                        ArchiveTarget::Agent(agent) => provider_parent.is_none() && agent == id,
                        ArchiveTarget::ProviderSubagent { parent_agent_id, subagent_id } => {
                            provider_parent == Some(parent_agent_id.as_str()) && subagent_id == id
                        }
                    }
                });
            }
            let target = key.get_or_insert_with(|| match provider_parent {
                None => ArchiveTarget::Agent(String::new()),
                Some(parent) => ArchiveTarget::ProviderSubagent {
                    parent_agent_id: parent.to_owned(),
                    subagent_id: String::new(),
                },
            });
            let (ArchiveTarget::Agent(child) | ArchiveTarget::ProviderSubagent { subagent_id: child, .. }) = target;
            id.clone_into(child);
            #[cfg(test)]
            ARCHIVE_CHECKS.set(ARCHIVE_CHECKS.get() + 1);
            pending.contains(target)
        }
    }

    /// A child is eligible only when archiving its whole branch stops no work.
    fn finished_subagents(&self, parent_id: &str) -> impl Iterator<Item = &String> {
        let mut pending = self.archive_probe(None);
        let mut finished = move |id: &str| {
            !pending(id) && self.agents.get(id).is_some_and(|a| a.snapshot.is_finished())
        };
        self.subagents.of(parent_id).iter().filter(move |id| {
            finished(id) && self.subagents.descendants(id).all(&mut finished)
        })
    }

    fn finished_provider_subagents<'a>(
        &'a self,
        parent_id: &'a str,
    ) -> impl Iterator<Item = &'a ProviderSubagentDescriptor> {
        let mut pending = self.archive_probe(Some(parent_id));
        self.provider_subagents_of(parent_id)
            .iter()
            .filter(move |subagent| subagent.is_finished() && !pending(&subagent.id))
    }

    pub fn is_archiving_subagent(&self, id: &str, provider_parent: Option<&str>) -> bool {
        self.archive_probe(provider_parent)(id)
    }

    pub(crate) fn pending_subagent_count(&self, parent_id: &str) -> usize {
        if self.pending_archives.is_empty() {
            return 0;
        }
        let mut agent = self.archive_probe(None);
        let mut provider = self.archive_probe(Some(parent_id));
        self.subagents.of(parent_id).iter().filter(|id| agent(id)).count()
            + self.provider_subagents_of(parent_id).iter().filter(|desc| provider(&desc.id)).count()
    }

    /// Whether there are finished subagents eligible for a new archive request.
    pub fn has_finished_subagents(&self, parent_id: &str) -> bool {
        self.finished_subagents(parent_id).next().is_some()
            || self.finished_provider_subagents(parent_id).next().is_some()
    }

    pub fn archive_finished_subagents(&mut self, parent_id: &str) {
        let agents = self.finished_subagents(parent_id).cloned().map(ArchiveTarget::Agent);
        let provider = self.finished_provider_subagents(parent_id).map(|subagent| {
            ArchiveTarget::ProviderSubagent {
                parent_agent_id: parent_id.to_owned(),
                subagent_id: subagent.id.clone(),
            }
        });
        self.request_archives(agents.chain(provider).collect(), "subagent");
    }

    pub(super) fn request_archives(&mut self, mut targets: Vec<ArchiveTarget>, label: &'static str) {
        targets.retain(|target| !self.pending_archives.contains(target));
        if targets.is_empty() {
            return;
        }
        let Some(client) = self
            .client
            .as_ref()
            .filter(|_| matches!(self.connection, ConnectionState::Connected(_)))
        else {
            self.show_toast(Toast::warning("Not archived").detail(crate::client::NOT_CONNECTED));
            return;
        };
        self.archive_label = Some(match self.archive_label {
            Some(previous) if previous != label => "item",
            _ => label,
        });
        let mut sent = 0;
        for target in targets {
            if client
                .cmd_tx
                .send(UiCommand::Archive(target.clone()))
                .is_ok()
            {
                self.pending_archives.insert(target);
                sent += 1;
            } else {
                self.archive_failed += 1;
                self.archive_error
                    .get_or_insert_with(|| crate::client::NOT_CONNECTED.into());
            }
        }
        if self.pending_archives.is_empty() {
            self.show_archive_outcome();
        } else if sent > 0 {
            self.show_toast(Toast::working(format!("Archiving {}", plural(sent, label))));
        }
    }

    pub(super) fn finish_archive(&mut self, target: ArchiveTarget, result: Result<(), String>) {
        if !self.pending_archives.remove(&target) {
            return;
        }
        match result {
            Ok(()) => {
                if let ArchiveTarget::Agent(id) = target
                    && self.agents.contains_key(&id)
                {
                    self.remove_archived_agent(&id);
                }
                self.archive_confirmed += 1;
            }
            Err(error) => {
                self.archive_failed += 1;
                self.archive_error.get_or_insert(error);
            }
        }
        if self.pending_archives.is_empty() {
            self.show_archive_outcome();
        }
    }

    fn show_archive_outcome(&mut self) {
        let confirmed = std::mem::take(&mut self.archive_confirmed);
        let failed = std::mem::take(&mut self.archive_failed);
        let label = self.archive_label.take().unwrap_or("item");
        let toast = if let Some(error) = self.archive_error.take() {
            let title = if confirmed == 0 {
                format!("{} not archived", plural(failed, label))
            } else {
                format!("{} archived, {failed} failed", plural(confirmed, label))
            };
            Toast::failed(title).detail(error)
        } else {
            Toast::done(format!("{} archived", plural(confirmed, label)))
        };
        self.show_toast(toast);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::AgentSnapshot;
    use crate::state::AgentEntry;
    use crate::subagents::{PARENT_LABEL, Subagents};
    use crate::theme::ThemeKind;

    fn tree(n: usize, chain: bool) -> AppState {
        let mut state = AppState::new(
            String::new(), None, ThemeKind::HexuDark, fastframe_text::detect(), None, Default::default(),
        );
        for i in 0..=n {
            let snapshot = AgentSnapshot {
                id: i.to_string(),
                status: "idle".into(),
                labels: (i > 0).then(|| {
                    let parent = if chain { i - 1 } else { 0 };
                    [(PARENT_LABEL.to_owned(), parent.to_string())].into()
                }),
                ..Default::default()
            };
            state.agents.insert(snapshot.id.clone(), AgentEntry::from_snapshot(snapshot, None));
        }
        state.subagents = Subagents::new(&state.agents);
        state
    }

    #[test]
    fn archive_eligibility_checks_the_end_of_a_deep_chain() {
        let mut state = tree(4096, true);
        assert!(state.has_finished_subagents("0"));
        state.pending_archives.insert(ArchiveTarget::Agent("4096".into()));
        assert!(!state.has_finished_subagents("0"));
        state.pending_archives.clear();
        state.agents.get_mut("4096").unwrap().snapshot.status = "running".into();
        assert!(!state.has_finished_subagents("0"));
    }

    #[test]
    fn bulk_archive_checks_each_child_once_and_respects_provider_parent() {
        let mut state = tree(256, false);
        state.provider_subagents.insert("0".into(), (1..=256).map(|i| ProviderSubagentDescriptor {
            id: i.to_string(),
            parent_agent_id: "0".into(),
            status: "completed".into(),
            ..Default::default()
        }).collect());
        let provider = |parent: &str, id: &str| ArchiveTarget::ProviderSubagent {
            parent_agent_id: parent.into(), subagent_id: id.into(),
        };
        assert_eq!(state.pending_subagent_count("0"), 0);
        state.pending_archives.insert(provider("other", "1"));
        state.pending_archives.insert(ArchiveTarget::Agent("1".into()));
        assert_eq!(state.pending_subagent_count("0"), 1);
        for i in 2..=256 {
            state.pending_archives.insert(provider("0", &i.to_string()));
        }
        ARCHIVE_CHECKS.set(0);
        assert_eq!(state.pending_subagent_count("0"), 256);
        assert_eq!(ARCHIVE_CHECKS.get(), 512);
        assert_eq!(state.finished_subagents("0").count(), 255);
        assert_eq!(state.finished_provider_subagents("0").next().unwrap().id, "1");
        assert!(!state.is_archiving_subagent("1", Some("0")));
        assert!(state.is_archiving_subagent("1", None));
    }
}
