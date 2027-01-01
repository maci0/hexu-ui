//! What the user has sent to agents, from the history that the server keeps on this computer. The
//! transcripts of agents do not say whether a message is from the user, another agent or a schedule.

#[cfg(not(target_arch = "wasm32"))]
use crate::agent_data::session_id;
#[cfg(not(target_arch = "wasm32"))]
use crate::scratch::History;
#[cfg(not(target_arch = "wasm32"))]
use crate::statistics::readers::{Shared, hash};
#[cfg(not(target_arch = "wasm32"))]
use crate::statistics::{Amount, Context, Event};
#[cfg(not(target_arch = "wasm32"))]
use rusqlite::OptionalExtension as _;
use serde::Deserialize;
#[cfg(not(target_arch = "wasm32"))]
use std::collections::HashMap;
#[cfg(not(target_arch = "wasm32"))]
use std::collections::hash_map::Entry;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;

/// How many rows are read at once. The server cannot shorten its log while a query runs.
const PAGE: i64 = 20_000;
/// How much of a prompt is kept to show it, in characters.
const SHOWN: usize = 300;
/// What the server sends after a restart unless another text is set, and what its plugin for
/// subscriptions sends after a change of accounts. Nothing else tells them from the user's own.
const AUTOMATIC: [&str; 2] = ["Resume working.", "Continue exactly where you left off."];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    /// The same for prompts that differ only in case, spaces and the marks at their end.
    pub key: i64,
    /// Its start, on one line.
    pub text: String,
}

#[cfg(not(target_arch = "wasm32"))]
impl Prompt {
    fn new(text: &str) -> Option<Self> {
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let same = line.to_lowercase();
        let same = same.trim_end_matches(['.', ',', ';', ':', '!', '?', '…', ' ']);
        if same.is_empty() {
            return None;
        }
        let mut shown: String = line.chars().take(SHOWN).collect();
        if shown.len() < line.len() {
            shown.push('…');
        }
        Some(Self { key: hash(&["prompt", same]), text: shown })
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native_prompts {
use super::*;

/// The text that the server is set to send after a restart.
fn resume_prompt(home: &Path) -> Option<String> {
    let config = std::fs::read(home.join("config.json")).ok()?;
    let config: serde_json::Value = serde_json::from_slice(&config).ok()?;
    config["agents"]["resumePrompt"].as_str().map(str::to_owned)
}

#[derive(Deserialize)]
struct Sent {
    item: Message,
    timestamp: String,
    #[serde(default)]
    provider: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Message {
    #[serde(default)]
    text: String,
    message_id: Option<String>,
    client_message_id: Option<String>,
}

/// Where the messages of a scope of the timeline went, or `None` when another agent or a schedule
/// started that agent.
fn context_of(history: &History, scope: i64) -> rusqlite::Result<Option<Context>> {
    let is_subagent = if history.has_subagent_cols { "s.subagent_id IS NOT NULL" } else { "0" };
    let mut query = history.db.prepare_cached(&format!(
        "SELECT coalesce(json_extract(a.record, '$.cwd'), ''),
                (SELECT handle FROM paseo_sessions WHERE agent_id = a.id ORDER BY previous LIMIT 1),
                {is_subagent} OR coalesce(
                    json_extract(a.record, '$.labels.\"paseo.parent-agent-id\"'),
                    json_extract(a.record, '$.labels.\"paseo.parent-server-id\"'),
                    json_extract(a.record, '$.labels.\"paseo.schedule-id\"'), '') <> ''
         FROM timeline_scopes s JOIN paseo_agents a ON a.id = s.agent_id WHERE s.id = ?1",
    ))?;
    let found = query.query_row([scope], |row| {
        let handle: Option<String> = row.get(1)?;
        let session = handle.as_deref().and_then(session_id).unwrap_or_default();
        let context = Context { folder: row.get(0)?, session, ..Context::default() };
        Ok((!row.get::<_, bool>(2)?).then_some(context))
    });
    Ok(found.optional()?.flatten())
}

/// The messages after the row `from`, and the last row there is. `Ok(None)` means it was stopped.
pub fn read(
    path: &Path,
    from: i64,
    shared: &Shared,
) -> Result<Option<(Vec<Event>, i64)>, String> {
    let history = History::open_file(path)?;
    let mut automatic: Vec<i64> = AUTOMATIC.iter().filter_map(|text| Prompt::new(text)).map(|p| p.key).collect();
    let set = path.parent().and_then(resume_prompt);
    automatic.extend(set.and_then(|text| Prompt::new(&text)).map(|prompt| prompt.key));
    read_rows(&history, from, &automatic, shared).map_err(|error| error.to_string())
}

/// What is read from the rows, and what they share.
struct Messages<'a> {
    history: &'a History,
    /// The keys of what the server sends on its own.
    automatic: &'a [i64],
    contexts: HashMap<i64, Option<Context>>,
    shared_contexts: HashMap<(i64, String), Arc<Context>>,
    events: Vec<Event>,
}

impl Messages<'_> {
    fn context(&mut self, scope: i64) -> rusqlite::Result<Option<&Context>> {
        let context = match self.contexts.entry(scope) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(free) => free.insert(context_of(self.history, scope)?),
        };
        Ok(context.as_ref())
    }

    /// Takes a row if the user sent it. One that cannot be parsed is left out.
    fn add(&mut self, scope: i64, row: &str) -> rusqlite::Result<()> {
        let Some(context) = self.context(scope)?.cloned() else { return Ok(()) };
        let Ok(sent) = serde_json::from_str::<Sent>(row) else { return Ok(()) };
        let Ok(at) = sent.timestamp.parse::<jiff::Timestamp>() else { return Ok(()) };
        let text = sent.item.text.trim_start();
        // The server puts its own notes in tags and one at the end of what an agent sends. `/loop` sends
        // the same again and again.
        let is_from_agent = text.contains("\n\n<paseo-message ");
        if is_from_agent || text.starts_with('<') || text.starts_with("/loop ") {
            return Ok(());
        }
        let Some(prompt) = Prompt::new(text).filter(|p| !self.automatic.contains(&p.key)) else {
            return Ok(());
        };
        // Copies of a chat have the ids and times of the first. The id alone is not enough, because
        // clients can number their messages from 1 again.
        let id = sent.item.message_id.or(sent.item.client_message_id);
        let id = id.unwrap_or_else(|| scope.to_string());
        let id = hash(&["paseo prompt", &id, &sent.timestamp]);
        let context = self
            .shared_contexts
            .entry((scope, sent.provider))
            .or_insert_with_key(|key| Arc::new(Context { provider: key.1.clone(), ..context }));
        self.events.push(Event {
            id,
            at: at.as_second(),
            size_class: 0,
            context: Arc::clone(context),
            amount: Amount::default(),
            prompt: Some(prompt),
        });
        Ok(())
    }
}

fn read_rows(
    history: &History,
    from: i64,
    automatic: &[i64],
    shared: &Shared,
) -> rusqlite::Result<Option<(Vec<Event>, i64)>> {
    let newest = history.newest_row()?;
    let (contexts, shared_contexts) = Default::default();
    let mut messages =
        Messages { history, automatic, contexts, shared_contexts, events: Vec::new() };
    // The first time, and when rows were numbered anew. Messages that are counted already are left
    // out later. Few of all rows are messages, and an index has those of a scope that are in use.
    if from == 0 || from > newest {
        let mut scopes = history.db.prepare("SELECT id FROM timeline_scopes")?;
        let scopes: Vec<i64> =
            scopes.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
        let mut query = history.db.prepare(
            "SELECT row FROM timeline_rows WHERE scope_id = ?1 AND item_type = 'user_message'
             AND retired_by IS NULL AND rowid <= ?2",
        )?;
        for scope in scopes {
            if shared.stopped() {
                return Ok(None);
            }
            if messages.context(scope)?.is_none() {
                continue;
            }
            let mut rows = query.query([scope, newest])?;
            while let Some(row) = rows.next()? {
                messages.add(scope, row.get_ref(0)?.as_str()?)?;
            }
        }
        return Ok(Some((messages.events, newest)));
    }
    let mut query = history.db.prepare(
        "SELECT scope_id, row FROM timeline_rows
         WHERE rowid > ?1 AND rowid <= ?2 AND item_type = 'user_message'",
    )?;
    let mut from = from;
    while from < newest {
        if shared.stopped() {
            return Ok(None);
        }
        let to = (from + PAGE).min(newest);
        let mut rows = query.query([from, to])?;
        while let Some(row) = rows.next()? {
            messages.add(row.get(0)?, row.get_ref(1)?.as_str()?)?;
        }
        from = to;
    }
    Ok(Some((messages.events, newest)))
}
} // mod native_prompts

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use native_prompts::read;
