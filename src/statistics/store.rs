//! Persistent SQLite usage store (survives agent transcript deletion).

use crate::statistics::readers::Mark;
use crate::statistics::{Amount, Context, Event, Prompts, Row, SLOT_SECS, Sent};
use rusqlite::{Connection, OptionalExtension as _, Transaction, TransactionBehavior, params};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Raised when the tables change. What they hold can be gone elsewhere, so it has to be moved over.
const LAYOUT: i64 = 1;

const TABLES: &str = "
    CREATE TABLE files (
        path TEXT PRIMARY KEY, offset INTEGER NOT NULL, size INTEGER NOT NULL,
        modified INTEGER NOT NULL, state TEXT NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE seen (id INTEGER PRIMARY KEY);
    CREATE TABLE contexts (
        id INTEGER PRIMARY KEY, provider TEXT NOT NULL, vendor TEXT NOT NULL, model TEXT NOT NULL,
        effort TEXT NOT NULL, session TEXT NOT NULL, subagent TEXT NOT NULL, folder TEXT NOT NULL,
        fast INTEGER NOT NULL, us_only INTEGER NOT NULL,
        UNIQUE (session, model, effort, subagent, folder, provider, vendor, fast, us_only)
    );
    CREATE TABLE usage (
        slot INTEGER NOT NULL, context INTEGER NOT NULL, size_class INTEGER NOT NULL,
        input INTEGER NOT NULL, cache_read INTEGER NOT NULL, cache_write INTEGER NOT NULL,
        cache_write_hour INTEGER NOT NULL, output INTEGER NOT NULL, reasoning INTEGER NOT NULL,
        requests INTEGER NOT NULL, searches INTEGER NOT NULL, reported INTEGER NOT NULL,
        added INTEGER NOT NULL, removed INTEGER NOT NULL, edits INTEGER NOT NULL,
        PRIMARY KEY (slot, context, size_class)
    ) WITHOUT ROWID;
";

/// What the server and the folders themselves say about the counts. Either can be gone later. An older
/// version of this app has no use for these, so they do not raise [`LAYOUT`].
const NAMES: &str = "
    CREATE TABLE IF NOT EXISTS agents (
        session TEXT PRIMARY KEY, agent TEXT NOT NULL, title TEXT NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS projects (
        folder TEXT PRIMARY KEY, project TEXT NOT NULL
    ) WITHOUT ROWID;
";

/// What the user has sent, by a hash of it. The text is kept from the second time on: one that was
/// sent once is never shown. An older version of this app has no use for these either.
const PROMPTS: &str = "
    CREATE TABLE IF NOT EXISTS prompts (
        prompt INTEGER NOT NULL, slot INTEGER NOT NULL, context INTEGER NOT NULL,
        count INTEGER NOT NULL, PRIMARY KEY (prompt, slot, context)
    ) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS prompt_texts (prompt INTEGER PRIMARY KEY, text TEXT NOT NULL);
";

#[derive(Debug, Default)]
pub struct Names {
    /// The agent on the server that had a session, and its title.
    pub agents: HashMap<String, (String, String)>,
    /// The project of each folder.
    pub projects: HashMap<String, String>,
}

pub struct Store {
    db: Connection,
    contexts: HashMap<Arc<Context>, i64>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, String> {
        // Paths and session ids are private, like the transcripts that they are from.
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            let mut options = std::fs::OpenOptions::new();
            options.create(true).append(true).mode(0o600);
            options.open(path).map_err(|error| error.to_string())?;
        }
        Self::prepare(path).map_err(|error| error.to_string())?.ok_or_else(|| {
            "a newer version of this app has changed the statistics".to_owned()
        })
    }

    fn prepare(path: &Path) -> rusqlite::Result<Option<Self>> {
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
             PRAGMA cache_size = -32768;
             PRAGMA mmap_size = 268435456;",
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
        begun.execute_batch(NAMES)?;
        begun.execute_batch(PROMPTS)?;
        begun.commit()?;
        Ok(Some(Self { db, contexts: HashMap::new() }))
    }

    pub fn marks(&self) -> rusqlite::Result<HashMap<String, Mark>> {
        let mut query = self.db.prepare("SELECT path, offset, size, modified, state FROM files")?;
        let rows = query.query_map([], |row| {
            let mark = Mark {
                offset: row.get(1)?,
                size: row.get::<_, i64>(2)?.cast_unsigned(),
                modified: row.get(3)?,
                state: row.get(4)?,
            };
            Ok((row.get(0)?, mark))
        })?;
        rows.collect()
    }

    /// Adds what was read from a file after `before`, and says how far it is read now. When another
    /// window has read it in the meantime, nothing is added. Requests that are counted already are
    /// left out.
    pub fn add(
        &mut self,
        path: &str,
        before: &Mark,
        events: &[Event],
        after: &Mark,
    ) -> rusqlite::Result<bool> {
        let begun = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let offset = begun
            .prepare_cached("SELECT offset FROM files WHERE path = ?1")?
            .query_row([path], |row| row.get::<_, i64>(0))
            .optional()?;
        if offset.unwrap_or(0) != before.offset {
            return Ok(false);
        }
        let mut new = Vec::new();
        let mut sums: HashMap<(i64, i64, u8), Amount> = HashMap::new();
        {
            let mut see = begun.prepare_cached("INSERT OR IGNORE INTO seen (id) VALUES (?1)")?;
            let mut sent_before = begun.prepare_cached("SELECT 1 FROM prompts WHERE prompt = ?1")?;
            let mut send = begun.prepare_cached(
                "INSERT INTO prompts VALUES (?1, ?2, ?3, 1) ON CONFLICT DO UPDATE SET count = count + 1",
            )?;
            let mut keep_text = begun.prepare_cached("INSERT OR IGNORE INTO prompt_texts VALUES (?1, ?2)")?;
            for event in events {
                if see.execute([event.id])? == 0 {
                    continue;
                }
                let context = match self.contexts.get(&event.context) {
                    Some(context) => *context,
                    None => {
                        let id = context_id(&begun, &event.context)?;
                        self.contexts.insert(Arc::clone(&event.context), id);
                        new.push(Arc::clone(&event.context));
                        id
                    }
                };
                let slot = event.at.div_euclid(SLOT_SECS);
                if let Some(prompt) = &event.prompt {
                    if sent_before.exists([prompt.key])? {
                        keep_text.execute(params![prompt.key, prompt.text])?;
                    }
                    send.execute([prompt.key, slot, context])?;
                    continue;
                }
                *sums.entry((slot, context, event.size_class)).or_default() += event.amount;
            }
            let mut count = begun.prepare_cached(
                "INSERT INTO usage VALUES
                     (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                 ON CONFLICT DO UPDATE SET
                     input = input + excluded.input,
                     cache_read = cache_read + excluded.cache_read,
                     cache_write = cache_write + excluded.cache_write,
                     cache_write_hour = cache_write_hour + excluded.cache_write_hour,
                     output = output + excluded.output,
                     reasoning = reasoning + excluded.reasoning,
                     requests = requests + excluded.requests,
                     searches = searches + excluded.searches,
                     reported = reported + excluded.reported,
                     added = added + excluded.added,
                     removed = removed + excluded.removed,
                     edits = edits + excluded.edits",
            )?;
            for ((slot, context, size_class), sum) in &sums {
                count.execute(params![
                    slot,
                    context,
                    size_class,
                    sum.input.cast_signed(),
                    sum.cache_read.cast_signed(),
                    sum.cache_write.cast_signed(),
                    sum.cache_write_hour.cast_signed(),
                    sum.output.cast_signed(),
                    sum.reasoning.cast_signed(),
                    sum.requests.cast_signed(),
                    sum.searches.cast_signed(),
                    sum.reported.cast_signed(),
                    sum.added.cast_signed(),
                    sum.removed.cast_signed(),
                    sum.edits.cast_signed(),
                ])?;
            }
            begun.prepare_cached("INSERT OR REPLACE INTO files VALUES (?1, ?2, ?3, ?4, ?5)")?.execute(
                params![path, after.offset, after.size.cast_signed(), after.modified, after.state],
            )?;
        }
        let done = begun.commit();
        if done.is_err() {
            // IDs came from the rolled-back transaction.
            for context in new {
                self.contexts.remove(&context);
            }
        }
        done.map(|()| true)
    }

    pub fn names(&self) -> rusqlite::Result<Names> {
        let tx = self.db.unchecked_transaction()?;
        let agents = {
            let mut query = tx.prepare_cached("SELECT session, agent, title FROM agents")?;
            let rows = query.query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let projects = {
            let mut query = tx.prepare_cached("SELECT folder, project FROM projects")?;
            let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        tx.commit()?;
        Ok(Names { agents, projects })
    }

    /// Upserts stored display names.
    pub fn keep_names(&mut self, names: &Names) -> rusqlite::Result<()> {
        if names.agents.is_empty() && names.projects.is_empty() {
            return Ok(());
        }
        let begun = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut agent = begun.prepare_cached("INSERT OR REPLACE INTO agents VALUES (?1, ?2, ?3)")?;
            for (session, (id, title)) in &names.agents {
                agent.execute([session, id, title])?;
            }
            let mut project = begun.prepare_cached("INSERT OR REPLACE INTO projects VALUES (?1, ?2)")?;
            for (folder, name) in &names.projects {
                project.execute([folder, name])?;
            }
        }
        begun.commit()
    }

    /// Every sum, the oldest first, and the prompts, with the contexts that both refer to by
    /// position.
    pub fn load(&self) -> rusqlite::Result<(Vec<Context>, Vec<Row>, Prompts)> {
        let tx = self.db.unchecked_transaction()?;
        let context_count = tx
            .query_row("SELECT count(*) FROM contexts", [], |row| row.get::<_, i64>(0))
            .unwrap_or(0)
            .max(0) as usize;
        let mut contexts = Vec::with_capacity(context_count);
        let mut positions = HashMap::with_capacity(context_count);
        {
            let mut query = tx.prepare_cached(
                "SELECT id, provider, vendor, model, effort, session, subagent, folder, fast, us_only
                 FROM contexts",
            )?;
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                positions.insert(row.get::<_, i64>(0)?, contexts.len() as u32);
                contexts.push(Context {
                    provider: row.get(1)?,
                    vendor: row.get(2)?,
                    model: row.get(3)?,
                    effort: row.get(4)?,
                    session: row.get(5)?,
                    subagent: row.get(6)?,
                    folder: row.get(7)?,
                    fast: row.get(8)?,
                    us_only: row.get(9)?,
                });
            }
        }
        let mut sums = Vec::new();
        {
            let mut query = tx.prepare_cached("SELECT * FROM usage ORDER BY slot, context, size_class")?;
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                // A context can be newer than the first query.
                let Some(context) = positions.get(&row.get::<_, i64>(1)?) else { continue };
                let count = |at: usize| row.get::<_, i64>(at).map(|count| count.max(0).cast_unsigned());
                sums.push(Row {
                    slot: row.get(0)?,
                    context: *context,
                    size_class: row.get(2)?,
                    amount: Amount {
                        input: count(3)?,
                        cache_read: count(4)?,
                        cache_write: count(5)?,
                        cache_write_hour: count(6)?,
                        output: count(7)?,
                        reasoning: count(8)?,
                        requests: count(9)?,
                        searches: count(10)?,
                        reported: count(11)?,
                        added: count(12)?,
                        removed: count(13)?,
                        edits: count(14)?,
                    },
                });
            }
        }
        let mut prompts = Prompts::default();
        {
            let mut query = tx.prepare_cached(
                "SELECT prompt, text, slot, context, count FROM prompts JOIN prompt_texts USING (prompt)
                 ORDER BY prompt",
            )?;
            let mut rows = query.query([])?;
            let mut last = None;
            while let Some(row) = rows.next()? {
                let Some(context) = positions.get(&row.get::<_, i64>(3)?) else { continue };
                let prompt: i64 = row.get(0)?;
                if last != Some(prompt) {
                    prompts.texts.push(row.get(1)?);
                    last = Some(prompt);
                }
                prompts.sent.push(Sent {
                    slot: row.get(2)?,
                    context: *context,
                    text: prompts.texts.len() as u32 - 1,
                    count: row.get::<_, i64>(4)?.max(0).cast_unsigned(),
                });
            }
        }
        tx.commit()?;
        Ok((contexts, sums, prompts))
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = self.db.execute_batch("PRAGMA optimize;");
    }
}

fn context_id(db: &Transaction<'_>, context: &Context) -> rusqlite::Result<i64> {
    let values = params![
        context.provider,
        context.vendor,
        context.model,
        context.effort,
        context.session,
        context.subagent,
        context.folder,
        context.fast,
        context.us_only,
    ];
    db.prepare_cached(
        "INSERT OR IGNORE INTO contexts
             (provider, vendor, model, effort, session, subagent, folder, fast, us_only)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?
    .execute(values)?;
    db.prepare_cached(
        "SELECT id FROM contexts WHERE provider = ?1 AND vendor = ?2 AND model = ?3
             AND effort = ?4 AND session = ?5 AND subagent = ?6 AND folder = ?7
             AND fast = ?8 AND us_only = ?9",
    )?
    .query_row(values, |row| row.get(0))
}
