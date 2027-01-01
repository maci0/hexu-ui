//! The graph keeps its own database because the server lists only recent archives and older transcripts may
//! disappear.

use super::{Heard, History, HistoryRead, Speaker};
use crate::protocol::{AgentSnapshot, AgentUsage};
use crate::state::AgentEntry;
use crate::subagents;
use crossbeam_channel::{Receiver, Sender};
#[cfg(not(target_arch = "wasm32"))]
use rusqlite::{Connection, OptionalExtension as _, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::path::Path;
use crate::time::{Duration, Instant};

const FILE: &str = "agent-graph.db";
/// Raised when the tables change. What they hold can be gone elsewhere, so it has to be moved over.
const LAYOUT: i64 = 1;
/// The graph starts with at most this many agents, those last active first. All are kept.
const MOST_RECALLED: i64 = 2000;

const TABLES: &str = "
    CREATE TABLE agents (
        server TEXT NOT NULL, id TEXT NOT NULL, updated INTEGER NOT NULL, agent TEXT NOT NULL,
        history TEXT, PRIMARY KEY (server, id)
    );
    CREATE INDEX agents_updated ON agents (server, updated);
    CREATE TABLE looks (server TEXT PRIMARY KEY, at INTEGER NOT NULL) WITHOUT ROWID;
";

/// An agent as the graph shows it once the server no longer lists it.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Agent {
    title: Option<String>,
    provider: String,
    model: Option<String>,
    folder: String,
    project: String,
    created: Option<String>,
    updated: Option<String>,
    archived: Option<String>,
    parent: Option<String>,
    context_used: Option<u64>,
    context_window: Option<u64>,
}

impl Agent {
    fn of(entry: &AgentEntry) -> Self {
        let snapshot = &entry.snapshot;
        let usage = snapshot.last_usage.as_ref();
        Self {
            title: snapshot.title.clone(),
            provider: snapshot.provider.clone(),
            model: snapshot.model.clone(),
            folder: snapshot.cwd.clone(),
            project: entry.project_label.clone(),
            created: snapshot.created_at.clone(),
            updated: snapshot.updated_at.clone(),
            archived: snapshot.archived_at.clone(),
            parent: subagents::parent_id(snapshot).map(str::to_owned),
            context_used: usage.and_then(|usage| usage.context_window_used_tokens),
            context_window: usage.and_then(|usage| usage.context_window_max_tokens),
        }
    }

    fn entry(self, id: String) -> AgentEntry {
        let usage = AgentUsage {
            context_window_used_tokens: self.context_used,
            context_window_max_tokens: self.context_window,
            ..AgentUsage::default()
        };
        let snapshot = AgentSnapshot {
            id,
            title: self.title,
            provider: self.provider,
            model: self.model,
            cwd: self.folder,
            status: "closed".into(),
            archived_at: self.archived.or_else(|| self.updated.clone()).or(Some(String::new())),
            created_at: self.created,
            updated_at: self.updated,
            labels: self.parent.map(|parent| [(subagents::PARENT_LABEL.to_owned(), parent)].into()),
            last_usage: Some(usage),
            ..AgentSnapshot::default()
        };
        AgentEntry { project_label: self.project, ..AgentEntry::from_snapshot(snapshot, None) }
    }
}

/// `entry` as it is once the server no longer lists it.
pub(super) fn retired(entry: &AgentEntry) -> AgentEntry {
    Agent::of(entry).entry(entry.snapshot.id.clone())
}

#[derive(Serialize, Deserialize)]
struct Saved {
    read: HistoryRead,
    heard: Vec<(Speaker, Heard)>,
    of: i64,
}

pub(super) type Kept = (AgentEntry, Option<History>);

/// What earlier looks have learned.
#[derive(Default)]
pub(super) struct Recalled {
    pub agents: Vec<Kept>,
    /// When all archived agents were last listed, in Unix seconds.
    pub looked: Option<i64>,
}

enum Job {
    Keep(Vec<Kept>),
    Looked(i64),
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) struct Store {
    db: Connection,
    server: String,
}

#[cfg(not(target_arch = "wasm32"))]
impl Store {
    pub fn open(path: &Path, server: &str) -> Result<Self, String> {
        // Titles and the start of messages are private, like the chats that they are from.
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            let mut options = std::fs::OpenOptions::new();
            options.create(true).append(true).mode(0o600);
            options.open(path).map_err(|error| error.to_string())?;
        }
        Self::prepare(path, server)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "a newer version of this app has changed the file".to_owned())
    }

    fn prepare(path: &Path, server: &str) -> rusqlite::Result<Option<Self>> {
        let mut db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(10))?;
        let pages: i64 = db.pragma_query_value(None, "page_count", |row| row.get(0))?;
        if pages == 0 {
            let _ = db.pragma_update(None, "page_size", 16_384);
        }
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        let _ = db.execute_batch(
            "PRAGMA temp_store = MEMORY;
             PRAGMA cache_size = -16384;
             PRAGMA mmap_size = 67108864;",
        );
        let begun = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let layout: i64 = begun.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if layout > LAYOUT {
            return Ok(None);
        }
        if layout == 0 {
            begun.execute_batch(TABLES)?;
            begun.pragma_update(None, "user_version", LAYOUT)?;
        }
        begun.commit()?;
        Ok(Some(Self { db, server: server.to_owned() }))
    }

    pub fn recall(&self, most: i64) -> rusqlite::Result<Recalled> {
        let tx = self.db.unchecked_transaction()?;
        let mut agents = Vec::with_capacity(most.clamp(0, 4096) as usize);
        {
            let mut query = tx.prepare_cached(
                "SELECT id, agent, history FROM agents WHERE server = ?1 ORDER BY updated DESC LIMIT ?2",
            )?;
            let mut rows = query.query(params![self.server, most])?;
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                let agent_json = row.get_ref(1)?.as_str()?;
                let Ok(agent) = serde_json::from_str::<Agent>(agent_json) else {
                    log::warn!("cannot read what the agent graph keeps about {id}");
                    continue;
                };
                let history = row
                    .get_ref(2)?
                    .as_str()
                    .ok()
                    .and_then(|text| serde_json::from_str::<Saved>(text).ok())
                    .map(|Saved { read, heard, of }| History {
                        read,
                        heard: heard.into_iter().collect(),
                        of,
                        at: Instant::now(),
                    });
                agents.push((agent.entry(id), history));
            }
        }
        let looked = tx
            .query_row("SELECT at FROM looks WHERE server = ?1", [&self.server], |row| row.get(0))
            .optional()?;
        tx.commit()?;
        Ok(Recalled { agents, looked })
    }

    /// An agent without a history keeps the one that it has here. Another window can know more.
    fn save(&mut self, jobs: impl Iterator<Item = Job>) -> rusqlite::Result<()> {
        let begun = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for job in jobs {
            let agents = match job {
                Job::Keep(agents) => agents,
                Job::Looked(at) => {
                    begun.execute("INSERT OR REPLACE INTO looks VALUES (?1, ?2)", params![self.server, at])?;
                    continue;
                }
            };
            let mut keep = begun.prepare_cached(
                "INSERT INTO agents VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO UPDATE SET
                     updated = excluded.updated, agent = excluded.agent,
                     history = coalesce(excluded.history, history)
                 WHERE excluded.updated >= updated",
            )?;
            for (entry, history) in agents {
                let history = history.map(|History { read, heard, of, .. }| {
                    serde_json::to_string(&Saved { read, heard: heard.into_iter().collect(), of })
                });
                let (Ok(agent), Ok(history)) = (serde_json::to_string(&Agent::of(&entry)), history.transpose())
                else {
                    continue;
                };
                let updated = entry.updated_secs.unwrap_or(0);
                keep.execute(params![self.server, entry.snapshot.id, updated, agent, history])?;
            }
        }
        begun.commit()
    }

    #[cfg(test)]
    pub fn keep(&mut self, agents: Vec<Kept>, looked: i64) {
        self.save([Job::Keep(agents), Job::Looked(looked)].into_iter()).expect("save");
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Store {
    fn drop(&mut self) {
        let _ = self.db.execute_batch("PRAGMA optimize;");
    }
}

/// The store on a thread of its own.
pub(super) struct Memory {
    jobs: Sender<Job>,
    pub recalled: Receiver<Recalled>,
}

impl Memory {
    /// Starts loading persisted agents for `server`.
    #[cfg(target_arch = "wasm32")]
    pub fn open(_dir: &Path, _server: &str, _ctx: &egui::Context) -> Option<Self> {
        None
    }

    /// Starts loading persisted agents for `server`.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open(dir: &Path, server: &str, ctx: &egui::Context) -> Option<Self> {
        let (jobs, work) = crossbeam_channel::unbounded::<Job>();
        let (tx, recalled) = crossbeam_channel::bounded(1);
        let (dir, server, ctx) = (dir.to_owned(), server.to_owned(), ctx.clone());
        let run = move || {
            let opened = std::fs::create_dir_all(&dir)
                .map_err(|error| error.to_string())
                .and_then(|()| Store::open(&dir.join(FILE), &server));
            let mut store = match opened {
                Ok(store) => store,
                Err(error) => {
                    log::warn!("the agent graph cannot keep what it learns: {error}");
                    drop(tx);
                    return crate::pane::wake_panes(&ctx, &[crate::pane::Pane::Sidebar, crate::pane::Pane::Conversation]);
                }
            };
            let recalled = store.recall(MOST_RECALLED).unwrap_or_else(|error| {
                log::warn!("cannot read what the agent graph has learned: {error}");
                Recalled::default()
            });
            let _ = tx.send(recalled);
            crate::pane::wake_panes(&ctx, &[crate::pane::Pane::Sidebar, crate::pane::Pane::Conversation]);
            while let Ok(job) = work.recv() {
                if let Err(error) = store.save(std::iter::once(job).chain(work.try_iter())) {
                    log::warn!("cannot keep what the agent graph has learned: {error}");
                }
            }
        };
        let spawned = std::thread::Builder::new().name("hexu-agent-graph".into()).spawn(run);
        if let Err(error) = &spawned {
            log::warn!("the agent graph cannot keep what it learns: {error}");
        }
        spawned.ok().map(|_| Self { jobs, recalled })
    }

    // A send fails when the file could not be opened, which is logged then.
    pub fn keep(&self, agents: Vec<Kept>) {
        let _ = self.jobs.send(Job::Keep(agents));
    }

    pub fn looked(&self, at: i64) {
        let _ = self.jobs.send(Job::Looked(at));
    }
}
