#[cfg(test)]
mod tests;

use super::{AgentTimeline, Agents, AppState, Reading, reading_key};
use crate::client::{TimelinePage, UiCommand};
use crate::session::recall;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use crate::time::{Duration, Instant};

/// History page size.
const TIMELINE_PAGE: u32 = 100;
const AHEAD: usize = 48;
const CACHE_WARMUP_MAX: usize = 128;

/// Keep only the best ranks. Listed IDs are unique, so even if some are already in the
/// workspace warmup, those duplicates have already filled their slots.
fn first_candidates<T: Ord>(ranks: impl Iterator<Item = T>) -> Vec<T> {
    let limit = CACHE_WARMUP_MAX.max(AHEAD);
    let mut next = BinaryHeap::with_capacity(ranks.size_hint().1.unwrap_or(limit).min(limit));
    for rank in ranks {
        if next.len() < limit {
            next.push(rank);
        } else if let Some(mut worst) = next.peek_mut()
            && rank < *worst
        {
            *worst = rank;
        }
    }
    next.into_sorted_vec()
}

/// Leave the open tabs in their original order, including any duplicates. Only the
/// additional subscriptions need deduplication.
fn subscription_ids<'a>(open: &'a [String], extra: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut added = Vec::new();
    let mut seen = HashSet::new();
    for (i, id) in extra.enumerate() {
        // Most calls add at most a split pane or two.
        if i == 8 {
            seen.extend(open.iter().map(String::as_str));
            seen.extend(added.iter().copied());
        }
        let new = if i < 8 {
            !open.iter().any(|tab| tab == id) && !added.contains(&id)
        } else {
            seen.insert(id)
        };
        if new {
            added.push(id);
        }
    }
    let mut ids = Vec::with_capacity(open.len() + added.len());
    ids.extend_from_slice(open);
    ids.extend(added.into_iter().map(str::to_owned));
    ids
}

/// Only a loaded but stale conversation needs a tab lookup. Tabs may have changed
/// since the queue was built, so share the index only while draining it here.
fn next_prefetch<'a>(
    queue: &mut VecDeque<String>,
    agents: &Agents,
    timelines: &HashMap<String, AgentTimeline>,
    tabs: impl Iterator<Item = &'a String> + Clone,
) -> Option<String> {
    if queue.is_empty() || timelines.values().any(AgentTimeline::is_actively_fetching) {
        return None;
    }
    let mut checks = 0;
    let mut index = None;
    while let Some(id) = queue.pop_front() {
        if let Some(tl) = timelines.get(&id).filter(|tl| tl.loaded) {
            if tl.current {
                continue;
            }
            checks += 1;
            let open = if checks <= 8 {
                tabs.clone().any(|tab| *tab == id)
            } else {
                index.get_or_insert_with(|| tabs.clone().collect::<HashSet<_>>()).contains(&id)
            };
            if !open {
                continue;
            }
        }
        if agents.contains_key(&id) {
            return Some(id);
        }
    }
    None
}

impl AppState {
    /// Has the daemon send what changes in every open tab, split pane, and broadcast target, and in
    /// what Vibe Mode follows.
    pub fn subscribe_timelines(&self) {
        self.subscribe_with_broadcast(|id| self.agents.contains_key(id));
    }

    /// Newly installed targets have already been checked against the current agent list.
    pub(super) fn subscribe_with_broadcast(&self, known: impl Fn(&str) -> bool) {
        let split = self.split_visible_agents();
        let broadcast = if self.broadcast.active && self.broadcast.targets != self.open_tabs {
            self.broadcast.targets.as_slice()
        } else {
            &[]
        };
        let targets = broadcast.iter().filter(|id| known(id));
        let extra = split.iter().chain(targets).chain(&self.vibe.following)
            .map(String::as_str).chain(self.arena.followed()).chain(self.pinned_manager_agent());
        let agent_ids = subscription_ids(&self.open_tabs, extra);
        self.send_cmd(UiCommand::SubscribeTimelines { agent_ids });
    }

    pub(crate) fn timeline_cache_stats(
        &self,
    ) -> Option<(crate::timeline_cache::CacheStats, [usize; 4])> {
        self.timeline_cache.as_ref().map(|worker| worker.stats())
    }

    pub(crate) fn timeline_query_stats(&self) -> crate::timeline_cache::QueryStats {
        self.timeline_cache
            .as_ref()
            .map_or_else(Default::default, |worker| worker.query_stats())
    }

    fn ensure_timeline_cache(&mut self) -> Option<&crate::timeline_cache::TimelineCacheWorker> {
        #[cfg(any(target_os = "ios", target_os = "android"))]
        if !self.mobile_connection.cache_address {
            return None;
        }
        #[cfg(not(test))]
        if self.timeline_cache.is_none() && !self.daemon_url.is_empty() {
            self.timeline_cache = Some(crate::timeline_cache::TimelineCacheWorker::spawn(
                self.daemon_url.clone(),
            ));
        }
        self.timeline_cache.as_ref()
    }

    fn timeline_fetch_limit(agent_id: &str) -> u32 {
        let read = recall::<Reading>(&reading_key(agent_id)).map_or(0, |r| r.rows);
        TIMELINE_PAGE.saturating_add(u32::try_from(read).unwrap_or(u32::MAX))
    }

    pub(super) fn sync_timeline_cache_daemon(&mut self, server_id: Option<String>) {
        let url = self.daemon_url.clone();
        if let Some(worker) = self.ensure_timeline_cache() {
            worker.set_daemon(url, server_id);
        }
    }

    pub(super) fn request_cached_timeline(&mut self, agent_id: &str) {
        let url = self.daemon_url.clone();
        let limit = Self::timeline_fetch_limit(agent_id);
        if let Some(worker) = self.ensure_timeline_cache() {
            worker.request_urgent(url, agent_id.to_owned(), limit);
        }
    }

    pub(super) fn persist_cached_timeline(&mut self, agent_id: &str, page: &TimelinePage) {
        let url = self.daemon_url.clone();
        if let Some(worker) = self.ensure_timeline_cache() {
            worker.persist_page(&url, agent_id, page);
        }
    }

    pub(super) fn evict_cached_timeline(&mut self, agent_id: &str) {
        let url = self.daemon_url.clone();
        if let Some(worker) = self.timeline_cache.as_ref() {
            worker.evict(url, agent_id.to_owned());
        }
    }

    fn warm_requests<'a>(&self, ids: impl Iterator<Item = &'a String>) -> Vec<(String, u32)> {
        let request = |id: &String| (id.clone(), Self::timeline_fetch_limit(id));
        if self.timelines.is_empty() {
            return ids.map(request).collect();
        }
        ids.filter(|id| !self.timelines.get(*id).is_some_and(|tl| tl.loaded)).map(request).collect()
    }

    /// Pre-warms restored conversations from local SQLite / disk cache before the daemon connects.
    pub fn warm_restored_timelines(&mut self) {
        let mut urgent = Vec::new();
        if let Some(id) = self.selected_agent_id.clone() {
            urgent.push(id);
        }
        for id in self.split_visible_agents() {
            if !urgent.contains(&id) {
                urgent.push(id);
            }
        }
        for id in urgent.iter().rev() {
            if !self.timelines.get(id).is_some_and(|tl| tl.loaded) {
                self.request_cached_timeline(id);
            }
        }
        let open = self.warm_requests(self.open_tabs.iter().filter(|id| !urgent.contains(id)));
        if !open.is_empty() {
            let url = self.daemon_url.clone();
            if let Some(worker) = self.ensure_timeline_cache() {
                worker.enqueue_warmup(&url, open);
            }
        }
    }

    pub fn warm_workspace_timelines(&mut self, workspace_id: &str) {
        let agents = self.warm_requests(self.agents_in(workspace_id).iter());
        if !agents.is_empty() {
            let url = self.daemon_url.clone();
            if let Some(worker) = self.ensure_timeline_cache() {
                worker.enqueue_warmup(&url, agents);
            }
        }
    }

    pub(super) fn poll_timeline_cache(&mut self, ctx: &egui::Context, max_budget: Duration) -> bool {
        let Some(worker) = self.timeline_cache.as_ref() else {
            return false;
        };
        worker.bind_ctx(ctx);
        let start = Instant::now();
        let mut changed = false;
        let mut count = 0usize;
        const MAX_HITS_PER_FRAME: usize = 16;
        while count < MAX_HITS_PER_FRAME {
            let Some(hit) = self.timeline_cache.as_ref().and_then(|w| w.try_recv()) else {
                break;
            };
            count += 1;
            if hit.server_key != self.daemon_url {
                continue;
            }
            let tl = self
                .timelines
                .entry(hit.agent_id.clone())
                .or_insert_with(|| AgentTimeline::new(&hit.agent_id));
            if tl.apply_cached(&hit.agent_id, hit.timeline) {
                changed = true;
                self.note_history(&hit.agent_id);
            }
            if start.elapsed() >= max_budget {
                ctx.request_repaint();
                break;
            }
        }
        if count >= MAX_HITS_PER_FRAME {
            ctx.request_repaint();
        }
        changed
    }

    /// Loads history tail back to user's saved reading position.
    pub fn fetch_timeline(&mut self, agent_id: &str) {
        self.fetch_timeline_tail(agent_id, Self::timeline_fetch_limit(agent_id), false);
    }

    pub(super) fn fetch_hover_timeline(&mut self, agent_id: &str) {
        self.fetch_timeline_tail(agent_id, TIMELINE_PAGE, true);
    }

    pub(super) fn hover_timeline_needs_restore(agent_id: &str) -> bool {
        Self::timeline_fetch_limit(agent_id) > TIMELINE_PAGE
    }

    fn fetch_timeline_tail(&mut self, agent_id: &str, limit: u32, hover: bool) {
        let tl = self
            .timelines
            .entry(agent_id.to_owned())
            .or_insert_with(|| AgentTimeline::new(agent_id));
        tl.fetching = true;
        tl.fetching_since = Some(Instant::now());
        tl.error = None;
        self.changes.rows(agent_id, 0);
        self.send_cmd(UiCommand::FetchTimeline {
            agent_id: agent_id.to_owned(),
            before: None,
            limit,
            hover,
        });
    }

    /// Loads the next older page if available.
    pub fn fetch_older(&mut self, agent_id: &str) {
        if let Some(tl) = self.timelines.get_mut(agent_id)
            && !tl.fetching
            && !tl.fetching_older
            && let Some(before) = tl.older.clone()
        {
            tl.fetching_older = true;
            self.send_cmd(UiCommand::FetchTimeline {
                agent_id: agent_id.to_owned(),
                before: Some(before),
                limit: TIMELINE_PAGE,
                hover: false,
            });
        }
    }

    /// The daemon loads open tabs first, then agents by status and recency. The local cache
    /// also warms the active workspace ahead of ranked agents. Both keep all open tabs.
    fn timeline_queues(&self) -> (VecDeque<String>, Vec<(String, u32)>) {
        let mut seen = HashSet::with_capacity(self.open_tabs.len().max(CACHE_WARMUP_MAX));
        let mut warm_ids: Vec<_> = self.open_tabs.iter().filter(|id| seen.insert(*id)).collect();
        let next = first_candidates(
            self.listed_agent_ids
                .iter()
                .filter(|id| !seen.contains(id))
                .filter_map(|id| self.agents.get(id))
                .map(|a| (a.snapshot.agent_status(), std::cmp::Reverse(a.updated_secs), &a.snapshot.id)),
        );
        let workspace = self.selected_workspace_id.as_deref().map_or(&[][..], |ws| self.agents_in(ws));
        for id in workspace.iter().chain(next.iter().map(|(.., id)| *id)) {
            if warm_ids.len() >= CACHE_WARMUP_MAX {
                break;
            }
            if seen.insert(id) {
                warm_ids.push(id);
            }
        }
        let warm_batch = self.warm_requests(warm_ids.into_iter());
        let next = next.into_iter().take(AHEAD).map(|(.., id)| id);
        (self.open_tabs.iter().chain(next).cloned().collect(), warm_batch)
    }

    pub(super) fn queue_timelines(&mut self) {
        let (next, warm_batch) = self.timeline_queues();
        self.timelines_to_load = next;
        if !warm_batch.is_empty() {
            let url = self.daemon_url.clone();
            if let Some(worker) = self.ensure_timeline_cache() {
                worker.enqueue_warmup(&url, warm_batch);
            }
        }

        self.load_next_timeline();
    }

    /// Prefetches one queued chat at a time so newly opened chats don't wait.
    pub(super) fn load_next_timeline(&mut self) {
        if let Some(id) = next_prefetch(
            &mut self.timelines_to_load,
            &self.agents,
            &self.timelines,
            self.open_tabs.iter(),
        ) {
            self.fetch_timeline(&id);
        }
    }

    pub fn load_preview(&mut self, id: &str) {
        if !self.timelines.get(id).is_some_and(|tl| tl.loaded || tl.is_actively_fetching()) {
            self.fetch_timeline(id);
        }
    }
}
