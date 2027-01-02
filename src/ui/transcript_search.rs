use super::command_center::Matcher;
use crate::ask::Ask;
use crate::client::UiCommand;
use crate::display::single_line_summary;
use crate::state::{AgentTimeline, AppState, CommandScope, TimelineRowKind};
use crate::time::{Duration, Instant};
use serde::Deserialize;
use std::cmp::Reverse;

const LIMIT: usize = 50;
const CHUNK_BYTES: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Anchor {
    pub epoch: String,
    pub seq: u64,
    pub turn_id: Option<String>,
    pub subagent_id: Option<String>,
    #[serde(skip)]
    pub call_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Session,
    Row(u64),
    Indexed(Anchor),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Hit {
    pub agent_id: String,
    pub target: Target,
    pub snippet: String,
    title: Option<String>,
}

impl Hit {
    pub(super) fn title<'a>(&'a self, state: &'a AppState) -> &'a str {
        state
            .agents
            .get(&self.agent_id)
            .map(|entry| entry.snapshot.display_title())
            .or(self.title.as_deref())
            .filter(|title| !title.is_empty())
            .unwrap_or(&self.agent_id)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexedHit {
    agent_id: String,
    snippet: String,
    title: Option<String>,
    anchor: Option<Anchor>,
    call_id: Option<String>,
}

#[derive(Default, Clone, Debug)]
struct Scan {
    agent: usize,
    row: usize,
    byte: usize,
}

#[derive(Clone, Debug)]
struct PendingJump {
    agent_id: String,
    anchor: Anchor,
    requested_before: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct ConversationSearch {
    generation: u64,
    pub(super) revision: u64,
    pub(super) query: String,
    ready_at: Option<Instant>,
    pending_until: Option<Instant>,
    local: Option<Scan>,
    indexed: bool,
    pub(super) failed: bool,
    pub(super) more: bool,
    matches: Vec<(i32, Hit)>,
    jump: Option<PendingJump>,
}

impl ConversationSearch {
    pub fn clear(&mut self) {
        self.generation += 1;
        self.revision += 1;
        self.query.clear();
        self.ready_at = None;
        self.pending_until = None;
        self.local = None;
        self.failed = false;
        self.more = false;
        self.matches.clear();
    }

    pub fn reset_connection(&mut self) {
        self.clear();
        self.jump = None;
    }

    pub(super) fn hits(&self) -> impl Iterator<Item = &Hit> {
        self.matches.iter().map(|(_, hit)| hit)
    }

    pub(crate) fn answer(&mut self, generation: u64, output: Result<serde_json::Value, String>) {
        if generation != self.generation || self.pending_until.take().is_none() {
            return;
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Reply {
            hits: Vec<IndexedHit>,
            next_cursor: Option<u64>,
        }
        match output
            .ok()
            .and_then(|value| serde_json::from_value::<Reply>(value).ok())
        {
            Some(reply) => {
                self.more = reply.next_cursor.is_some();
                if reply.hits.is_empty() {
                    self.local = Some(Scan::default());
                }
                for hit in reply.hits.into_iter().take(LIMIT) {
                    let target = hit.anchor.map_or(Target::Session, |mut anchor| {
                        anchor.call_id = hit.call_id;
                        Target::Indexed(anchor)
                    });
                    self.add(
                        0,
                        Hit {
                            agent_id: hit.agent_id,
                            snippet: single_line_summary(&hit.snippet, 180),
                            title: hit.title,
                            target,
                        },
                    );
                }
            }
            None => self.fall_back(),
        }
    }

    fn fall_back(&mut self) {
        self.failed = true;
        self.local = Some(Scan::default());
    }

    fn add(&mut self, score: i32, hit: Hit) {
        if let Some(index) = self.matches.iter().position(|(_, existing)| {
            existing.agent_id == hit.agent_id && existing.target == hit.target
        }) {
            if self.matches[index].0 >= score {
                return;
            }
            self.matches.remove(index);
        }
        let at = self
            .matches
            .partition_point(|(existing, _)| Reverse(*existing) <= Reverse(score));
        if at < LIMIT {
            self.matches.insert(at, (score, hit));
            if self.matches.len() > LIMIT {
                self.matches.truncate(LIMIT);
                self.more = true;
            }
            self.revision += 1;
        } else {
            self.more = true;
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.ready_at.is_some() || self.pending_until.is_some() || self.local.is_some()
    }
}

pub(super) fn search_conversations(
    ctx: &egui::Context,
    state: &mut AppState,
    scope: CommandScope,
    query: &str,
) {
    let query = if matches!(scope, CommandScope::All | CommandScope::Conversations) {
        query.trim()
    } else {
        ""
    };
    let indexed =
        state.features().search.transcripts && query.encode_utf16().take(257).count() <= 256;
    let search = &mut state.command_center.conversation_search;
    let now = Instant::now();
    if search.query != query || search.indexed != indexed {
        search.clear();
        search.indexed = indexed;
        if !query.is_empty() {
            search.query.push_str(query);
            search.ready_at = Some(now + Duration::from_millis(250));
        }
    }
    if let Some(at) = search.ready_at {
        if let Some(delay) = at.checked_duration_since(now) {
            ctx.request_repaint_after(delay);
            return;
        }
        search.ready_at = None;
        if indexed {
            search.pending_until = Some(now + Duration::from_secs(10));
            let ask = Ask::SearchTranscripts {
                query: search.query.clone(),
                generation: search.generation,
                limit: LIMIT,
            };
            state.ask(ask);
        } else {
            search.local = Some(Scan::default());
        }
    }
    let search = &mut state.command_center.conversation_search;
    if let Some(deadline) = search.pending_until {
        if let Some(delay) = deadline.checked_duration_since(now) {
            ctx.request_repaint_after(delay);
        } else {
            search.pending_until = None;
            search.fall_back();
        }
    }
    if let Some(scan) = search.local.take() {
        search.local = scan_loaded(&state.sorted_agent_ids, &state.timelines, search, scan);
        if search.local.is_some() {
            ctx.request_repaint();
        }
    }
}

fn scan_loaded(
    agents: &[String],
    timelines: &std::collections::HashMap<String, AgentTimeline>,
    search: &mut ConversationSearch,
    mut scan: Scan,
) -> Option<Scan> {
    let deadline = Instant::now() + Duration::from_micros(200);
    let mut matcher = Matcher::new(&search.query);
    // A fixed cap also bounds work when the frame clock has coarse resolution.
    for _ in 0..64 {
        let agent = agents.get(scan.agent)?;
        let row = timelines.get(agent).filter(|tl| tl.loaded).and_then(|tl| {
            tl.rows
                .len()
                .checked_sub(scan.row + 1)
                .and_then(|idx| tl.rows.get(idx))
        });
        if let Some(row) = row {
            let text = match &row.kind {
                TimelineRowKind::User { text, .. } => text,
                TimelineRowKind::Assistant { md, .. } | TimelineRowKind::Reasoning { md, .. } => {
                    &md.source
                }
                TimelineRowKind::ToolCall { summary, name, .. } => {
                    if summary.is_empty() {
                        name
                    } else {
                        summary
                    }
                }
                _ => "",
            };
            let start = text.floor_char_boundary(scan.byte.min(text.len()));
            let end = text.floor_char_boundary((start + CHUNK_BYTES).min(text.len()));
            if let Some((score, marked)) = matcher.score(&text[start..end])
                && let Some(&first) = marked.first()
            {
                let snippet = build_snippet(&text[start..end], first, start > 0);
                search.add(
                    score,
                    Hit {
                        agent_id: agent.clone(),
                        target: Target::Row(row.id),
                        snippet,
                        title: None,
                    },
                );
            }
            if end == text.len() {
                scan.row += 1;
                scan.byte = 0;
            } else {
                // Preserve ordinary phrase matches spanning two adjacent chunks.
                scan.byte = end - 512;
            }
        } else {
            scan.agent += 1;
            scan.row = 0;
            scan.byte = 0;
        }
        if Instant::now() >= deadline {
            break;
        }
    }
    Some(scan)
}

/// Extracts a clean single-line snippet around `match_char`, aligning to a word boundary and
/// prepending an ellipsis when the snippet starts mid-text.
fn build_snippet(chunk: &str, match_char: usize, chunk_starts_mid_text: bool) -> String {
    let mut skip = match_char.saturating_sub(24);
    let trimmed_start = skip > 0 || chunk_starts_mid_text;
    if skip > 0 {
        let iter = chunk.chars().enumerate().skip(skip);
        let starts_mid_word = chunk
            .chars()
            .nth(skip - 1)
            .is_some_and(|prev| !prev.is_whitespace());
        if starts_mid_word {
            // Advance past the leading partial word when whitespace appears before the match.
            if let Some((ws_idx, _)) = iter
                .take(match_char.saturating_sub(skip))
                .find(|(_, ch)| ch.is_whitespace())
            {
                skip = ws_idx + 1;
            }
        }
    }
    let body: String = chunk.chars().skip(skip).take(180).collect();
    let clean = single_line_summary(&body, 180);
    if trimmed_start && !clean.is_empty() && !clean.starts_with('…') {
        format!("…{clean}")
    } else {
        clean
    }
}

pub(super) fn id_score(query: &str, id: &str) -> Option<i32> {
    if query.is_empty() || query.len() > id.len() {
        return None;
    }
    if id.eq_ignore_ascii_case(query) {
        return Some(10_000);
    }
    id.as_bytes()
        .windows(query.len())
        .position(|part| part.eq_ignore_ascii_case(query.as_bytes()))
        .map(|at| if at == 0 { 2_000 } else { 1_500 })
}

pub(super) fn open_hit(state: &mut AppState, hit: Hit) {
    state.pending_timeline_jump = None;
    state.command_center.conversation_search.jump = None;
    if !state.agents.contains_key(&hit.agent_id) {
        state.send_cmd(UiCommand::FetchAgent {
            agent_id: hit.agent_id.clone(),
        });
    }
    state.select_agent(hit.agent_id.clone());
    state.focus_composer = false;
    state.find = Default::default();
    match hit.target {
        Target::Session => {}
        Target::Row(row) => state.jump_to_timeline_row(&hit.agent_id, row),
        Target::Indexed(anchor) => {
            if let Some(subagent) = anchor.subagent_id.clone() {
                state.open_provider_subagent(hit.agent_id.clone(), subagent);
            }
            state.command_center.conversation_search.jump = Some(PendingJump {
                agent_id: hit.agent_id,
                anchor,
                requested_before: None,
            });
        }
    }
}

pub(super) enum Jump {
    Row(u64),
    Backfill,
    Unavailable,
}

pub(super) fn resolve_jump(
    search: &mut ConversationSearch,
    timeline: &AgentTimeline,
    agent_id: &str,
    subagent_id: Option<&str>,
) -> Option<Jump> {
    let jump = search.jump.as_mut()?;
    let anchor = &jump.anchor;
    if jump.agent_id != agent_id || anchor.subagent_id.as_deref() != subagent_id {
        return None;
    }
    if let Some(row) = timeline.transcript_anchor_row(
        &anchor.epoch,
        anchor.seq,
        anchor.turn_id.as_deref(),
        anchor.call_id.as_deref(),
    ) {
        search.jump = None;
        return Some(Jump::Row(row));
    }
    if !timeline.loaded || timeline.is_fetching() || timeline.is_fetching_older() {
        return None;
    }
    if timeline.error.is_none()
        && let Some(before) = timeline.transcript_anchor_before(&anchor.epoch, anchor.seq)
        && jump.requested_before != Some(before)
    {
        jump.requested_before = Some(before);
        return Some(Jump::Backfill);
    }
    search.jump = None;
    Some(Jump::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::TimelineItem;
    use serde_json::json;

    #[test]
    fn exact_id_outranks_prefix_and_infix_without_fuzzy_id_matches() {
        assert!(id_score("ABC", "abc") > id_score("abc", "abcdef"));
        assert!(id_score("abc", "abcdef") > id_score("abc", "12abcdef"));
        assert_eq!(id_score("af", "abcdef"), None);
        assert_eq!(id_score("京", "東京"), Some(1_500));
        assert_eq!(id_score("", "abc"), None);
    }

    #[test]
    fn loaded_search_matches_multilingual_text_and_keeps_the_row_anchor() {
        let mut timeline = AgentTimeline::new("agent");
        timeline.loaded = true;
        timeline.push_item(
            TimelineItem::AssistantMessage {
                text: "Équipe 東京部署 finished".into(),
                message_id: None,
            },
            "",
            Some(42),
        );
        let row = timeline.rows[0].id;
        let timelines = [("agent".into(), timeline)].into_iter().collect();
        for query in ["équi", "京部", "東部"] {
            let mut search = ConversationSearch {
                query: query.into(),
                ..Default::default()
            };
            let mut scan = Some(Scan::default());
            while let Some(next) = scan {
                scan = scan_loaded(&["agent".into()], &timelines, &mut search, next);
            }
            let hit = search.hits().next().expect(query);
            assert_eq!(hit.target, Target::Row(row));
            assert_eq!(hit.agent_id, "agent");
            let (_, mut state) = crate::ui::tests::test_ctx_and_state();
            open_hit(&mut state, hit.clone());
            assert_eq!(state.selected_agent_id.as_deref(), Some("agent"));
            assert_eq!(state.pending_timeline_jump, Some(("agent".into(), row)));
        }
    }

    #[test]
    fn indexed_search_discards_stale_replies_and_falls_back_on_error() {
        let mut search = ConversationSearch {
            generation: 2,
            pending_until: Some(Instant::now()),
            ..Default::default()
        };
        let answer = json!({
            "hits": [{
                "agentId": "a", "title": null, "kind": "assistant_message",
                "snippet": "Deployment", "callId": "call-42", "anchor": {
                    "epoch": "e", "seq": 42, "turnId": "turn-1", "subagentId": null
                }
            }],
            "nextCursor": null
        });
        search.answer(1, Ok(answer.clone()));
        assert!(search.hits().next().is_none());
        search.answer(2, Ok(answer));
        let hit = search.hits().next().unwrap();
        assert!(
            matches!(&hit.target, Target::Indexed(anchor) if anchor.seq == 42 && anchor.call_id.as_deref() == Some("call-42"))
        );
        search.clear();
        search.pending_until = Some(Instant::now());
        search.answer(3, Err("Unavailable".into()));
        assert!(search.local.is_some());
    }

    #[test]
    fn mid_text_snippets_align_to_word_boundary_with_leading_ellipsis() {
        let text = "This introductory sentence explains why the configuration pipeline failed during deployment.";
        let match_at = text.find("pipeline").unwrap();
        let snippet = build_snippet(text, match_at, false);
        assert!(snippet.starts_with('…'), "expected leading ellipsis: {snippet:?}");
        assert!(
            snippet.contains("configuration pipeline failed"),
            "expected whole word before match: {snippet:?}"
        );
        assert!(!snippet.starts_with("…onfiguration"), "should not cut mid-word: {snippet:?}");

        let start_snippet = build_snippet("Deployment finished cleanly", 0, false);
        assert_eq!(start_snippet, "Deployment finished cleanly");
    }

    #[test]
    fn local_search_sets_more_when_matches_exceed_limit() {
        let mut timeline = AgentTimeline::new("agent");
        timeline.loaded = true;
        for i in 0..(LIMIT + 5) {
            timeline.push_item(
                TimelineItem::AssistantMessage {
                    text: format!("Deployment check {i}"),
                    message_id: None,
                },
                "",
                Some(i as u64),
            );
        }
        let timelines = [("agent".into(), timeline)].into_iter().collect();
        let mut search = ConversationSearch {
            query: "Deployment".into(),
            ..Default::default()
        };
        let mut scan = Some(Scan::default());
        while let Some(next) = scan {
            scan = scan_loaded(&["agent".into()], &timelines, &mut search, next);
        }
        assert_eq!(search.hits().count(), LIMIT);
        assert!(search.more, "exceeding LIMIT in local search must flag more");
    }
}
