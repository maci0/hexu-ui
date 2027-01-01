//! What the agent graph knows: how long the history of each agent is, who wrote to whom and when,
//! and where every agent stands. `ui::agent_graph` draws it.
//!
//! Projects are star systems on a disc around the user. Layout happens on the disc (`x` and `z`),
//! and `y` only lifts agents off it, so 2D is the same picture seen from above.

use crate::compaction;
use crate::protocol::{AgentStatus, ProviderSubagentDescriptor, TimelineCursor};
use crate::session::state_dir;
use crate::state::AgentEntry;
use crate::tracked::{Agents, ProviderSubagents};
use crossbeam_channel::TryRecvError;
use egui::Color32;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::cell::Cell;
use std::ops::{Add, Mul, Sub};
use crate::time::{Duration, Instant};
use store::{Kept, Memory, Recalled};

mod store;

/// Histories read at the same time.
const READERS: usize = 3;
/// How long after a read the history of a working agent is read again.
const REREAD: Duration = Duration::from_secs(4);
/// How long after nothing was to be read the clock alone is no reason to look again.
const LOOK_AGAIN: Duration = Duration::from_millis(250);
/// Lookback window for re-listing agents (absorbs clock skew).
const LOOK_BACK: i64 = 24 * 3600;
/// Points kept of how a history grew.
const GROWTH_POINTS: usize = 96;
/// Room around the user that systems stay out of.
pub const CORE_RADIUS: f32 = 46.0;
/// Bars of the time line.
pub const BUCKETS: usize = 160;
/// Below this the layout rests.
const REST: f32 = 0.02;
/// At most this many steps push overlapping agents apart after a change.
const SPREAD_STEPS: u16 = 200;
/// Entries reserved per agent so short histories grow in place.
const ROOM_ENTRIES: u64 = 1000;
/// How fast agents and projects follow the layout.
const FOLLOW: f32 = 3.2;

/// The tool calls that the daemon writes when a watched agent changes. They name it by title.
const REPORTS: [&str; 4] =
    ["agent_finished", "agent_errored", "agent_needs_permission", "agent_closed"];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    pub fn dot(self, other: Self) -> f32 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    pub fn length(self) -> f32 {
        self.dot(self).sqrt()
    }

    pub fn lerp(self, to: Self, t: f32) -> Self {
        self + (to - self) * t
    }
}

impl Add for Vec3 {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}

impl Sub for Vec3 {
    type Output = Self;
    fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}

impl Mul<f32> for Vec3 {
    type Output = Self;
    fn mul(self, k: f32) -> Self {
        Self::new(self.x * k, self.y * k, self.z * k)
    }
}

/// Deterministic `[0, 1]` value from `seed`.
pub fn chance(seed: u32) -> f32 {
    let mut x = seed.wrapping_mul(0x9E37_79B9) ^ 0x5bd1_e995;
    x ^= x >> 15;
    x = x.wrapping_mul(0x85eb_ca6b);
    x ^= x >> 13;
    (x % 10_007) as f32 / 10_006.0
}

fn seed_of(id: &str) -> u32 {
    id.bytes().fold(2_166_136_261, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(16_777_619))
}

fn seconds(iso: &str) -> Option<i64> {
    iso.parse::<jiff::Timestamp>().ok().map(jiff::Timestamp::as_second)
}

/// The writer of a message.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Speaker {
    /// The person who uses hexu.
    You,
    Agent(String),
    /// Reports carry the agent's title, or its ID when it has none.
    Titled(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Talk {
    pub from: Speaker,
    /// Unix seconds.
    pub at: i64,
    /// The start of the message on one line.
    pub text: String,
}

/// Graph metrics extracted from one history page.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryRead {
    /// Entries in the whole history.
    pub entries: u64,
    /// The page follows the cursor it was asked for, and does not stand on its own.
    #[serde(skip)]
    pub continues: bool,
    /// Unix seconds, and the entries there were by then.
    pub growth: Vec<(i64, u64)>,
    #[serde(skip)]
    pub talks: Vec<Talk>,
    pub end: Option<TimelineCursor>,
    pub has_newer: bool,
    /// Messages before the page are not counted.
    pub has_older: bool,
}

impl HistoryRead {
    /// Parses `fetch_agent_timeline_response` payload (`None` on error).
    pub fn from_page(payload: &Value) -> Option<Self> {
        if payload.get("error").is_some_and(|error| !error.is_null()) {
            return None;
        }
        let flag = |key: &str| payload.get(key).and_then(Value::as_bool).unwrap_or(false);
        let mut read = Self {
            entries: payload.get("window")?.get("maxSeq")?.as_u64()?,
            continues: payload.get("direction").and_then(Value::as_str) == Some("after")
                && !flag("reset"),
            end: payload.get("endCursor").and_then(|c| serde::Deserialize::deserialize(c).ok()),
            has_newer: flag("hasNewer"),
            has_older: flag("hasOlder"),
            ..Self::default()
        };
        for entry in payload.get("entries")?.as_array()? {
            let Some(at) = entry.get("timestamp").and_then(Value::as_str).and_then(seconds) else {
                continue;
            };
            if let Some(seq) = entry.get("seqEnd").and_then(Value::as_u64) {
                read.growth.push((at, seq));
            }
            if let Some(talk) = entry.get("item").and_then(|item| talk(item, at)) {
                read.talks.push(talk);
            }
        }
        tidy(&mut read.growth);
        Some(read)
    }

    /// Reads a decoded hexu `FetchTimelineResponse` without building a JSON DOM.
    pub fn from_tp_page(
        entries: &[crate::protocol::TimelineEntryPayload],
        continues: bool,
        end: Option<TimelineCursor>,
        has_newer: bool,
        has_older: bool,
        window_max_seq: Option<u64>,
    ) -> Option<Self> {
        let mut read = Self {
            entries: window_max_seq?,
            continues,
            end,
            has_newer,
            has_older,
            ..Self::default()
        };
        for entry in entries {
            let Some(at) = seconds(&entry.timestamp) else {
                continue;
            };
            read.growth.push((at, entry.seq_end));
            if let Some(t) = talk_from_item(&entry.item, at) {
                read.talks.push(t);
            }
        }
        tidy(&mut read.growth);
        Some(read)
    }
}

fn talk_from_item(item: &crate::protocol::TimelineItem, at: i64) -> Option<Talk> {
    let summary = |s: &str| crate::display::single_line_summary(s, 160);
    match item {
        crate::protocol::TimelineItem::UserMessage { text, .. } => {
            Some(Talk { from: Speaker::You, at, text: summary(text) })
        }
        crate::protocol::TimelineItem::ToolCall { name, detail, .. } => {
            let detail = detail.as_ref()?;
            let title = detail.label.as_deref()?;
            REPORTS.contains(&name.as_str()).then(|| Talk {
                from: Speaker::Titled(title.to_owned()),
                at,
                text: summary(detail.text.as_deref().unwrap_or("")),
            })
        }
        _ => None,
    }
}

fn talk(item: &Value, at: i64) -> Option<Talk> {
    let text = |value: Option<&Value>| {
        crate::display::single_line_summary(value.and_then(Value::as_str).unwrap_or(""), 160)
    };
    match item.get("type")?.as_str()? {
        "user_message" => Some(Talk { from: Speaker::You, at, text: text(item.get("text")) }),
        "tool_call" => {
            if let Some(message) = item.get("agentMessage").filter(|m| m.is_object()) {
                let id = message.get("sender")?.get("id")?.as_str()?;
                return Some(Talk {
                    from: Speaker::Agent(id.to_owned()),
                    at,
                    text: text(message.get("text")),
                });
            }
            let name = item.get("name")?.as_str()?;
            let detail = item.get("detail")?;
            let title = detail.get("label").and_then(Value::as_str)?;
            REPORTS.contains(&name).then(|| Talk {
                from: Speaker::Titled(title.to_owned()),
                at,
                text: text(detail.get("text")),
            })
        }
        _ => None,
    }
}

/// Sort points and keep counts nondecreasing despite clock jumps and late entries. Halve until they fit,
/// preserving endpoints.
fn tidy(points: &mut Vec<(i64, u64)>) {
    points.sort_unstable();
    let mut most = 0;
    for (_, entries) in points.iter_mut() {
        most = most.max(*entries);
        *entries = most;
    }
    while points.len() > GROWTH_POINTS {
        let last = points.len() - 1;
        let mut at = 0;
        points.retain(|_| {
            at += 1;
            (at - 1) % 2 == 0 || at - 1 == last
        });
    }
}

/// The messages of one sender to one agent.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Heard {
    times: Vec<i64>,
    /// The start of the newest message, and when it was written.
    text: String,
    said: i64,
}

#[derive(Clone, Debug)]
struct History {
    /// Without its messages, which are in `heard`.
    read: HistoryRead,
    heard: BTreeMap<Speaker, Heard>,
    /// Agent's last activity timestamp when requested.
    of: i64,
    at: Instant,
}

impl History {
    fn new(read: HistoryRead, of: i64, at: Instant) -> Self {
        let mut history = Self { read, heard: BTreeMap::new(), of, at };
        let talks = std::mem::take(&mut history.read.talks);
        history.hear(talks);
        history
    }

    fn hear(&mut self, talks: Vec<Talk>) {
        for Talk { from, at, text } in talks {
            let new = || Heard { times: Vec::new(), text: String::new(), said: i64::MIN };
            let heard = self.heard.entry(from).or_insert_with(new);
            heard.times.push(at);
            if at >= heard.said {
                (heard.text, heard.said) = (text, at);
            }
        }
    }
}

/// The revisions of the agents and of the graph.
type Source = (u64, u64);
/// The time, whether archived agents are hidden, and the only project to show.
type Asked = (i64, bool, Option<usize>);

/// Graph state and the resulting galaxy layout.
#[derive(Default)]
pub struct AgentGraph {
    pub archived: HashMap<String, AgentEntry>,
    /// All read agents (retained after the server stops listing them).
    known: HashMap<String, AgentEntry>,
    /// The daemon whose agents these are.
    server: Option<String>,
    memory: Option<Memory>,
    is_recalling: bool,
    /// True once the server lists non-archived agents.
    is_listed: bool,
    /// Last full archive listing (Unix seconds) and when it was requested.
    looked: Option<i64>,
    asked: i64,
    archive_asked: bool,
    histories: HashMap<String, History>,
    /// Pending history reads and each agent’s last activity when requested.
    reading: HashMap<String, i64>,
    /// Changes with every read.
    revision: u64,
    /// Messages that came while the graph was open.
    arrivals: Vec<(Speaker, String)>,
    /// Last galaxy sync time and duration.
    synced: Option<(Instant, Duration)>,
    /// What `archived`, the galaxy and `progress` were last made from. The galaxy also shows provider
    /// subagents, by their revision.
    listed_from: Option<Source>,
    synced_from: Option<(Source, u64)>,
    progress: Cell<Option<(Source, (usize, usize))>>,
    /// When no history was to be read, and what that was found from.
    all_read: Option<(Source, Instant)>,
    pub galaxy: Galaxy,
    pub view: crate::ui::agent_graph::View,
}

impl AgentGraph {
    /// Drops the agents of a daemon, but not what is kept about them.
    pub fn reset_host(&mut self) {
        self.view.invalidate_roster();
        *self = Self { view: std::mem::take(&mut self.view), ..Self::default() };
    }

    /// Reads what was learned earlier about the agents of `server`. Returns whether that is done.
    pub fn recall(&mut self, server: &str, ctx: &egui::Context) -> bool {
        if self.server.as_deref() != Some(server) {
            if self.server.is_some() {
                self.reset_host();
            }
            self.server = Some(server.to_owned());
            // Tests would change what the app of this user has saved.
            let dir = state_dir().filter(|_| !cfg!(test) && !server.is_empty());
            self.memory = dir.and_then(|dir| Memory::open(&dir, server, ctx));
            self.is_recalling = self.memory.is_some();
        }
        let Some(memory) = self.memory.as_ref().filter(|_| self.is_recalling) else {
            return true;
        };
        match memory.recalled.try_recv() {
            Ok(recalled) => self.take(recalled),
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => {}
        }
        self.is_recalling = false;
        true
    }

    fn take(&mut self, recalled: Recalled) {
        self.looked = recalled.looked;
        for (entry, history) in recalled.agents {
            if let Some(history) = history {
                self.histories.entry(entry.snapshot.id.clone()).or_insert(history);
            }
            self.known.entry(entry.snapshot.id.clone()).or_insert(entry);
        }
        self.revision += 1;
    }

    /// The server has listed the agents that are not archived, so others that are known are.
    pub fn agents_listed(&mut self) {
        self.is_listed = true;
        self.revision += 1;
    }

    /// Monotonic counter bumped whenever archived or known agents change.
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Syncs `archived` with `known` and `agents` without rebuilding the 3D galaxy layout.
    pub fn sync_archived(&mut self, agents: &Agents) {
        if self.listed_from == Some(self.source(agents)) {
            return;
        }
        let before = self.archived.len();
        self.archived.retain(|id, _| !agents.contains_key(id));
        if self.is_listed {
            for (id, entry) in self.known.iter().filter(|(id, _)| !agents.contains_key(*id)) {
                if !self.archived.contains_key(id) {
                    self.archived.insert(id.clone(), entry.clone());
                }
            }
        }
        if self.archived.len() != before {
            self.revision += 1;
        }
        self.listed_from = Some(self.source(agents));
    }

    const fn source(&self, agents: &Agents) -> Source {
        (agents.revision(), self.revision)
    }

    /// Whether the archived agents are still to be asked for.
    pub fn wants_archive(&mut self) -> bool {
        self.asked = jiff::Timestamp::now().as_second();
        !std::mem::replace(&mut self.archive_asked, true)
    }

    /// Archived agents that were active after this may be unknown here.
    pub fn archive_since(&self) -> Option<i64> {
        Some(self.looked? - LOOK_BACK)
    }

    pub fn add_archived(&mut self, list: impl IntoIterator<Item = AgentEntry>) {
        let mut kept: Vec<Kept> = Vec::new();
        for entry in list {
            let known = store::retired(&entry);
            kept.push((known.clone(), None));
            self.known.insert(entry.snapshot.id.clone(), known);
            self.archived.insert(entry.snapshot.id.clone(), entry);
        }
        if let Some(memory) = &self.memory {
            memory.keep(kept);
        }
        self.revision += 1;
    }

    /// All archived agents that can be new were added.
    pub fn archive_listed(&mut self) {
        self.looked = Some(self.asked);
        if let Some(memory) = &self.memory {
            memory.looked(self.asked);
        }
    }

    /// Saves what is known about an agent.
    pub fn keep(&mut self, agents: &HashMap<String, AgentEntry>, id: &str) {
        let Some(kept) = self.kept(agents, id) else { return };
        self.known.insert(id.to_owned(), kept.0.clone());
        if let Some(memory) = &self.memory {
            memory.keep(vec![kept]);
        }
    }

    fn kept(&self, agents: &HashMap<String, AgentEntry>, id: &str) -> Option<Kept> {
        // Retry unreadable histories on the next pass.
        let history = self.histories.get(id).filter(|history| history.read.entries > 0);
        Some((store::retired(self.entry(agents, id)?), history.cloned()))
    }

    /// Answers that were on their way are lost.
    pub fn disconnected(&mut self) {
        self.reading.clear();
        self.all_read = None;
        self.archive_asked = false;
    }

    pub fn learn(&mut self, agent_id: String, read: Option<HistoryRead>) {
        let of = self.reading.remove(&agent_id).unwrap_or(0);
        let at = Instant::now();
        self.revision += 1;
        let Some(mut read) = read else {
            // Mark read to avoid immediate retry.
            let new = || History::new(HistoryRead::default(), of, at);
            let known = self.histories.entry(agent_id).or_insert_with(new);
            (known.of, known.at) = (of, at);
            return;
        };
        // Histories only grow, so one that is shorter was lost and begun anew.
        let is_kept = |known: &&mut History| read.continues || read.entries < known.read.entries;
        let known = self.histories.get_mut(&agent_id).filter(is_kept);
        let Some(known) = known else {
            self.histories.insert(agent_id, History::new(read, of, at));
            return;
        };
        if !read.continues {
            // It can begin with a copy of what is known.
            let last = known.read.growth.last().map_or(i64::MIN, |(at, _)| *at);
            read.growth.retain(|(at, _)| *at > last);
            read.talks.retain(|talk| talk.at > last);
        }
        self.arrivals.extend(read.talks.iter().map(|talk| (talk.from.clone(), agent_id.clone())));
        known.read.entries = known.read.entries.max(read.entries);
        known.read.growth.extend(read.growth);
        tidy(&mut known.read.growth);
        known.hear(read.talks);
        known.read.end = read.end.or(known.read.end.take());
        known.read.has_newer = read.has_newer;
        (known.of, known.at) = (of, at);
    }

    /// The histories to ask for now, those last active first, and where to go on in each.
    pub fn next_reads(
        &mut self,
        agents: &Agents,
        now: Instant,
    ) -> Vec<(String, Option<TimelineCursor>)> {
        let mut next = Vec::new();
        let source = self.source(agents);
        if self.all_read.is_some_and(|(of, at)| of == source && now.saturating_duration_since(at) < LOOK_AGAIN) {
            return next;
        }
        while self.reading.len() < READERS {
            let wanted = agents.values().chain(self.archived.values()).filter(|entry| {
                let id = &entry.snapshot.id;
                if self.reading.contains_key(id) {
                    return false;
                }
                self.histories.get(id).is_none_or(|history| {
                    let grew = entry.updated_secs.unwrap_or(0) > history.of;
                    (grew || history.read.has_newer)
                        && now.saturating_duration_since(history.at) >= REREAD
                })
            });
            // Unread ones go before those that grew.
            let first = wanted.max_by_key(|entry| {
                let unread = !self.histories.contains_key(&entry.snapshot.id);
                (unread, entry.updated_secs, &entry.snapshot.id)
            });
            let Some(entry) = first else {
                self.all_read = Some((source, now));
                break;
            };
            let id = entry.snapshot.id.clone();
            let after = self.histories.get(&id).and_then(|h| h.read.end.clone());
            self.reading.insert(id.clone(), entry.updated_secs.unwrap_or(0));
            next.push((id, after));
        }
        next
    }

    /// `(read, total)` history counts.
    pub fn progress(&self, agents: &Agents) -> (usize, usize) {
        let source = self.source(agents);
        if let Some((_, progress)) = self.progress.get().filter(|(of, _)| *of == source) {
            return progress;
        }
        let ids = agents.keys().chain(self.archived.keys());
        let progress = ids.fold((0, 0), |(read, all), id| {
            (read + usize::from(self.histories.contains_key(id)), all + 1)
        });
        self.progress.set(Some((source, progress)));
        progress
    }

    pub fn entry<'a>(
        &'a self,
        agents: &'a HashMap<String, AgentEntry>,
        id: &str,
    ) -> Option<&'a AgentEntry> {
        agents.get(id).or_else(|| self.archived.get(id))
    }

    pub fn invalidate_projects(&mut self) {
        self.galaxy.mark = None;
        self.synced = None;
        self.synced_from = None;
    }

    /// Waits longer after an expensive sync.
    pub fn sync_when_due(
        &mut self,
        agents: &Agents,
        project_color: impl Fn(&AgentEntry) -> Color32,
    ) {
        self.sync_when_due_with_subagents(agents, &ProviderSubagents::default(), project_color);
    }

    /// Returns the remaining delay when an expensive sync postpones a change.
    pub fn sync_when_due_with_subagents(
        &mut self,
        agents: &Agents,
        provider_subagents: &ProviderSubagents,
        project_color: impl Fn(&AgentEntry) -> Color32,
    ) -> Option<Duration> {
        let source = |graph: &Self| (graph.source(agents), provider_subagents.revision());
        if self.synced_from == Some(source(self)) {
            return None;
        }
        if let Some((at, took)) = self.synced
            && let Some(delay) = (took * 20).checked_sub(at.elapsed())
        {
            return Some(delay);
        }
        let start = Instant::now();
        self.sync_with_colors(agents, provider_subagents, project_color);
        self.synced = Some((Instant::now(), start.elapsed()));
        self.synced_from = Some(source(self));
        None
    }

    #[cfg(test)]
    fn sync(&mut self, agents: &Agents) {
        self.sync_with_colors(agents, &ProviderSubagents::default(), |entry| entry.identity().0);
    }

    /// Brings the galaxy up to date with the agents and provider subagents.
    fn sync_with_colors(
        &mut self,
        agents: &Agents,
        provider_subagents: &ProviderSubagents,
        project_color: impl Fn(&AgentEntry) -> Color32,
    ) {
        self.sync_archived(agents);
        let mut mark = agents.iter().fold(self.revision.wrapping_mul(31), |sum, (id, entry)| {
            let status = entry.snapshot.agent_status() as u64;
            let own = (u64::from(seed_of(id)) << 32) ^ entry.updated_secs.unwrap_or(0) as u64;
            sum.wrapping_add(own.wrapping_mul(0x100_0000_01b3).rotate_left(7) ^ status)
        });
        for (parent_id, list) in provider_subagents {
            for desc in list {
                if desc.is_archived() {
                    continue;
                }
                let status = desc.agent_status() as u64;
                let updated = seconds(&desc.updated_at).unwrap_or(0) as u64;
                let own = (u64::from(seed_of(parent_id)) << 32)
                    ^ u64::from(seed_of(&desc.id))
                    ^ updated;
                mark = mark.wrapping_add(own.wrapping_mul(0x100_0000_01b3).rotate_left(11) ^ status);
            }
        }
        if self.galaxy.mark != Some(mark) {
            self.galaxy.rebuild(
                agents,
                &self.archived,
                provider_subagents,
                &self.histories,
                project_color,
            );
            self.galaxy.mark = Some(mark);
            self.view.invalidate_roster();
        }
        for (from, to) in std::mem::take(&mut self.arrivals) {
            self.galaxy.fly(&from, &to);
        }
    }
}

/// The agents of one project.
#[derive(Clone, Debug)]
pub struct System {
    pub name: String,
    pub color: Color32,
    /// Layout position and reach (0 if empty).
    place: Vec3,
    reach: f32,
    /// Where it is drawn. Follows `place` and `reach`.
    pub at: Vec3,
    pub radius: f32,
    pub members: usize,
    /// How much of its name shows.
    pub named: f32,
}

impl System {
    /// Its middle, and how far to look around it to have it all in view.
    pub fn extent(&self) -> (Vec3, f32) {
        (self.at, self.radius * 1.25)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NameSide {
    #[default]
    Below,
    Above,
    Right,
    Left,
}

#[derive(Clone, Debug)]
pub struct Body {
    pub id: String,
    pub title: String,
    pub provider: String,
    /// When this body represents a provider subagent or swarm worker, the coordinator agent ID.
    pub provider_parent: Option<String>,
    /// When this body represents a provider subagent or swarm worker, its subagent session ID.
    pub provider_subagent_id: Option<String>,
    /// Graph body ID of the direct parent (coordinator or parent worker) for provider subagents.
    provider_parent_body: Option<String>,
    pub system: usize,
    pub status: AgentStatus,
    pub archived: bool,
    /// Entries in the history, once it was read.
    pub entries: Option<u64>,
    /// Older messages than those counted exist.
    pub partial: bool,
    pub created: i64,
    pub updated: i64,
    growth: Vec<(i64, u64)>,
    /// The part of the context window in use.
    pub context: Option<f32>,
    /// Where in its window the context compacts.
    pub compacts: Option<f32>,
    /// Background tasks that run.
    pub tasks: usize,
    pub seed: u32,
    /// Generations from the root agent.
    pub depth: u8,
    /// Layout offset from the system center.
    place: Vec3,
    /// Where it is drawn. Follows `place`.
    pub at: Vec3,
    pub radius: f32,
    /// 0 for a planet, 1 for a star.
    pub heat: f32,
    /// 0 before the agent exists, 1 once it does.
    pub presence: f32,
    /// Fades from 1 after a message arrived.
    pub shock: f32,
    /// How far it is lit: 1 for the agent one looks at.
    pub lit: f32,
    /// Dimming when an unrelated agent is highlighted.
    pub dimmed: f32,
    /// How much of its name shows.
    pub named: f32,
    pub name_side: NameSide,
}

impl Body {
    /// The entries its history had at `time`.
    pub fn entries_at(&self, time: i64) -> f32 {
        if time < self.created {
            return 0.0;
        }
        let end = self.growth.partition_point(|&(at, _)| at <= time);
        if end == self.growth.len() && time >= self.updated {
            return self.entries.unwrap_or(0) as f32;
        }
        self.growth[..end].last().map_or(0.0, |&(_, count)| count as f32)
    }

    /// Reach from the system center.
    fn reach(&self) -> f32 {
        flat(self.place).length() + self.room()
    }

    /// Its radius for the layout.
    fn room(&self) -> f32 {
        radius_of(self.entries.unwrap_or(0).max(ROOM_ENTRIES) as f32)
    }

    /// Whether something was written to its history in the `window` seconds before `time`.
    /// O(log H) binary search over timestamp-sorted `self.growth`.
    fn worked(&self, time: i64, window: i64) -> bool {
        let lo = time.saturating_sub(window);
        let idx = self.growth.partition_point(|&(at, _)| at < lo);
        self.growth.get(idx).is_some_and(|&(at, _)| at <= time)
    }
}

/// The size of an agent. Its area grows with its history.
pub fn radius_of(entries: f32) -> f32 {
    (3.4 + 0.13 * entries.max(0.0).sqrt()).min(38.0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LinkKind {
    /// `from` started `to`.
    Started,
    /// `from` wrote to `to`.
    Wrote,
}

#[derive(Clone, Debug)]
pub struct Link {
    /// `None` is the user.
    pub from: Option<usize>,
    pub to: usize,
    pub kind: LinkKind,
    /// When it happened, oldest first.
    pub times: Vec<i64>,
    /// The start of the newest message, and when it was written.
    text: String,
    said: i64,
    /// Message rank by descending count. Parent links use zero.
    pub rank: u32,
}

impl Link {
    pub const fn new(from: Option<usize>, to: usize, kind: LinkKind) -> Self {
        Self { from, to, kind, times: Vec::new(), text: String::new(), said: i64::MIN, rank: 0 }
    }

    /// The start of the newest message, if it was written by `time`.
    pub fn text_at(&self, time: i64) -> &str {
        if self.said <= time && self.times.first().is_some_and(|at| *at <= time) { &self.text } else { "" }
    }

    pub fn count_at(&self, time: i64) -> usize {
        if time == i64::MAX {
            self.times.len()
        } else {
            self.times.partition_point(|at| *at <= time)
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Totals {
    pub agents: usize,
    /// Between agents.
    pub messages: usize,
    pub entries: f64,
}

/// A message on its way.
#[derive(Clone, Copy, Debug)]
pub struct Flight {
    pub from: Option<usize>,
    pub to: usize,
    launched: i64,
    /// From 0 to 1.
    pub way: f32,
}

/// Limit on message links outside the focused agent.
pub const MOST_LINES: u32 = 1500;
/// Multiplier for the layout's total budget of message springs.
const SPRINGS: usize = 4;
/// At most this many messages fly at once.
const MOST_FLIGHTS: usize = 80;
const FLIGHT_SECS: f32 = 1.5;

/// Agents by title, for messages that do not name their sender otherwise.
#[derive(Default)]
struct Names {
    /// Those an agent started.
    own: HashMap<usize, HashMap<String, usize>>,
    /// `None` when ambiguous (duplicate titles).
    all: HashMap<String, Option<usize>>,
}

#[derive(Clone, Copy)]
struct Disc {
    place: Vec3,
    size: f32,
}

const LANES: usize = 8;

/// Separate arrays let the compiler test eight distances at once.
#[derive(Clone, Default)]
struct Batch {
    x: [f32; LANES],
    z: [f32; LANES],
    size: [f32; LANES],
}

impl Batch {
    /// Skip only a whole collision-free batch. A push can change all subsequent tests.
    fn push(&mut self, a: &mut Disc, len: usize, overlap: &mut f32) -> bool {
        let mut any = false;
        for i in 0..LANES {
            let x = self.x[i] - a.place.x;
            let z = self.z[i] - a.place.z;
            let gap = self.size[i] + a.size + 9.0;
            any |= x * x + z * z < gap * gap;
        }
        if any {
            for i in 0..len {
                self.separate(a, i, overlap);
            }
        }
        any
    }

    fn separate(&mut self, a: &mut Disc, i: usize, overlap: &mut f32) {
        let gap = a.size + self.size[i] + 9.0;
        let way = Vec3::new(self.x[i] - a.place.x, 0.0, self.z[i] - a.place.z);
        let far_sq = way.x * way.x + way.z * way.z;
        if far_sq < gap * gap {
            let far = far_sq.sqrt();
            *overlap = overlap.max(gap - far);
            let way = if far > 0.01 { way * (1.0 / far) } else { Vec3::new(1.0, 0.0, 0.0) };
            // The larger one gives way less.
            let share = self.size[i] / (a.size + self.size[i]);
            let push = (gap - far) * 0.6;
            a.place = a.place - way * (push * share);
            let delta = way * (push * (1.0 - share));
            self.x[i] += delta.x;
            self.z[i] += delta.z;
        }
    }
}

#[derive(Default)]
pub struct Galaxy {
    pub systems: Vec<System>,
    pub bodies: Vec<Body>,
    pub links: Vec<Link>,
    pub flights: Vec<Flight>,
    index: HashMap<String, usize>,
    names: Names,
    /// Pairs in one system that the layout keeps close.
    springs: Vec<(usize, usize)>,
    /// Per-body incident link indices rebuilt with `self.links` for O(degree) `around()` queries.
    link_adj: Vec<Vec<usize>>,
    /// Reusable scratch buffers for `settle()` physics ticks (avoids per-frame heap allocations).
    settle_sizes: Vec<f32>,
    settle_members: Vec<Vec<usize>>,
    batches: Vec<Batch>,
    /// Entries per time bucket relative to the busiest bucket.
    pub activity: Vec<f32>,
    /// The first agent and now, in Unix seconds.
    pub span: (i64, i64),
    mark: Option<u64>,
    /// The last answer of `totals`, and what was asked.
    counted: Cell<Option<(Asked, Totals)>>,
    pub hide_archived: bool,
    /// The only project to show. Systems are never removed, so it keeps its index.
    only: Option<usize>,
    /// How strongly the layout still draws everything together.
    energy: f32,
    /// Steps left to push apart what overlaps, once `energy` is spent.
    crowded: u16,
    pending_steps: f32,
    last_time: Option<i64>,
}

impl Galaxy {
    pub fn find(&self, id: &str) -> Option<usize> {
        self.index.get(id).copied()
    }

    /// How far the outermost system reaches.
    pub fn radius(&self) -> f32 {
        let reach = |s: &System| s.at.x.hypot(s.at.z) + s.radius;
        self.systems.iter().map(reach).fold(150.0, f32::max)
    }

    /// The middle of what is shown, and how far that reaches.
    pub fn extent(&self) -> (Vec3, f32) {
        self.only.map_or_else(|| (Vec3::default(), self.radius()), |only| self.systems[only].extent())
    }

    /// The only project that is shown, if there is one.
    pub fn only(&self) -> Option<usize> {
        self.only
    }

    /// Shows one project without the others, or all of them again.
    pub fn show_only(&mut self, only: Option<usize>) {
        if self.only == only {
            return;
        }
        self.only = only;
        let mut flights = std::mem::take(&mut self.flights);
        flights.retain(|flight| self.is_inside(flight.from, flight.to));
        self.flights = flights;
        let order = self.busiest_links();
        self.rank(&order);
        self.measure_activity(jiff::Timestamp::now().as_second());
    }

    /// Whether both ends are in what `show_only` left. The user always is.
    pub fn is_inside(&self, from: Option<usize>, to: usize) -> bool {
        let is_inside = |at: usize| self.only.is_none_or(|only| self.bodies[at].system == only);
        is_inside(to) && from.is_none_or(is_inside)
    }

    /// What there is at `time`, without what is hidden.
    pub fn totals(&self, time: i64) -> Totals {
        let asked = (time, self.hide_archived, self.only);
        if let Some((_, totals)) = self.counted.get().filter(|(of, _)| *of == asked) {
            return totals;
        }
        let is_shown = |at: usize| !(self.hide_archived && self.bodies[at].archived) && self.is_inside(None, at);
        let mut totals = Totals::default();
        for (_, body) in self.bodies.iter().enumerate().filter(|(at, b)| is_shown(*at) && b.created <= time) {
            totals.agents += 1;
            totals.entries += f64::from(body.entries_at(time));
        }
        let between = self.links.iter().filter(|link| {
            link.kind == LinkKind::Wrote && is_shown(link.to) && link.from.is_some_and(is_shown)
        });
        totals.messages = between.map(|link| link.count_at(time)).sum();
        self.counted.set(Some((asked, totals)));
        totals
    }

    fn speaker(&self, from: &Speaker, to: usize) -> Option<Option<usize>> {
        match from {
            Speaker::You => Some(None),
            Speaker::Agent(id) => self.find(id).map(Some),
            Speaker::Titled(title) => {
                let own = || self.names.own.get(&to)?.get(title).copied();
                let only = || self.names.all.get(title).copied().flatten();
                self.find(title).or_else(own).or_else(only).map(Some)
            }
        }
    }

    fn rebuild(
        &mut self,
        agents: &HashMap<String, AgentEntry>,
        archived: &HashMap<String, AgentEntry>,
        provider_subagents: &HashMap<String, Vec<ProviderSubagentDescriptor>>,
        histories: &HashMap<String, History>,
        project_color: impl Fn(&AgentEntry) -> Color32,
    ) {
        self.counted.set(None);
        let mut active_provider_ids: HashSet<String> = HashSet::new();
        for (parent_id, list) in provider_subagents {
            if !agents.contains_key(parent_id) && !archived.contains_key(parent_id) {
                continue;
            }
            for desc in list {
                if !desc.is_archived() {
                    active_provider_ids.insert(provider_subagent_body_id(parent_id, &desc.id));
                }
            }
        }
        let gone = |b: &Body| {
            !agents.contains_key(&b.id)
                && !archived.contains_key(&b.id)
                && !active_provider_ids.contains(&b.id)
        };
        if self.bodies.iter().any(gone) {
            self.bodies.retain(|body| !gone(body));
            self.flights.clear();
        }
        self.index = self.bodies.iter().enumerate().map(|(at, b)| (b.id.clone(), at)).collect();
        let mut systems: HashMap<String, (usize, bool)> =
            self.systems.iter().enumerate().map(|(at, s)| (s.name.clone(), (at, false))).collect();
        let mut listed: Vec<&AgentEntry> = agents.values().chain(archived.values()).collect();
        // Place new agents in deterministic order.
        listed.sort_unstable_by(|a, b| {
            let (a, b) = (&a.snapshot, &b.snapshot);
            (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id))
        });
        let count = self.bodies.len();
        let known_systems = self.systems.len();
        // Those in place stay there. Only a galaxy that is mostly new is arranged as a whole.
        let is_filling = count * 4 < listed.len();
        for entry in listed {
            let snap = &entry.snapshot;
            let (system, colored) = systems.entry(entry.project_label.clone()).or_insert_with(|| {
                let at = self.systems.len();
                // A golden spiral gives each a distinct starting direction.
                let turn = at as f32 * 2.399_963;
                let out = 90.0 + 70.0 * (at as f32).sqrt();
                let lift = (chance(seed_of(&entry.project_label)) - 0.5) * 70.0;
                self.systems.push(System {
                    name: entry.project_label.clone(),
                    color: project_color(entry),
                    place: Vec3::new(turn.cos() * out, lift, turn.sin() * out),
                    reach: 0.0,
                    at: Vec3::default(),
                    radius: 0.0,
                    members: 0,
                    named: 0.0,
                });
                (at, true)
            });
            let system = *system;
            if !*colored {
                self.systems[system].color = project_color(entry);
                *colored = true;
            }
            let created = snap.created_at.as_deref().and_then(seconds);
            let created = created.or(entry.updated_secs).unwrap_or(0);
            let usage = snap.last_usage.as_ref();
            let window = usage.and_then(|u| u.context_window_max_tokens).filter(|most| *most > 0);
            let used = usage.and_then(|u| u.context_window_used_tokens);
            let read = histories.get(&snap.id).map(|history| &history.read);
            let at = *self.index.entry(snap.id.clone()).or_insert(self.bodies.len());
            let is_new = at == self.bodies.len();
            let seed = seed_of(&snap.id);
            let parent = crate::subagents::parent_id(snap).and_then(|id| self.index.get(id));
            let parent = parent.and_then(|at| self.bodies.get(*at));
            let place = if !is_new && self.bodies[at].system == system {
                self.bodies[at].place
            } else {
                let turn = chance(seed) * std::f32::consts::TAU;
                if is_filling {
                    let out = 12.0 + 40.0 * chance(seed ^ 0x51);
                    Vec3::new(turn.cos() * out, 0.0, turn.sin() * out)
                } else {
                    let near = parent.filter(|b| b.system == system).map_or(Vec3::default(), |b| b.place);
                    self.free_place(system, near, turn)
                }
            };
            if is_new {
                // They all fly out from the user, and later ones from the agent that started them.
                let from = parent.filter(|_| !is_filling).map_or(Vec3::default(), |b| b.at);
                self.bodies.push(Body {
                    id: snap.id.clone(),
                    title: String::new(),
                    provider: String::new(),
                    provider_parent: None,
                    provider_subagent_id: None,
                    provider_parent_body: None,
                    system,
                    status: AgentStatus::Idle,
                    archived: false,
                    entries: None,
                    partial: false,
                    created,
                    updated: created,
                    growth: Vec::new(),
                    context: None,
                    compacts: None,
                    tasks: 0,
                    seed,
                    depth: 0,
                    place,
                    at: from,
                    radius: 0.0,
                    heat: 0.0,
                    presence: 0.0,
                    shock: 0.0,
                    lit: 0.0,
                    dimmed: 0.0,
                    named: 0.0,
                    name_side: NameSide::default(),
                });
            }
            let body = &mut self.bodies[at];
            snap.display_title().clone_into(&mut body.title);
            snap.provider.clone_into(&mut body.provider);
            body.provider_parent = None;
            body.provider_subagent_id = None;
            body.provider_parent_body = None;
            (body.system, body.place) = (system, place);
            body.status = snap.agent_status();
            body.archived = snap.archived_at.is_some();
            body.entries = read.map(|read| read.entries);
            body.partial = read.is_some_and(|read| read.has_older);
            body.created = created;
            body.updated = entry.updated_secs.unwrap_or(created).max(created);
            // A copied history starts before its agent.
            let since = |&(at, entries): &(i64, u64)| (at.max(body.created), entries);
            body.growth = read.map(|read| read.growth.iter().map(since).collect()).unwrap_or_default();
            body.context = window.zip(used).map(|(most, used)| (used as f32 / most as f32).min(1.0));
            body.compacts = compaction::mark(snap);
            body.tasks = snap.background_tasks();
        }
        // Add provider subagents and swarm workers in parent-before-child tree order.
        let mut parent_keys: Vec<&String> = provider_subagents.keys().collect();
        parent_keys.sort_unstable();
        for parent_id in parent_keys {
            let Some(&parent_agent_idx) = self.index.get(parent_id) else {
                continue;
            };
            let system = self.bodies[parent_agent_idx].system;
            let parent_created = self.bodies[parent_agent_idx].created;
            let parent_archived = self.bodies[parent_agent_idx].archived;
            let descs = &provider_subagents[parent_id];
            for (_, desc) in crate::subagents::order_provider_subagents_tree(descs) {
                if desc.is_archived() {
                    continue;
                }
                let body_id = provider_subagent_body_id(parent_id, &desc.id);
                let direct_parent_body = desc
                    .parent_subagent_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|pid| !pid.is_empty())
                    .map(|pid| provider_subagent_body_id(parent_id, pid))
                    .filter(|key| self.index.contains_key(key))
                    .unwrap_or_else(|| parent_id.clone());
                let at = *self.index.entry(body_id.clone()).or_insert(self.bodies.len());
                let is_new = at == self.bodies.len();
                let seed = seed_of(&body_id);
                let parent_body = self.index.get(&direct_parent_body).and_then(|idx| self.bodies.get(*idx));
                let place = if !is_new && self.bodies[at].system == system {
                    self.bodies[at].place
                } else {
                    let turn = chance(seed) * std::f32::consts::TAU;
                    let near = parent_body
                        .filter(|b| b.system == system)
                        .map_or(Vec3::default(), |b| b.place);
                    self.free_place(system, near, turn)
                };
                let created = seconds(&desc.created_at).unwrap_or(parent_created).max(parent_created);
                let updated = seconds(&desc.updated_at).unwrap_or(created).max(created);
                if is_new {
                    let from = parent_body.filter(|_| !is_filling).map_or(Vec3::default(), |b| b.at);
                    self.bodies.push(Body {
                        id: body_id.clone(),
                        title: String::new(),
                        provider: String::new(),
                        provider_parent: Some(parent_id.clone()),
                        provider_subagent_id: Some(desc.id.clone()),
                        provider_parent_body: Some(direct_parent_body.clone()),
                        system,
                        status: AgentStatus::Idle,
                        archived: false,
                        entries: None,
                        partial: false,
                        created,
                        updated,
                        growth: Vec::new(),
                        context: None,
                        compacts: None,
                        tasks: 0,
                        seed,
                        depth: 0,
                        place,
                        at: from,
                        radius: 0.0,
                        heat: 0.0,
                        presence: 0.0,
                        shock: 0.0,
                        lit: 0.0,
                        dimmed: 0.0,
                        named: 0.0,
                        name_side: NameSide::default(),
                    });
                }
                let body = &mut self.bodies[at];
                desc.display_title().clone_into(&mut body.title);
                desc.provider.clone_into(&mut body.provider);
                body.provider_parent = Some(parent_id.clone());
                body.provider_subagent_id = Some(desc.id.clone());
                body.provider_parent_body = Some(direct_parent_body);
                (body.system, body.place) = (system, place);
                body.status = desc.agent_status();
                body.archived = parent_archived;
                body.created = created;
                body.updated = updated;
            }
        }
        // The agents of a renamed project are in another system now.
        if self.only.is_some_and(|only| self.bodies.iter().all(|body| body.system != only)) {
            self.only = None;
        }
        self.connect(agents, archived, histories);
        self.measure_activity(jiff::Timestamp::now().as_second());
        if is_filling {
            self.energy = 1.0;
        } else {
            self.place_systems(known_systems);
        }
        self.crowded = SPREAD_STEPS;
    }

    /// Closest free position to `near` for a new agent of `system`, searching from `turn`.
    fn free_place(&self, system: usize, near: Vec3, turn: f32) -> Vec3 {
        let own = radius_of(ROOM_ENTRIES as f32) + 9.0;
        let taken: Vec<(Vec3, f32)> =
            self.bodies.iter().filter(|b| b.system == system).map(|b| (b.place, b.room() + own)).collect();
        free_spot(&taken, near, turn)
    }

    /// Gives the systems from `first` on a free place, those before them stay where they are.
    fn place_systems(&mut self, first: usize) {
        for at in first..self.systems.len() {
            let own = self.bodies.iter().filter(|b| b.system == at).map(Body::reach).fold(10.0, f32::max) + 12.0;
            let mut taken: Vec<(Vec3, f32)> =
                self.systems[..at].iter().filter(|s| s.reach > 0.0).map(|s| (s.place, s.reach + own + 26.0)).collect();
            taken.push((Vec3::default(), own + CORE_RADIUS));
            let system = &mut self.systems[at];
            let spot = free_spot(&taken, Vec3::default(), system.place.z.atan2(system.place.x));
            (system.place.x, system.place.z, system.reach) = (spot.x, spot.z, own);
            system.at = system.place;
        }
    }

    fn connect(
        &mut self,
        agents: &HashMap<String, AgentEntry>,
        archived: &HashMap<String, AgentEntry>,
        histories: &HashMap<String, History>,
    ) {
        self.links.clear();
        let parents: Vec<Option<usize>> = self
            .bodies
            .iter()
            .enumerate()
            .map(|(at, body)| {
                if let Some(parent_key) = body.provider_parent_body.as_deref() {
                    let parent = self.find(parent_key)?;
                    return (parent != at).then_some(parent);
                }
                let entry = agents.get(&body.id).or_else(|| archived.get(&body.id))?;
                let parent = self.find(crate::subagents::parent_id(&entry.snapshot)?)?;
                (parent != at).then_some(parent)
            })
            .collect();
        self.names = Names::default();
        for (at, parent) in parents.iter().enumerate() {
            let title = &self.bodies[at].title;
            self.names.all.entry(title.clone()).and_modify(|named| *named = None).or_insert(Some(at));
            if let Some(parent) = parent {
                self.names.own.entry(*parent).or_default().entry(title.clone()).or_insert(at);
            }
            let mut depth = 0;
            let mut above = *parent;
            while let Some(next) = above.filter(|_| depth < 6) {
                depth += 1;
                above = parents[next];
            }
            self.bodies[at].depth = depth;
            if let Some(parent) = *parent {
                let mut link = Link::new(Some(parent), at, LinkKind::Started);
                link.times.push(self.bodies[at].created.max(self.bodies[parent].created));
                self.links.push(link);
            }
        }
        let start = self.links.len();
        let mut wrote: HashMap<Option<usize>, Link> = HashMap::new();
        for to in 0..self.bodies.len() {
            let Some(history) = histories.get(&self.bodies[to].id) else {
                continue;
            };
            for (speaker, heard) in &history.heard {
                let Some(from) = self.speaker(speaker, to).filter(|from| *from != Some(to)) else {
                    continue;
                };
                let link = wrote.entry(from).or_insert_with(|| Link::new(from, to, LinkKind::Wrote));
                // A copied history starts before its agents. A message shows once both are there.
                let there = self.bodies[to].created.max(from.map_or(0, |from| self.bodies[from].created));
                link.times.extend(heard.times.iter().map(|at| (*at).max(there)));
                if heard.said >= link.said {
                    link.said = heard.said;
                    heard.text.clone_into(&mut link.text);
                }
            }
            let first = self.links.len();
            self.links.extend(wrote.drain().map(|(_, link)| link));
            self.links[first..].sort_unstable_by_key(|link| link.from);
        }
        for link in &mut self.links {
            link.times.sort_unstable();
        }
        let order = self.busiest_links();
        self.rank(&order);
        let most = self.bodies.len() * SPRINGS;
        let inside = |at: &usize| {
            let link = &self.links[*at];
            link.from.map(|from| (from, link.to)).filter(|(a, b)| self.bodies[*a].system == self.bodies[*b].system)
        };
        let wrote = order.iter().filter_map(inside).take(most);
        self.springs = (0..start).filter_map(|at| inside(&at)).chain(wrote).collect();
        self.link_adj.clear();
        self.link_adj.resize_with(self.bodies.len(), Vec::new);
        for (link_idx, link) in self.links.iter().enumerate() {
            if link.to < self.link_adj.len() {
                self.link_adj[link.to].push(link_idx);
            }
            if let Some(from) = link.from
                && from != link.to
                && from < self.link_adj.len()
            {
                self.link_adj[from].push(link_idx);
            }
        }
    }

    /// The links of messages, those with the most first.
    fn busiest_links(&self) -> Vec<usize> {
        let is_message = |at: &usize| self.links[*at].kind == LinkKind::Wrote;
        let mut order: Vec<usize> = (0..self.links.len()).filter(is_message).collect();
        order.sort_unstable_by_key(|at| (std::cmp::Reverse(self.links[*at].times.len()), *at));
        order
    }

    /// Ranks the links in `order`, but those that are not shown last.
    fn rank(&mut self, order: &[usize]) {
        let is_shown = |at: &usize| self.is_inside(self.links[*at].from, self.links[*at].to);
        let (shown, hidden): (Vec<usize>, Vec<usize>) = order.iter().copied().partition(is_shown);
        for (rank, at) in shown.into_iter().chain(hidden).enumerate() {
            self.links[at].rank = u32::try_from(rank).unwrap_or(u32::MAX);
        }
    }

    /// Measures when the agents that are shown worked, from the first of them until `now`.
    pub fn measure_activity(&mut self, now: i64) {
        let shown = || self.bodies.iter().filter(|body| self.only.is_none_or(|only| body.system == only));
        let first = shown().map(|b| b.created).filter(|at| *at > 0).min();
        self.span = (first.unwrap_or(now - 3600).min(now - 60), now);
        let mut sums = vec![0.0_f32; BUCKETS];
        let bucket = |at: i64| self.bucket(at);
        for body in shown() {
            let mut before = 0;
            for &(at, entries) in &body.growth {
                sums[bucket(at)] += entries.saturating_sub(before) as f32;
                before = entries;
            }
        }
        let most = sums.iter().copied().fold(1.0, f32::max);
        self.activity = sums.into_iter().map(|sum| sum / most).collect();
    }

    pub fn bucket(&self, at: i64) -> usize {
        let (first, last) = self.span;
        let share = (at - first) as f64 / (last - first).max(1) as f64;
        ((share * BUCKETS as f64).max(0.0) as usize).min(BUCKETS - 1)
    }

    /// Sends a message on its way, if both ends are known.
    fn fly(&mut self, from: &Speaker, to: &str) {
        if let Some(to) = self.find(to)
            && let Some(from) = self.speaker(from, to).filter(|from| *from != Some(to))
            && self.is_inside(from, to)
        {
            self.launch(from, to);
        }
    }

    fn launch(&mut self, from: Option<usize>, to: usize) {
        if self.flights.len() < MOST_FLIGHTS {
            self.flights.push(Flight { from, to, launched: i64::MAX, way: 0.0 });
        }
    }

    /// Sends the messages written after `from` and up to `to`.
    pub fn replay(&mut self, from: i64, to: i64) {
        let slots = MOST_FLIGHTS.saturating_sub(self.flights.len());
        if to <= from || slots == 0 {
            return;
        }
        let due: Vec<Flight> = self.links.iter()
            .filter(|link| link.kind == LinkKind::Wrote && link.count_at(to) > link.count_at(from))
            .filter(|link| self.is_inside(link.from, link.to))
            .take(slots)
            .map(|link| Flight { from: link.from, to: link.to, launched: to, way: 0.0 })
            .collect();
        self.flights.extend(due);
    }

    /// Moves everything on by `dt` seconds. `time` is the past moment to show, if any.
    pub fn advance(&mut self, dt: f32, time: Option<i64>) {
        // Preserve the original two steps per 60 Hz frame across refresh rates.
        if self.is_settling() {
            self.pending_steps += dt * 120.0;
            while self.pending_steps >= 1.0 && self.is_settling() {
                self.pending_steps -= 1.0;
                self.settle();
            }
            if !self.is_settling() {
                self.pending_steps = 0.0;
            }
        }
        let ease = |speed: f32| 1.0 - (-dt * speed).exp();
        let rewind = time.is_some_and(|at| self.last_time.is_none_or(|last| at < last));
        self.last_time = time;
        if let Some(at) = time {
            self.flights.retain(|flight| flight.launched <= at);
        }
        let follow = ease(FOLLOW);
        for system in &mut self.systems {
            system.members = 0;
            system.at = system.at.lerp(system.place, follow);
            system.radius += (system.reach - system.radius) * follow;
        }
        let window = ((self.span.1 - self.span.0) / 150).max(60);
        let (grow, appear, warm) = (ease(4.0), ease(5.0), ease(3.0));
        for body in &mut self.bodies {
            let home = self.systems[body.system].place;
            body.at = body.at.lerp(home + body.place, follow);
            let (entries, here, works) = match time {
                None => (
                    body.entries.unwrap_or(0) as f32,
                    true,
                    matches!(body.status, AgentStatus::Running | AgentStatus::NeedsInput),
                ),
                Some(time) => (body.entries_at(time), body.created <= time, body.worked(time, window)),
            };
            let is_inside = self.only.is_none_or(|only| body.system == only);
            let here = here && is_inside && !(self.hide_archived && body.archived);
            if here {
                self.systems[body.system].members += 1;
            } else if time.is_some() {
                body.presence = 0.0;
            }
            if rewind {
                body.shock = 0.0;
                body.radius = radius_of(entries);
                body.heat = f32::from(u8::from(works));
            }
            if here && body.presence < 0.02 && time.is_some() {
                body.shock = 1.0;
            }
            body.radius += (radius_of(entries) - body.radius) * grow;
            body.presence += (f32::from(u8::from(here)) - body.presence) * appear;
            body.heat += (f32::from(u8::from(works)) - body.heat) * warm;
            body.shock = (body.shock - dt * 1.1).max(0.0);
        }
        for flight in &mut self.flights {
            flight.way += dt / FLIGHT_SECS;
            if flight.way >= 1.0 {
                self.bodies[flight.to].shock = 1.0;
            }
        }
        self.flights.retain(|flight| flight.way < 1.0);
    }

    /// Whether bodies still look for their places.
    pub fn is_settling(&self) -> bool {
        self.energy > REST || self.crowded > 0
    }

    /// One step of the layout: while there is energy everything is drawn to its middle, and nothing
    /// may overlap.
    fn settle(&mut self) {
        if !self.is_settling() {
            return;
        }
        if self.energy <= REST {
            self.energy = 0.0;
            self.crowded -= 1;
        }
        let pull = self.energy * 0.05;
        let mut overlap = 0.0_f32;
        let mut sizes = std::mem::take(&mut self.settle_sizes);
        sizes.clear();
        sizes.extend(self.bodies.iter().map(Body::room));
        for body in &mut self.bodies {
            body.place = body.place * (1.0 - pull);
        }
        for &(from, to) in &self.springs {
            let way = flat(self.bodies[to].place - self.bodies[from].place);
            let far = way.length().max(0.01);
            let slack = (far - sizes[from] - sizes[to] - 16.0).max(0.0);
            let step = way * (slack / far * 0.12 * self.energy);
            self.bodies[from].place = self.bodies[from].place + step;
            self.bodies[to].place = self.bodies[to].place - step;
        }
        let sys_len = self.systems.len();
        let mut members = std::mem::take(&mut self.settle_members);
        if members.len() < sys_len {
            members.resize_with(sys_len, Vec::new);
        }
        for list in &mut members[..sys_len] {
            list.clear();
        }
        for (at, body) in self.bodies.iter().enumerate() {
            members[body.system].push(at);
        }
        let batches = &mut self.batches;
        for (system, sys_members) in self.systems.iter_mut().zip(&members[..sys_len]) {
            let n = sys_members.len();
            batches.clear();
            batches.resize_with(n.div_ceil(LANES), Batch::default);
            for (batch, indices) in batches.iter_mut().zip(sys_members.chunks(LANES)) {
                for (i, &at) in indices.iter().enumerate() {
                    batch.x[i] = self.bodies[at].place.x;
                    batch.z[i] = self.bodies[at].place.z;
                    batch.size[i] = sizes[at];
                }
            }
            let mut reach = 10.0_f32;
            for (index, &at) in sys_members.iter().enumerate() {
                let cur = index / LANES;
                let i = index % LANES;
                let mut a = Disc { place: Vec3::new(batches[cur].x[i], 0.0, batches[cur].z[i]), size: sizes[at] };
                for k in i + 1..LANES.min(n - cur * LANES) {
                    batches[cur].separate(&mut a, k, &mut overlap);
                }
                for (block, batch) in batches.iter_mut().enumerate().skip(cur + 1) {
                    batch.push(&mut a, LANES.min(n - block * LANES), &mut overlap);
                }
                // Later pairs no longer touch this body. Height follows the system's final reach.
                self.bodies[at].place = a.place;
                reach = reach.max(flat(a.place).length() + a.size);
            }
            let reach = reach + 12.0;
            system.reach = if sys_members.is_empty() {
                0.0
            } else if self.energy > 0.0 {
                reach
            } else {
                // One that shrank and grew again would push the others back and forth.
                reach.max(system.reach)
            };
        }
        self.settle_sizes = sizes;
        self.settle_members = members;
        for body in &mut self.bodies {
            let spread = (chance(body.seed ^ 0x77) - 0.5) * self.systems[body.system].reach * 0.5;
            body.place.y = spread - f32::from(body.depth) * 24.0;
        }
        for system in &mut self.systems {
            let place = &mut system.place;
            (place.x, place.z) = (place.x * (1.0 - pull), place.z * (1.0 - pull));
        }
        let used: Vec<usize> = (0..self.systems.len()).filter(|at| self.systems[*at].reach > 0.0).collect();
        for _ in 0..2 {
            for (i, &a) in used.iter().enumerate() {
                for &b in &used[i + 1..] {
                    let gap = self.systems[a].reach + self.systems[b].reach + 26.0;
                    let way = flat(self.systems[b].place - self.systems[a].place);
                    let far_sq = way.x * way.x + way.z * way.z;
                    if far_sq < gap * gap {
                        let far = far_sq.sqrt();
                        overlap = overlap.max(gap - far);
                        let way = if far > 0.01 { way * (1.0 / far) } else { Vec3::new(1.0, 0.0, 0.0) };
                        let push = way * ((gap - far) * 0.5);
                        self.systems[a].place = self.systems[a].place - push;
                        self.systems[b].place = self.systems[b].place + push;
                    }
                }
                let system = &mut self.systems[a];
                let (out, least) = (flat(system.place).length().max(0.01), system.reach + CORE_RADIUS);
                if out < least {
                    system.place.x *= least / out;
                    system.place.z *= least / out;
                }
            }
        }
        self.energy *= 0.988;
        if self.energy == 0.0 && overlap < 0.05 {
            self.crowded = 0;
        }
    }

    /// Bodies related to `at` (parent, children, message peers) plus itself.
    pub fn around(&self, at: usize, time: i64) -> HashSet<usize> {
        if let Some(incident) = self.link_adj.get(at) {
            let mut out = HashSet::with_capacity(incident.len() + 1);
            out.insert(at);
            for &link_idx in incident {
                let link = &self.links[link_idx];
                if link.count_at(time) > 0 {
                    out.insert(link.to);
                    if let Some(from) = link.from {
                        out.insert(from);
                    }
                }
            }
            return out;
        }
        let ends = self.links.iter().filter(|link| {
            (link.to == at || link.from == Some(at)) && link.count_at(time) > 0
        });
        ends.flat_map(|link| [Some(link.to), link.from]).flatten().chain([at]).collect()
    }
}

/// Closest point to `near` clear of `taken` circles, searching from `turn`.
fn free_spot(taken: &[(Vec3, f32)], near: Vec3, turn: f32) -> Vec3 {
    let mut out = 0.0;
    loop {
        for step in 0..16_u8 {
            let turn = turn + f32::from(step) * std::f32::consts::TAU / 16.0;
            let at = flat(near) + Vec3::new(turn.cos() * out, 0.0, turn.sin() * out);
            if taken.iter().all(|(place, gap)| flat(*place - at).length() >= *gap) {
                return at;
            }
        }
        out += 6.0;
    }
}

fn flat(v: Vec3) -> Vec3 {
    Vec3::new(v.x, 0.0, v.z)
}

/// Stable graph body ID for a provider subagent or swarm worker.
pub fn provider_subagent_body_id(parent_agent_id: &str, subagent_id: &str) -> String {
    format!("provider:{parent_agent_id}:{subagent_id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::AgentSnapshot;
    use serde_json::json;

    #[test]
    fn provider_swarm_workers_and_nested_helpers_link_to_their_parents() {
        let entries = agents(&[("coord", "project", None)]);
        let mut provider_subagents: HashMap<String, Vec<ProviderSubagentDescriptor>> = HashMap::new();
        provider_subagents.insert(
            "coord".into(),
            vec![
                ProviderSubagentDescriptor {
                    id: "w-helper".into(),
                    parent_agent_id: "coord".into(),
                    parent_subagent_id: Some("w-lead".into()),
                    provider: "antigravity".into(),
                    title: Some("lead-helper".into()),
                    subtitle: Some("Swarm: Pipeline · working · Model B".into()),
                    status: "running".into(),
                    created_at: "2026-01-01T00:05:00Z".into(),
                    updated_at: "2026-01-01T00:06:00Z".into(),
                    ..Default::default()
                },
                ProviderSubagentDescriptor {
                    id: "w-lead".into(),
                    parent_agent_id: "coord".into(),
                    provider: "antigravity".into(),
                    title: Some("lead".into()),
                    subtitle: Some("Swarm: Pipeline · waiting · Model A".into()),
                    status: "completed".into(),
                    created_at: "2026-01-01T00:02:00Z".into(),
                    updated_at: "2026-01-01T00:03:00Z".into(),
                    ..Default::default()
                },
            ],
        );
        let provider_subagents = provider_subagents.into();
        let mut graph = AgentGraph::default();
        graph.sync_when_due_with_subagents(&entries, &provider_subagents, |e| e.identity().0);
        let coord_idx = graph.galaxy.find("coord").expect("coordinator node");
        let lead_idx = graph
            .galaxy
            .find(&provider_subagent_body_id("coord", "w-lead"))
            .expect("lead swarm worker node");
        let helper_idx = graph
            .galaxy
            .find(&provider_subagent_body_id("coord", "w-helper"))
            .expect("nested swarm helper node");
        assert_eq!(graph.galaxy.bodies[lead_idx].provider_parent.as_deref(), Some("coord"));
        assert_eq!(graph.galaxy.bodies[lead_idx].provider_subagent_id.as_deref(), Some("w-lead"));
        assert_eq!(graph.galaxy.bodies[helper_idx].status, AgentStatus::Running);
        assert!(graph.galaxy.links.iter().any(|l| l.kind == LinkKind::Started && l.from == Some(coord_idx) && l.to == lead_idx));
        assert!(graph.galaxy.links.iter().any(|l| l.kind == LinkKind::Started && l.from == Some(lead_idx) && l.to == helper_idx));
    }

    #[test]
    fn loaded_icon_recolors_the_existing_project() {
        let entries = agents(&[("one", "project", None)]);
        let mut graph = AgentGraph::default();
        graph.sync(&entries);
        let place = graph.galaxy.systems[0].place;
        let icon = Color32::from_rgb(32, 128, 224);
        graph.invalidate_projects();
        graph.sync_when_due(&entries, |_| icon);
        assert_eq!(graph.galaxy.systems.len(), 1);
        assert_eq!(graph.galaxy.systems[0].color, icon);
        assert_eq!(graph.galaxy.systems[0].place, place);
    }

    fn agents(list: &[(&str, &str, Option<&str>)]) -> Agents {
        let entry = |(at, (id, project, parent)): (usize, &(&str, &str, Option<&str>))| {
            let snapshot = AgentSnapshot {
                id: (*id).into(),
                title: Some(format!("Title of {id}")),
                cwd: format!("/work/{project}"),
                status: "idle".into(),
                created_at: Some(format!("2026-01-01T00:{at:02}:00Z")),
                updated_at: Some("2026-01-01T02:00:00Z".into()),
                labels: parent.map(|p| [("paseo.parent-agent-id".to_owned(), p.to_owned())].into()),
                ..Default::default()
            };
            ((*id).to_owned(), AgentEntry::from_snapshot(snapshot, None))
        };
        list.iter().enumerate().map(entry).collect::<HashMap<_, _>>().into()
    }

    fn said(from: Speaker, at: i64) -> Talk {
        Talk { from, at, text: "hi".into() }
    }

    fn page(entries: &[Value], extra: Value) -> Value {
        let rows: Vec<Value> = entries
            .iter()
            .enumerate()
            .map(|(at, item)| {
                json!({ "seqEnd": at + 1, "timestamp": format!("2026-01-01T00:00:{at:02}Z"), "item": item })
            })
            .collect();
        let mut page = json!({
            "direction": "tail", "error": null, "window": { "maxSeq": 90 }, "hasOlder": true,
            "endCursor": { "epoch": "e", "seq": 90 }, "entries": rows,
        });
        page.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        page
    }

    #[test]
    fn a_page_tells_who_wrote_and_how_long_the_history_is() {
        let entries = [
            json!({ "type": "user_message", "text": "Fix\nit" }),
            json!({ "type": "assistant_message", "text": "Sure" }),
            json!({ "type": "tool_call", "name": "agent_message", "detail": { "type": "unknown" },
                "agentMessage": { "event": "message", "sender": { "id": "a", "title": "A" }, "text": "ping" } }),
            json!({ "type": "tool_call", "name": "agent_finished",
                "detail": { "type": "plain_text", "label": "B", "text": "done" } }),
            json!({ "type": "tool_call", "name": "Bash", "detail": { "type": "shell", "label": "B" } }),
        ];
        let read = HistoryRead::from_page(&page(&entries, json!({}))).expect("a read");
        assert_eq!(read.entries, 90);
        assert!(read.has_older && !read.continues);
        assert_eq!(read.end, Some(TimelineCursor { epoch: "e".into(), seq: 90 }));
        assert_eq!(read.growth.len(), 5);
        let from: Vec<_> = read.talks.iter().map(|talk| talk.from.clone()).collect();
        assert_eq!(from, [Speaker::You, Speaker::Agent("a".into()), Speaker::Titled("B".into())]);
        assert_eq!(read.talks[0].text, "Fix it");

        assert_eq!(HistoryRead::from_page(&page(&[], json!({ "error": "gone" }))), None);
        assert_eq!(HistoryRead::from_page(&json!({})), None);
        let after = |reset: bool| page(&[], json!({ "direction": "after", "reset": reset }));
        assert!(HistoryRead::from_page(&after(false)).unwrap().continues);
        assert!(!HistoryRead::from_page(&after(true)).unwrap().continues);
    }

    #[test]
    fn a_long_history_keeps_its_ends_when_thinned() {
        let mut points: Vec<(i64, u64)> = (0..1001).map(|at| (at, at as u64)).collect();
        tidy(&mut points);
        assert!(points.len() <= GROWTH_POINTS && points.len() > GROWTH_POINTS / 3);
        assert_eq!((points[0], points[points.len() - 1]), ((0, 0), (1000, 1000)));
        assert!(points.is_sorted());
    }

    #[test]
    fn entries_out_of_order_or_older_than_their_agent_do_no_harm() {
        let mut points = vec![(50, 9), (10, 2), (30, 4), (40, 3)];
        tidy(&mut points);
        assert_eq!(points, [(10, 2), (30, 4), (40, 4), (50, 9)]);

        let agents = agents(&[("a", "p", None), ("b", "p", None)]);
        let mut graph = AgentGraph::default();
        let growth = vec![(1, 5), (2, 6)];
        graph.learn("a".into(), Some(HistoryRead { entries: 6, growth, ..Default::default() }));
        graph.sync(&agents);
        let galaxy = &graph.galaxy;
        let body = &galaxy.bodies[galaxy.find("a").unwrap()];
        assert!(body.created > 2 && body.growth.iter().all(|(at, _)| *at >= body.created));
        assert!(galaxy.activity.iter().all(|share| (0.0..=1.0).contains(share)));
    }

    #[test]
    fn histories_are_read_a_few_at_a_time_and_again_when_they_grew() {
        let mut agents = agents(&[("a", "p", None), ("b", "p", None), ("c", "p", None), ("d", "p", None)]);
        let mut graph = AgentGraph::default();
        let now = Instant::now();
        let first = graph.next_reads(&agents, now);
        assert_eq!(first.len(), READERS);
        assert!(first.iter().all(|(_, after)| after.is_none()));
        assert!(graph.next_reads(&agents, now).is_empty());

        let end = Some(TimelineCursor { epoch: "e".into(), seq: 5 });
        for (id, _) in &first {
            graph.learn(id.clone(), Some(HistoryRead { entries: 5, end: end.clone(), ..Default::default() }));
        }
        let rest = graph.next_reads(&agents, now);
        assert_eq!(rest.len(), 1);
        // Skip retries for unreadable entries.
        graph.learn(rest[0].0.clone(), None);
        assert_eq!(graph.progress(&agents), (4, 4));
        let later = Instant::now() + REREAD;
        assert!(graph.next_reads(&agents, later).is_empty());

        let id = first[0].0.clone();
        agents.get_mut(&id).unwrap().updated_secs = Some(2_000_000_000);
        assert!(graph.next_reads(&agents, Instant::now()).is_empty(), "too soon");
        assert_eq!(graph.next_reads(&agents, later), [(id.clone(), end)]);
        let more = HistoryRead {
            entries: 7,
            continues: true,
            talks: vec![said(Speaker::You, 9)],
            ..Default::default()
        };
        graph.learn(id.clone(), Some(more));
        assert_eq!(graph.histories[&id].read.entries, 7);
        assert!(graph.histories[&id].read.end.is_some(), "an empty page keeps the place");
        graph.sync(&agents);
        assert_eq!(graph.galaxy.flights.len(), 1, "a new message flies");

        // Retry requests from before the disconnect.
        agents.get_mut(&id).unwrap().updated_secs = Some(2_000_000_001);
        let later = Instant::now() + REREAD;
        assert_eq!(graph.next_reads(&agents, later).len(), 1);
        graph.disconnected();
        assert_eq!(graph.next_reads(&agents, later).len(), 1);
    }

    #[test]
    fn agents_are_looked_at_again_only_once_something_changed() {
        let mut agents = agents(&[("a", "p", None), ("b", "p", None)]);
        let mut graph = AgentGraph::default();
        for id in ["a", "b"] {
            graph.learn(id.into(), Some(HistoryRead { entries: 5, ..Default::default() }));
        }
        let color = |_: &AgentEntry| Color32::WHITE;
        // Whether it did, though time since the last one is no reason to wait.
        let syncs = |graph: &mut AgentGraph, agents: &Agents| {
            graph.synced = None;
            graph.sync_when_due(agents, color);
            graph.synced.is_some()
        };
        assert!(syncs(&mut graph, &agents));
        assert!(!syncs(&mut graph, &agents));
        assert_eq!(graph.progress(&agents), (2, 2));
        let _ = agents.get_mut("a");
        assert!(syncs(&mut graph, &agents), "an agent may have changed");
        agents.extend(self::agents(&[("c", "p", None)]).into_inner());
        assert_eq!(graph.progress(&agents), (2, 3));
        assert!(syncs(&mut graph, &agents));
        graph.learn("c".into(), Some(HistoryRead { entries: 5, ..Default::default() }));
        assert_eq!(graph.progress(&agents), (3, 3));
        assert!(syncs(&mut graph, &agents), "a history was read");
        graph.invalidate_projects();
        assert!(syncs(&mut graph, &agents), "a project may have another color");
        assert!(!syncs(&mut graph, &agents));
    }

    #[test]
    fn provider_subagents_that_change_reach_the_galaxy() {
        let agents = agents(&[("coord", "p", None)]);
        let mut workers = ProviderSubagents::default();
        let mut graph = AgentGraph::default();
        let mut status = |workers: &ProviderSubagents| {
            graph.synced = None;
            graph.sync_when_due_with_subagents(&agents, workers, |_| Color32::WHITE);
            let galaxy = &graph.galaxy;
            galaxy.find(&provider_subagent_body_id("coord", "w")).map(|at| galaxy.bodies[at].status)
        };
        assert_eq!(status(&workers), None);
        let worker = ProviderSubagentDescriptor {
            id: "w".into(),
            parent_agent_id: "coord".into(),
            status: "running".into(),
            ..Default::default()
        };
        workers.insert("coord".into(), vec![worker]);
        assert_eq!(status(&workers), Some(AgentStatus::Running));
        workers.get_mut("coord").unwrap()[0].status = "failed".into();
        assert_eq!(status(&workers), Some(AgentStatus::Failed));
        workers.clear();
        assert_eq!(status(&workers), None);
    }

    #[test]
    fn a_look_for_histories_to_read_is_good_for_a_moment() {
        let mut agents = agents(&[("a", "p", None)]);
        let mut graph = AgentGraph::default();
        graph.learn("a".into(), Some(HistoryRead { entries: 5, ..Default::default() }));
        let now = Instant::now();
        let mut looks = |agents: &Agents, at: Instant| {
            assert!(graph.next_reads(agents, at).is_empty());
            graph.all_read.is_some_and(|(_, found)| found == at)
        };
        assert!(looks(&agents, now));
        assert!(!looks(&agents, now + LOOK_AGAIN / 2));
        assert!(looks(&agents, now + LOOK_AGAIN), "one may be due by now");
        let _ = agents.get_mut("a");
        assert!(looks(&agents, now + LOOK_AGAIN * 3 / 2), "an agent may have changed");
    }

    #[test]
    fn totals_follow_the_time_what_is_hidden_and_the_agents() {
        let mut agents = agents(&[("a", "p", None), ("b", "q", None), ("c", "q", None)]);
        let start = seconds("2026-01-01T00:00:00Z").unwrap();
        let mut graph = AgentGraph::default();
        graph.agents_listed();
        graph.keep(&agents, "a");
        graph.sync(&agents);
        let count = |graph: &AgentGraph, after| graph.galaxy.totals(start + after).agents;
        assert_eq!([90, 90, 999, 999].map(|after| count(&graph, after)), [2, 2, 3, 3]);
        graph.galaxy.only = graph.galaxy.systems.iter().position(|system| system.name == "q");
        assert_eq!(count(&graph, 999), 2);
        graph.galaxy.only = None;
        assert_eq!(count(&graph, 999), 3);
        // It stays as an archived one.
        agents.remove("a");
        graph.sync(&agents);
        assert_eq!(count(&graph, 999), 3);
        graph.galaxy.hide_archived = true;
        assert_eq!(count(&graph, 999), 2);
        agents.remove("b");
        graph.sync(&agents);
        assert_eq!(count(&graph, 999), 1);
    }

    /// A database that is removed at the end.
    struct Temp(std::path::PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            Self(std::env::temp_dir().join(format!("hexu-ui-graph-{name}-{}.db", std::process::id())))
        }

        /// Loads the cached graph for `server` as at startup.
        fn recall(&self, server: &str) -> AgentGraph {
            let mut graph = AgentGraph::default();
            graph.take(store::Store::open(&self.0, server).unwrap().recall(10).unwrap());
            graph.agents_listed();
            graph
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            for end in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{end}", self.0.display()));
            }
        }
    }

    #[test]
    fn an_agent_that_paseo_no_longer_lists_stays_with_its_history() {
        let temp = Temp::new("kept");
        let mut agents = agents(&[("a", "p", None), ("b", "p", Some("a")), ("c", "q", None)]);
        let first = agents["a"].updated_secs.unwrap();
        let mut graph = AgentGraph::default();
        let read = HistoryRead {
            entries: 40,
            growth: vec![(first - 60, 10), (first, 40)],
            talks: vec![said(Speaker::Agent("a".into()), first), said(Speaker::Titled("Title of c".into()), first)],
            end: Some(TimelineCursor { epoch: "e".into(), seq: 40 }),
            ..Default::default()
        };
        graph.learn("b".into(), Some(read));
        graph.learn("c".into(), None);
        let mut kept = store::Store::open(&temp.0, "here").unwrap();
        kept.keep(["a", "b", "c"].map(|id| graph.kept(&agents, id).unwrap()).into(), 77);
        // Re-listing an agent preserves its history.
        kept.keep(vec![(store::retired(&agents["b"]), None)], 78);

        // The server lists none but a new one.
        agents.retain(|_, _| false);
        agents.extend(self::agents(&[("new", "p", None)]).into_inner());
        let mut graph = temp.recall("here");
        assert_eq!(graph.archive_since(), Some(78 - LOOK_BACK));
        graph.sync(&agents);
        let galaxy = &graph.galaxy;
        let body = |id: &str| &galaxy.bodies[galaxy.find(id).unwrap()];
        assert_eq!(galaxy.bodies.len(), 4);
        assert_eq!((body("b").entries, body("b").entries_at(first - 30)), (Some(40), 10.0));
        assert_eq!((body("b").title.as_str(), body("b").archived, body("new").archived), ("Title of b", true, false));
        assert_eq!((galaxy.systems[body("c").system].name.as_str(), body("c").heat), ("q", 0.0));
        assert_eq!(galaxy.links.iter().filter(|link| link.kind == LinkKind::Started).count(), 1);
        assert_eq!(galaxy.totals(i64::MAX).messages, 2);
        // What was read is not asked for again, and what could not be read is.
        let asked: Vec<_> = graph.next_reads(&agents, Instant::now()).into_iter().map(|(id, _)| id).collect();
        assert!(asked.contains(&"c".to_owned()) && !asked.contains(&"b".to_owned()), "{asked:?}");

        assert!(temp.recall("elsewhere").known.is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(temp.0.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn known_agents_wait_until_the_active_ones_are_listed() {
        let agents = agents(&[("a", "p", None), ("b", "p", None)]);
        let mut graph = AgentGraph::default();
        graph.keep(&agents, "a");
        graph.sync(&Agents::default());
        assert!(graph.galaxy.bodies.is_empty());
        graph.agents_listed();
        graph.sync(&agents);
        assert_eq!((graph.galaxy.bodies.len(), graph.archived.len()), (2, 0));
        // One that goes away is archived. The graph never read the other one.
        graph.sync(&Agents::default());
        assert_eq!(graph.archived.keys().collect::<Vec<_>>(), ["a"]);
        graph.reset_host();
        graph.sync(&Agents::default());
        assert!(graph.galaxy.bodies.is_empty());
    }

    #[test]
    fn a_history_that_was_lost_and_begun_anew_keeps_what_was_known() {
        let mut graph = AgentGraph::default();
        let read = |entries, growth: &[(i64, u64)], talks: &[i64]| HistoryRead {
            entries,
            growth: growth.to_vec(),
            talks: talks.iter().map(|at| said(Speaker::You, *at)).collect(),
            end: Some(TimelineCursor { epoch: "e".into(), seq: entries }),
            ..Default::default()
        };
        graph.learn("a".into(), Some(read(50, &[(100, 20), (200, 50)], &[100, 200])));
        let known = |graph: &AgentGraph| {
            let history = &graph.histories["a"];
            (history.read.entries, history.heard[&Speaker::You].times.clone())
        };
        graph.learn("a".into(), Some(HistoryRead::default()));
        assert_eq!(known(&graph), (50, vec![100, 200]));
        // Re-imported history tail with one new message.
        graph.learn("a".into(), Some(read(3, &[(200, 2), (300, 3)], &[200, 300])));
        assert_eq!(known(&graph), (50, vec![100, 200, 300]));
        assert_eq!(graph.histories["a"].read.growth, [(100, 20), (200, 50), (300, 50)]);
        assert_eq!(graph.histories["a"].read.end.as_ref().map(|end| end.seq), Some(3));
        // One that is longer replaces it.
        graph.learn("a".into(), Some(read(60, &[(400, 60)], &[400])));
        assert_eq!(known(&graph), (60, vec![400]));
    }

    #[test]
    fn links_join_those_who_started_and_wrote_to_each_other() {
        let agents =
            agents(&[("a", "p", None), ("b", "p", Some("a")), ("c", "q", Some("b")), ("x", "q", Some("gone"))]);
        let mut graph = AgentGraph::default();
        // Later than all of them were created.
        let start = seconds("2026-01-01T01:00:00Z").unwrap();
        let talks = vec![
            said(Speaker::Titled("Title of b".into()), start + 30),
            said(Speaker::Agent("c".into()), start + 20),
            said(Speaker::Agent("c".into()), start + 10),
            said(Speaker::Agent("a".into()), start + 5),
            said(Speaker::Agent("unknown".into()), start + 5),
            said(Speaker::You, start + 1),
        ];
        graph.learn("a".into(), Some(HistoryRead { entries: 6, talks, ..Default::default() }));
        graph.sync(&agents);
        let galaxy = &graph.galaxy;
        let at = |id: &str| galaxy.find(id).unwrap();
        let ends = |kind: LinkKind| {
            let of = galaxy.links.iter().filter(|link| link.kind == kind);
            of.map(|link| (link.from, link.to, link.times.clone())).collect::<Vec<_>>()
        };
        let started: Vec<_> = ends(LinkKind::Started).into_iter().map(|(from, to, _)| (from, to)).collect();
        assert_eq!(started, [(Some(at("a")), at("b")), (Some(at("b")), at("c"))]);
        let mut wrote = vec![
            (None, at("a"), vec![start + 1]),
            (Some(at("b")), at("a"), vec![start + 30]),
            (Some(at("c")), at("a"), vec![start + 10, start + 20]),
        ];
        wrote.sort();
        assert_eq!(ends(LinkKind::Wrote), wrote);
        assert_eq!((galaxy.totals(i64::MAX).messages, galaxy.totals(start + 20).messages), (3, 2));
        assert_eq!(galaxy.bodies[at("c")].depth, 2);
        assert_eq!(galaxy.around(at("a"), i64::MAX), HashSet::from([at("a"), at("b"), at("c")]));
    }

    /// Builds agents with creation times in seconds after the first.
    fn agents_from(list: &[(&str, Option<&str>, i64)]) -> (Agents, i64) {
        let first = seconds("2026-01-01T00:00:00Z").unwrap();
        let mut agents = agents(&list.iter().map(|(id, parent, _)| (*id, "p", *parent)).collect::<Vec<_>>());
        for (id, _, after) in list {
            agents.get_mut(*id).unwrap().snapshot.created_at =
                Some(jiff::Timestamp::from_second(first + after).unwrap().to_string());
        }
        (agents, first)
    }

    /// Plays from before the first moment to the end in steps, and counts the comets of each link.
    fn comets(galaxy: &mut Galaxy, first: i64, steps: &[i64]) -> HashMap<(Option<usize>, usize), usize> {
        let mut seen = HashMap::new();
        let mut from = first - 1;
        for step in steps {
            galaxy.replay(from, first + step);
            from = first + step;
            for flight in galaxy.flights.drain(..) {
                *seen.entry((flight.from, flight.to)).or_insert(0) += 1;
            }
        }
        seen
    }

    #[test]
    fn a_missing_or_circular_parent_leaves_the_agent_in_place() {
        let list = [("a", Some("gone"), 0), ("b", Some("c"), 5), ("c", Some("b"), 9), ("d", Some("d"), 9)];
        let (agents, first) = agents_from(&list);
        let mut graph = AgentGraph::default();
        let talks = vec![said(Speaker::Agent("gone".into()), first + 20), said(Speaker::You, first + 21)];
        graph.learn("a".into(), Some(HistoryRead { entries: 6, talks, ..Default::default() }));
        graph.sync(&agents);
        let galaxy = &mut graph.galaxy;
        let at = |galaxy: &Galaxy, id: &str| galaxy.find(id).unwrap();
        let (a, b, c) = (at(galaxy, "a"), at(galaxy, "b"), at(galaxy, "c"));
        assert_eq!(galaxy.bodies.len(), 4);
        assert_eq!((galaxy.bodies[a].depth, galaxy.bodies[at(galaxy, "d")].depth), (0, 0));
        let started = |l: &&Link| l.kind == LinkKind::Started;
        assert_eq!(galaxy.links.iter().filter(started).map(|l| (l.from, l.to)).collect::<Vec<_>>(),
            [(Some(c), b), (Some(b), c)]);
        assert_eq!(comets(galaxy, first, &[10, 30]), HashMap::from([((None, a), 1)]));
        for _ in 0..600 {
            galaxy.advance(0.05, Some(first + 7));
        }
        assert!(galaxy.bodies[b].presence > 0.9 && galaxy.bodies[c].presence < 0.1);
        assert!(galaxy.bodies.iter().all(|body| body.at.length().is_finite()));
    }

    #[test]
    fn a_replay_sends_messages_of_one_second_once() {
        let (agents, first) = agents_from(&[("a", None, 0), ("b", None, 0), ("c", None, 3)]);
        let mut graph = AgentGraph::default();
        let from = |id: &str, at: i64| said(Speaker::Agent(id.into()), first + at);
        let talks = vec![from("b", 0), from("b", 5), from("b", 5), from("c", 5), from("b", 6)];
        graph.learn("a".into(), Some(HistoryRead { entries: 6, talks, ..Default::default() }));
        graph.sync(&agents);
        let galaxy = &mut graph.galaxy;
        let (a, b, c) = (galaxy.find("a").unwrap(), galaxy.find("b").unwrap(), galaxy.find("c").unwrap());
        assert_eq!([0, 4, 5, 6].map(|at| galaxy.totals(first + at).messages), [1, 1, 4, 5]);
        // One comet per link and step, the first second included. Steps within a second send none.
        let seen = comets(galaxy, first, &[0, 4, 4, 5, 5, 6, 6]);
        assert_eq!(seen, HashMap::from([((Some(b), a), 3), ((Some(c), a), 1)]));
    }

    #[test]
    fn a_message_older_than_its_agents_waits_for_both() {
        let (agents, first) = agents_from(&[("a", None, 0), ("b", None, 50), ("c", None, 90)]);
        let mut graph = AgentGraph::default();
        let says = |id: &str, at: i64, text: &str| Talk {
            from: Speaker::Agent(id.into()),
            at: first + at,
            text: text.into(),
        };
        // Out of order (copied history or clock jump).
        let to_a = vec![says("b", 70, "newest"), says("b", 60, "older"), says("b", 10, "too early")];
        graph.learn("a".into(), Some(HistoryRead { entries: 6, talks: to_a, ..Default::default() }));
        let to_c = vec![says("a", 20, "copied")];
        graph.learn("c".into(), Some(HistoryRead { entries: 6, talks: to_c, ..Default::default() }));
        graph.sync(&agents);
        let galaxy = &mut graph.galaxy;
        assert_eq!([30, 50, 65, 80, 90].map(|at| galaxy.totals(first + at).messages), [0, 1, 2, 3, 4]);
        let wrote = |to: &str| {
            let to = galaxy.find(to);
            galaxy.links.iter().find(|l| l.kind == LinkKind::Wrote && Some(l.to) == to).unwrap()
        };
        assert_eq!((wrote("a").text_at(first + 80), wrote("a").text_at(first + 65)), ("newest", ""));
        assert_eq!(wrote("c").text_at(first + 95), "copied");
        let (a, b, c) = (galaxy.find("a").unwrap(), galaxy.find("b").unwrap(), galaxy.find("c").unwrap());
        let seen = comets(galaxy, first, &[30, 50, 65, 80, 90]);
        assert_eq!(seen, HashMap::from([((Some(b), a), 3), ((Some(a), c), 1)]));
    }

    #[test]
    fn a_batch_skips_distant_pairs_and_resolves_contacts_in_order() {
        let mut batch = Batch { x: [200.0; LANES], z: [0.0; LANES], size: [8.0; LANES] };
        let mut a = Disc { place: Vec3::default(), size: 9.0 };
        let mut overlap = 0.0;
        assert!(!batch.push(&mut a, LANES, &mut overlap));
        // The first push moves the disc into range of the second. Ignore the unused tail.
        batch.x[0] = 2.0;
        batch.x[1] = -27.0;
        batch.x[2] = 0.0;
        let mut expected = batch.clone();
        let mut scalar = a;
        let mut peak = 0.0;
        for i in 0..2 {
            expected.separate(&mut scalar, i, &mut peak);
        }
        assert!(batch.push(&mut a, 2, &mut overlap));
        assert_eq!((a.place, batch.x, batch.z, overlap), (scalar.place, expected.x, expected.z, peak));
    }

    #[test]
    fn layout_progress_depends_on_elapsed_time() {
        let layout = |frames| {
            let mut graph = AgentGraph::default();
            graph.sync(&agents(&[("a", "p", None), ("b", "p", None)]));
            graph.galaxy.advance(0.0, None);
            assert_eq!(graph.galaxy.energy, 1.0);
            for _ in 0..frames {
                graph.galaxy.advance(1.0 / frames as f32, None);
            }
            graph.galaxy.energy
        };
        assert_eq!(layout(30), layout(240));
    }

    #[test]
    fn the_layout_rests_after_a_fixed_number_of_steps() {
        for (count, entries) in [(3, 10), (120, 10), (120, 5_000_000)] {
            let ids: Vec<String> = (0..count).map(|i| format!("agent-{i}")).collect();
            let list: Vec<_> = ids.iter().map(|id| (id.as_str(), "p", None)).collect();
            let mut graph = AgentGraph::default();
            for id in &ids {
                graph.learn(id.clone(), Some(HistoryRead { entries, ..Default::default() }));
            }
            graph.sync(&agents(&list));
            let steps = (0..1000).take_while(|_| {
                graph.galaxy.advance(0.016, None);
                graph.galaxy.is_settling()
            });
            assert!(steps.count() < 300, "{count} agents with {entries} entries");
        }
    }

    /// Graphs of agents with 400 messages each, alternating sender IDs and titles.
    #[test]
    #[ignore = "measures, does not check"]
    fn how_long_a_large_galaxy_takes() {
        for (count, projects, senders) in [(664, 12, 6), (664, 1, 6), (664, 3, 400), (2300, 40, 6), (2300, 5, 6)] {
            let ids: Vec<(String, String)> =
                (0..count).map(|i| (format!("agent-{i}"), format!("project-{}", i % projects))).collect();
            let list: Vec<_> = ids.iter().map(|(id, project)| (id.as_str(), project.as_str(), None)).collect();
            let agents = agents(&list);
            let mut graph = AgentGraph::default();
            for (at, (id, _)) in ids.iter().enumerate() {
                let talks = (0..400).map(|i| {
                    let other = format!("agent-{}", (at * 7 + i % senders * 13) % count);
                    let titled = i % 2 == 0;
                    let from = if titled { Speaker::Titled(format!("Title of {other}")) } else { Speaker::Agent(other) };
                    said(from, 1_770_000_000 + i as i64)
                });
                let read = HistoryRead { entries: 1000 + at as u64 * 90, talks: talks.collect(), ..Default::default() };
                graph.learn(id.clone(), Some(read));
            }
            let start = Instant::now();
            graph.sync(&agents);
            let rebuild = start.elapsed();
            let mut frames: Vec<_> = (0..170)
                .map(|_| {
                    let start = Instant::now();
                    graph.galaxy.advance(0.016, None);
                    start.elapsed()
                })
                .collect();
            frames.sort_unstable();
            println!("{count} agents in {projects} projects, {} links: rebuild {rebuild:?}, layout per frame {:?}, at most {:?}, resting {}",
                graph.galaxy.links.len(), frames[85], frames[169], !graph.galaxy.is_settling());
        }
    }

    #[test]
    fn a_title_that_two_agents_share_names_neither() {
        let mut agents = agents(&[("a", "p", None), ("b", "p", None), ("c", "p", Some("a")), ("d", "p", None)]);
        for id in ["b", "c", "d"] {
            agents.get_mut(id).unwrap().snapshot.title = Some("Same".into());
        }
        let mut graph = AgentGraph::default();
        graph.sync(&agents);
        let galaxy = &graph.galaxy;
        let at = |id: &str| galaxy.find(id).unwrap();
        let same = Speaker::Titled("Same".into());
        assert_eq!(galaxy.speaker(&same, at("a")), Some(Some(at("c"))), "its own subagent");
        assert_eq!(galaxy.speaker(&same, at("d")), None);
    }

    #[test]
    fn nothing_overlaps_once_the_layout_rests() {
        let ids: Vec<(String, String)> =
            (0..90).map(|i| (format!("agent-{i}"), format!("project-{}", i % 7))).collect();
        let list: Vec<_> = ids.iter().map(|(id, project)| (id.as_str(), project.as_str(), None)).collect();
        let agents = agents(&list);
        let mut graph = AgentGraph::default();
        for (at, (id, _)) in ids.iter().enumerate() {
            let entries = (at * at * 5) as u64;
            graph.learn(id.clone(), Some(HistoryRead { entries, ..Default::default() }));
        }
        graph.sync(&agents);
        for _ in 0..400 {
            graph.galaxy.advance(0.05, None);
        }
        let galaxy = &graph.galaxy;
        assert!(!galaxy.is_settling());
        for (i, a) in galaxy.bodies.iter().enumerate() {
            assert!(a.at.x.is_finite() && a.at.y.is_finite() && a.at.z.is_finite());
            for b in &galaxy.bodies[i + 1..] {
                let far = flat(a.at - b.at).length();
                assert!(far > a.radius + b.radius, "{} and {} at {far}", a.id, b.id);
            }
        }
        for (i, a) in galaxy.systems.iter().enumerate() {
            assert!(flat(a.at).length() >= a.radius + CORE_RADIUS * 0.9);
            for b in &galaxy.systems[i + 1..] {
                assert!(flat(a.at - b.at).length() > a.radius + b.radius, "{} and {}", a.name, b.name);
            }
        }
        let radius = |id: &str| galaxy.bodies[galaxy.find(id).unwrap()].radius;
        assert!(radius("agent-80") > 2.0 * radius("agent-10"));

        // Refreshing the same agents preserves positions.
        let before: Vec<Vec3> = galaxy.bodies.iter().map(|b| b.place).collect();
        graph.sync(&agents);
        graph.galaxy.advance(0.05, None);
        assert_eq!(before, graph.galaxy.bodies.iter().map(|b| b.place).collect::<Vec<_>>());
    }

    #[test]
    fn the_past_shows_only_what_had_happened() {
        let agents = agents(&[("a", "p", None), ("b", "p", Some("a"))]);
        let start = seconds("2026-01-01T00:00:00Z").unwrap();
        let mut graph = AgentGraph::default();
        let read = HistoryRead {
            entries: 100,
            growth: vec![(start + 100, 50), (start + 200, 100)],
            talks: vec![said(Speaker::Agent("b".into()), start + 150)],
            ..Default::default()
        };
        graph.learn("a".into(), Some(read));
        graph.sync(&agents);
        let galaxy = &mut graph.galaxy;
        let (a, b) = (galaxy.find("a").unwrap(), galaxy.find("b").unwrap());
        let grown = [0, 50, 100, 150, 200, 999_999].map(|at| galaxy.bodies[a].entries_at(start + at));
        assert_eq!(grown, [0.0, 0.0, 50.0, 50.0, 100.0, 100.0]);

        for _ in 0..60 {
            galaxy.advance(0.05, Some(start + 30));
        }
        assert!(galaxy.bodies[a].presence > 0.9 && galaxy.bodies[b].presence < 0.1);
        galaxy.replay(start + 100, start + 140);
        assert!(galaxy.flights.is_empty());
        galaxy.replay(start + 140, start + 160);
        assert_eq!(galaxy.flights.iter().map(|f| (f.from, f.to)).collect::<Vec<_>>(), [(Some(b), a)]);
        for _ in 0..40 {
            galaxy.advance(0.05, Some(start + 160));
        }
        assert!(galaxy.flights.is_empty(), "it arrived");
        galaxy.replay(start + 140, start + 160);
        galaxy.advance(0.016, Some(start + 30));
        assert!(galaxy.flights.is_empty());
        assert_eq!(galaxy.bodies[b].presence, 0.0);
        assert_eq!(galaxy.systems[0].members, 1);
        assert_eq!(galaxy.around(a, start + 30), HashSet::from([a]));
        galaxy.advance(0.016, Some(start - 1));
        assert_eq!(galaxy.systems[0].members, 0);
    }

    #[test]
    fn an_agent_that_goes_away_leaves_the_others_in_place() {
        let mut agents = agents(&[("a", "p", None), ("b", "p", Some("a")), ("c", "p", None)]);
        let mut graph = AgentGraph::default();
        graph.sync(&agents);
        graph.galaxy.fly(&Speaker::Agent("b".into()), "c");
        let place = graph.galaxy.bodies[graph.galaxy.find("c").unwrap()].place;
        agents.remove("b");
        graph.sync(&agents);
        let galaxy = &graph.galaxy;
        assert_eq!((galaxy.bodies.len(), galaxy.links.len(), galaxy.flights.len()), (2, 0, 0));
        assert_eq!(galaxy.bodies[galaxy.find("c").unwrap()].place, place);
    }

    /// Forty families of an agent and its five subagents in eight projects, all read and at rest.
    fn families() -> (Agents, AgentGraph) {
        let ids: Vec<(String, String, Option<String>)> = (0..240)
            .map(|i| {
                let first = i / 6 * 6;
                (format!("agent-{i}"), format!("project-{}", i / 6 % 8), (i != first).then(|| format!("agent-{first}")))
            })
            .collect();
        let list: Vec<_> = ids.iter().map(|(id, project, up)| (id.as_str(), project.as_str(), up.as_deref())).collect();
        let (agents, mut graph) = (agents(&list), AgentGraph::default());
        for (at, (id, ..)) in ids.iter().enumerate() {
            let entries = (at as u64 * 37 % 90).pow(2);
            graph.learn(id.clone(), Some(HistoryRead { entries, ..Default::default() }));
        }
        graph.sync(&agents);
        for _ in 0..600 {
            graph.galaxy.advance(1.0 / 60.0, None);
        }
        assert!(!graph.galaxy.is_settling());
        (agents, graph)
    }

    /// How far each of the first `count` agents travels in five seconds.
    fn travelled(galaxy: &mut Galaxy, count: usize) -> Vec<f32> {
        let mut ways = vec![0.0; count];
        for _ in 0..300 {
            let before: Vec<Vec3> = galaxy.bodies.iter().map(|b| b.at).collect();
            galaxy.advance(1.0 / 60.0, None);
            for (way, (body, before)) in ways.iter_mut().zip(galaxy.bodies.iter().zip(before)) {
                *way += (body.at - before).length();
            }
        }
        ways
    }

    #[test]
    fn a_growing_history_moves_only_what_is_in_its_way() {
        let (agents, mut graph) = families();
        let at = graph.galaxy.find("agent-1").unwrap();
        let system = graph.galaxy.bodies[at].system;
        graph.learn("agent-1".into(), Some(HistoryRead { entries: 12_000, ..Default::default() }));
        graph.sync(&agents);
        let ways = travelled(&mut graph.galaxy, 240);
        let galaxy = &graph.galaxy;
        assert!(!galaxy.is_settling());
        assert!(ways.iter().sum::<f32>() / 240.0 < 3.0, "{ways:?}");
        for (a, body) in galaxy.bodies.iter().enumerate().filter(|(a, b)| *a != at && b.system == system) {
            let far = flat(body.at - galaxy.bodies[at].at).length();
            assert!(far > body.radius + galaxy.bodies[at].radius, "it overlaps {a}");
        }
    }

    #[test]
    fn a_new_agent_takes_a_free_place_near_its_parent() {
        let (mut all, mut graph) = families();
        all.extend(agents(&[("new", "project-1", Some("agent-6"))]).into_inner());
        graph.sync(&all);
        let galaxy = &mut graph.galaxy;
        let (new, parent) = (galaxy.find("new").unwrap(), galaxy.find("agent-6").unwrap());
        let place = galaxy.bodies[new].place;
        for body in galaxy.bodies.iter().filter(|b| b.id != "new" && b.system == galaxy.bodies[new].system) {
            let gap = radius_of(body.entries.unwrap_or(0) as f32) + radius_of(0.0) + 9.0;
            assert!(flat(body.place - place).length() >= gap, "{} is in the way", body.id);
        }
        assert!(flat(galaxy.bodies[parent].place - place).length() < 120.0);
        assert_eq!(galaxy.bodies[new].at, galaxy.bodies[parent].at, "it comes from its parent");
        let before: Vec<(Vec3, Vec3)> = galaxy.bodies.iter().map(|b| (flat(b.place), b.at)).collect();
        // Its project may need more room, so whole projects slide, straight to where they stay.
        for (at, way) in travelled(galaxy, 240).into_iter().enumerate() {
            let body = &galaxy.bodies[at];
            assert!((flat(body.place) - before[at].0).length() < 0.1, "{} lost its place", body.id);
            assert!(way < (body.at - before[at].1).length() + 0.5, "{} took a detour of {way}", body.id);
        }
    }

    #[test]
    fn reading_the_histories_moves_agents_straight_to_where_they_stay() {
        let (agents, read) = families();
        let mut graph = AgentGraph::default();
        graph.sync(&agents);
        travelled(&mut graph.galaxy, 240);
        let start: Vec<Vec3> = graph.galaxy.bodies.iter().map(|b| b.at).collect();
        let mut path = 0.0;
        for ids in read.galaxy.bodies.chunks(3) {
            for body in ids {
                graph.learn(body.id.clone(), Some(HistoryRead { entries: body.entries.unwrap(), ..Default::default() }));
            }
            graph.sync(&agents);
            for _ in 0..6 {
                let before: Vec<Vec3> = graph.galaxy.bodies.iter().map(|b| b.at).collect();
                graph.galaxy.advance(1.0 / 60.0, None);
                path += graph.galaxy.bodies.iter().zip(before).map(|(b, before)| (b.at - before).length()).sum::<f32>();
            }
        }
        path += travelled(&mut graph.galaxy, 240).iter().sum::<f32>();
        let net: f32 = graph.galaxy.bodies.iter().zip(start).map(|(b, start)| (b.at - start).length()).sum();
        assert!(path < net * 1.5, "{path} to get {net} away");
    }

    #[test]
    fn an_agent_that_changes_its_project_moves_alone() {
        let (mut all, mut graph) = families();
        let at = graph.galaxy.find("agent-1").unwrap();
        let before: Vec<Vec3> = graph.galaxy.bodies.iter().map(|b| b.at).collect();
        let entry = all.get_mut("agent-1").unwrap();
        (entry.project_label, entry.updated_secs) = ("new-project".into(), Some(1));
        graph.sync(&all);
        assert_eq!(graph.galaxy.bodies[at].at, before[at], "it does not jump");
        let ways = travelled(&mut graph.galaxy, 240);
        assert!(ways[at] > 50.0);
        assert!(ways.iter().enumerate().all(|(other, way)| other == at || *way < 0.5), "{ways:?}");
    }

    #[test]
    fn one_project_is_shown_without_the_others() {
        let list = [("a", "p", None), ("b", "p", Some("a")), ("c", "q", None), ("d", "q", Some("c"))];
        let agents = agents(&list);
        let mut graph = AgentGraph::default();
        let at = |id: &str| agents[id].updated_secs.unwrap();
        let from = |id: &str| Speaker::Agent(id.into());
        // The busiest link leads from one project to the other.
        for (id, talks) in [
            ("a", vec![said(from("c"), at("a")); 5]),
            ("b", vec![said(from("a"), at("b"))]),
            ("d", vec![said(from("c"), at("d")); 3]),
        ] {
            let growth = vec![(at(id), 40)];
            graph.learn(id.into(), Some(HistoryRead { entries: 40, growth, talks, ..Default::default() }));
        }
        graph.sync(&agents);
        let galaxy = &mut graph.galaxy;
        galaxy.advance(1.0, None);
        let everything = galaxy.totals(i64::MAX);
        let ranks = |galaxy: &Galaxy| galaxy.links.iter().map(|link| link.rank).collect::<Vec<_>>();
        let (span, activity, before) = (galaxy.span, galaxy.activity.clone(), ranks(galaxy));
        assert_eq!((everything.agents, everything.messages), (4, 9));
        assert_eq!(galaxy.extent(), (Vec3::default(), galaxy.radius()));

        let ids = |galaxy: &Galaxy| ["a", "b", "c", "d"].map(|id| galaxy.find(id).unwrap());
        let [a, b, c, d] = ids(galaxy);
        let q = galaxy.bodies[c].system;
        galaxy.launch(Some(c), a);
        galaxy.launch(Some(c), d);
        galaxy.show_only(Some(q));
        assert_eq!(galaxy.flights.iter().map(|f| (f.from, f.to)).collect::<Vec<_>>(), [(Some(c), d)]);
        let shown = galaxy.totals(i64::MAX);
        assert_eq!((shown.agents, shown.messages, shown.entries), (2, 3, 40.0));
        let first = galaxy.links.iter().find(|link| link.kind == LinkKind::Wrote && link.rank == 0).unwrap();
        assert_eq!((first.from, first.to), (Some(c), d), "its own links are drawn first");
        assert_eq!(galaxy.span.0, galaxy.bodies[c].created, "its time line begins with its first agent");
        for _ in 0..60 {
            galaxy.advance(0.1, None);
        }
        for (at, is_there) in [(a, false), (b, false), (c, true), (d, true)] {
            assert_eq!(galaxy.bodies[at].presence > 0.5, is_there, "{}", galaxy.bodies[at].id);
        }
        assert_eq!(galaxy.systems[galaxy.bodies[a].system].members, 0);
        assert_eq!(galaxy.extent(), galaxy.systems[q].extent());

        // Neither a replay nor a message that arrives now shows the others.
        galaxy.flights.clear();
        galaxy.replay(0, i64::MAX);
        assert_eq!(galaxy.flights.iter().map(|f| (f.from, f.to)).collect::<Vec<_>>(), [(Some(c), d)]);
        galaxy.fly(&from("a"), "b");
        assert_eq!(galaxy.flights.len(), 1);

        galaxy.show_only(None);
        assert_eq!((galaxy.totals(i64::MAX), ranks(galaxy)), (everything, before));
        assert_eq!((galaxy.span.0, &galaxy.activity), (span.0, &activity));
    }

    #[test]
    fn a_shown_project_stays_shown_until_it_has_no_agents() {
        let mut agents = agents(&[("a", "p", None), ("b", "p", None), ("c", "q", None)]);
        let mut graph = AgentGraph::default();
        graph.sync(&agents);
        let q = graph.galaxy.bodies[graph.galaxy.find("c").unwrap()].system;
        graph.galaxy.show_only(Some(q));
        graph.learn("a".into(), Some(HistoryRead { entries: 5, ..Default::default() }));
        graph.sync(&agents);
        assert_eq!((graph.galaxy.only(), graph.galaxy.totals(i64::MAX).agents), (Some(q), 1));

        let entry = agents.get_mut("c").unwrap();
        (entry.project_label, entry.updated_secs) = ("new name".into(), Some(2_000_000_000));
        graph.sync(&agents);
        assert_eq!((graph.galaxy.only(), graph.galaxy.totals(i64::MAX).agents), (None, 3));
    }
}
