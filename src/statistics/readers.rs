//! Reads what coding agents keep about their requests and edits, and the server about what the user has
//! sent them. Nothing there is changed.

use crate::agent_data::Homes;
use crate::protocol::line_diff::unified_diff_stats;
use crate::scratch::own_use;
use crate::statistics::{Amount, Context, Event, prices, prompts};
use memchr::memmem::Finder;
use memchr::{memchr_iter, memrchr};
use rusqlite::{Connection, OpenFlags};
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufRead as _, BufReader, Read, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

const BLOCK: usize = 1 << 20;
/// A longer line is no record of an agent.
const MAX_LINE: usize = 512 << 20;
/// How long after its start a request can end and still be found by a later look, in milliseconds.
const LONGEST_REQUEST: i64 = 24 * 3600 * 1000;

/// How agents store what they did. Grok and Cursor keep no token counts on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Claude,
    Codex,
    /// [`Format::Codex`] in a file that is compressed and no longer written.
    CodexArchive,
    OpenCode,
    Antigravity,
    Microagent,
    /// What the user has sent to agents of any provider.
    Paseo,
}

impl Format {
    pub const fn provider(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex | Self::CodexArchive => "codex",
            Self::OpenCode => "opencode",
            Self::Antigravity => "antigravity",
            Self::Microagent => "microagent",
            Self::Paseo => "paseo",
        }
    }
}

/// A file or database that an agent writes.
#[derive(Clone, Debug)]
pub struct Source {
    pub format: Format,
    pub path: PathBuf,
    pub size: u64,
    /// Nanoseconds since 1970.
    pub modified: i64,
}

/// How far a source has been read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mark {
    /// Bytes of a file, milliseconds since 1970 in a database that is read by time, or the last row
    /// of the history of the server.
    pub offset: i64,
    pub size: u64,
    pub modified: i64,
    /// Carried-forward JSON context from prior lines.
    pub state: String,
}

/// What all threads that read share.
#[derive(Debug, Default)]
pub struct Shared {
    pub stop: AtomicBool,
    pub total: AtomicU64,
    pub read: AtomicU64,
}

impl Shared {
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// Where conversations of Antigravity ran, which of them started them, and their subagent name.
pub type Conversations = HashMap<String, (String, String, String)>;

fn time_of(meta: &std::fs::Metadata) -> i64 {
    let since = meta.modified().ok().and_then(|at| at.duration_since(SystemTime::UNIX_EPOCH).ok());
    since.map_or(0, |since| since.as_nanos() as i64)
}

/// SQLite's 4-byte file change counter (header offset 24), so commits within one filesystem
/// timestamp tick that do not grow the file still invalidate the cached `Mark`.
fn sqlite_change_counter(path: &Path) -> u32 {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else { return 0 };
    if file.seek(SeekFrom::Start(24)).is_err() {
        return 0;
    }
    let mut bytes = [0u8; 4];
    file.read_exact(&mut bytes).ok().map_or(0, |()| u32::from_be_bytes(bytes))
}

struct Lister {
    sources: Vec<Source>,
    seen: HashSet<PathBuf>,
}

impl Lister {
    /// Accounts can share a folder through links.
    fn enter(&mut self, dir: &Path) -> Option<PathBuf> {
        let dir = dir.canonicalize().ok()?;
        self.seen.insert(dir.clone()).then_some(dir)
    }

    fn walk(&mut self, dir: &Path, depth: usize, format: &impl Fn(&str) -> Option<Format>) {
        let Some(dir) = self.enter(dir) else { return };
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let (path, name) = (entry.path(), entry.file_name());
            let Some(name) = name.to_str() else { continue };
            let Ok(kind) = entry.file_type() else { continue };
            // A project that was moved has a link to the folder with its sessions.
            let is_dir = kind.is_dir() || (kind.is_symlink() && path.is_dir());
            if is_dir && depth > 0 {
                self.walk(&path, depth - 1, format);
            } else if kind.is_file()
                && let Some(format) = format(name)
            {
                self.add(format, path);
            }
        }
    }

    fn add(&mut self, format: Format, path: PathBuf) {
        let Ok(meta) = path.metadata() else { return };
        if !meta.is_file() || own_use(&meta).is_none() {
            return;
        }
        let (mut size, mut modified) = (meta.len(), time_of(&meta));
        if matches!(format, Format::OpenCode | Format::Antigravity | Format::Paseo) {
            if let Ok(log) = log_of(&path).metadata() {
                size += log.len();
                modified = modified.max(time_of(&log));
            }
            modified = modified.wrapping_add(i64::from(sqlite_change_counter(&path)));
        }
        self.sources.push(Source { format, path, size, modified });
    }
}

/// The log of a SQLite database, with what is not in the main file yet.
fn log_of(path: &Path) -> PathBuf {
    let mut log = path.as_os_str().to_owned();
    log.push("-wal");
    log.into()
}

/// Everything in the folders of agents that can hold token counts, and the history of the server.
pub fn sources(homes: &Homes) -> Vec<Source> {
    let mut lister = Lister { sources: Vec::new(), seen: HashSet::new() };
    let lines = |format| move |name: &str| name.ends_with(".jsonl").then_some(format);
    let codex = |name: &str| match name {
        _ if name.ends_with(".jsonl") => Some(Format::Codex),
        _ if name.ends_with(".jsonl.zst") => Some(Format::CodexArchive),
        _ => None,
    };
    for (provider, home) in homes {
        match *provider {
            "claude" => lister.walk(&home.join("projects"), 6, &lines(Format::Claude)),
            "codex" => {
                lister.walk(&home.join("sessions"), 4, &codex);
                lister.walk(&home.join("archived_sessions"), 4, &codex);
            }
            "opencode" => {
                if let Some(home) = lister.enter(home) {
                    lister.add(Format::OpenCode, home.join("opencode.db"));
                }
            }
            "antigravity" => {
                let format = |name: &str| name.ends_with(".db").then_some(Format::Antigravity);
                lister.walk(&home.join("conversations"), 0, &format);
            }
            "microagent" => {
                lister.walk(&home.join("sessions"), 2, &lines(Format::Microagent));
                if home.file_name().and_then(|name| name.to_str()) != Some(".microagent") {
                    lister.walk(home, 2, &lines(Format::Microagent));
                }
            }
            "paseo" => {
                if let Some(home) = lister.enter(home) {
                    lister.add(Format::Paseo, home.join("paseo.db"));
                }
            }
            _ => {}
        }
    }
    lister.sources
}

/// FNV-1a with a last mix. Ids are kept, so this must never change.
pub fn hash(parts: &[&str]) -> i64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in parts.iter().flat_map(|part| part.bytes().chain([0xff])) {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    hash = (hash ^ (hash >> 32)).wrapping_mul(0xd6e8_feb8_6659_fd93);
    (hash ^ (hash >> 32)).cast_signed()
}

fn unix_time(text: &str) -> Option<i64> {
    Some(text.parse::<jiff::Timestamp>().ok()?.as_second())
}

/// Event collector deduplicating shared context.
struct Events {
    list: Vec<Event>,
    context: Arc<Context>,
}

impl Events {
    fn new(context: Context) -> Self {
        Self { list: Vec::new(), context: Arc::new(context) }
    }

    /// Changes one part of the context for what follows.
    fn set(&mut self, part: impl Fn(&mut Context) -> &mut String, value: &str) {
        let mut context = (*self.context).clone();
        if part(&mut context) != value {
            value.clone_into(part(&mut context));
            self.context = Arc::new(context);
        }
    }

    fn push(&mut self, id: i64, at: i64, amount: Amount) {
        let prompt =
            amount.input + amount.cache_read + amount.cache_write + amount.cache_write_hour;
        let size_class = if amount.requests > 0 { prices::size_class(prompt) } else { 0 };
        let context = Arc::clone(&self.context);
        self.list.push(Event { id, at, size_class, context, amount, prompt: None });
    }
}

/// Passes on each line that ends, and returns how many bytes those take, or `None` when stopped.
/// `finished` files have no more to come, so their last line counts without an end.
fn each_line(
    mut from: impl Read,
    finished: bool,
    shared: &Shared,
    mut each: impl FnMut(&[u8]),
) -> io::Result<Option<u64>> {
    let mut buffer = vec![0; BLOCK];
    let (mut filled, mut done) = (0, 0);
    loop {
        if shared.stopped() {
            return Ok(None);
        }
        if filled == buffer.len() {
            if filled >= MAX_LINE {
                return Err(io::Error::other("a line is too long"));
            }
            buffer.resize(filled * 2, 0);
        }
        let read = match from.read(&mut buffer[filled..]) {
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if read == 0 {
            if finished && filled > 0 {
                each(&buffer[..filled]);
                done += filled as u64;
            }
            return Ok(Some(done));
        }
        let last = memrchr(b'\n', &buffer[filled..filled + read]).map(|at| filled + at + 1);
        filled += read;
        let Some(end) = last else { continue };
        let mut start = 0;
        for at in memchr_iter(b'\n', &buffer[..end]) {
            each(&buffer[start..at]);
            start = at + 1;
        }
        buffer.copy_within(end..filled, 0);
        filled -= end;
        done += end as u64;
    }
}

/// Counts bytes read from a file to track progress.
struct Counted<'a> {
    file: File,
    shared: &'a Shared,
}

impl Read for Counted<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.file.read(buffer)?;
        self.shared.read.fetch_add(read as u64, Ordering::Relaxed);
        Ok(read)
    }
}

/// How much of a source is read after `mark`, in bytes.
pub fn left(source: &Source, mark: &Mark) -> u64 {
    match source.format {
        Format::Claude | Format::Codex | Format::Microagent => {
            source.size.checked_sub(mark.offset.cast_unsigned()).unwrap_or(source.size)
        }
        // Its messages are a small part of it.
        Format::Paseo => 0,
        _ => source.size,
    }
}

/// Reads incremental records since `mark` (`Ok(None)` if stopped).
pub fn read(
    source: &Source,
    mark: &Mark,
    conversations: &Conversations,
    shared: &Shared,
) -> Result<Option<(Vec<Event>, Mark)>, String> {
    let mut next = Mark { size: source.size, modified: source.modified, ..Mark::default() };
    let fail = |error: &dyn std::fmt::Display| error.to_string();
    let events = match source.format {
        Format::OpenCode => {
            let since = (mark.offset - LONGEST_REQUEST).max(0);
            let read = open_code(&source.path, since, shared).map_err(|error| fail(&error))?;
            shared.read.fetch_add(source.size, Ordering::Relaxed);
            let Some((events, newest)) = read else { return Ok(None) };
            next.offset = newest.max(mark.offset);
            events
        }
        Format::Antigravity => {
            let events = antigravity(&source.path, conversations).map_err(|error| fail(&error))?;
            shared.read.fetch_add(source.size, Ordering::Relaxed);
            events
        }
        Format::Paseo => {
            let read = prompts::read(&source.path, mark.offset, shared)?;
            let Some((events, newest)) = read else { return Ok(None) };
            next.offset = newest;
            events
        }
        Format::Claude | Format::Codex | Format::CodexArchive | Format::Microagent => {
            let mut file = File::open(&source.path).map_err(|error| fail(&error))?;
            let length = file.metadata().map_err(|error| fail(&error))?.len();
            // A file that got shorter was written anew.
            let goes_on = source.format != Format::CodexArchive
                && u64::try_from(mark.offset).is_ok_and(|offset| offset <= length);
            let from = if goes_on { mark.offset } else { 0 };
            file.seek(SeekFrom::Start(from.cast_unsigned())).map_err(|error| fail(&error))?;
            let state = if from > 0 { mark.state.as_str() } else { "" };
            let mut lines = Lines::new(source, state);
            let file = Counted { file, shared };
            let done = if source.format == Format::CodexArchive {
                unpack(file, shared, |line| lines.take(line))
            } else {
                each_line(file, false, shared, |line| lines.take(line))
            };
            let Some(done) = done.map_err(|error| fail(&error))? else { return Ok(None) };
            next.offset = from + done.cast_signed();
            next.state = lines.state();
            lines.events.list
        }
    };
    Ok(Some((events, next)))
}

/// Streams lines from a `zstd`-compressed file.
fn unpack(
    file: impl Read,
    shared: &Shared,
    mut each: impl FnMut(&[u8]),
) -> io::Result<Option<u64>> {
    let mut file = BufReader::with_capacity(BLOCK, file);
    while !file.fill_buf()?.is_empty() {
        let frame = ruzstd::decoding::StreamingDecoder::new(&mut file).map_err(io::Error::other)?;
        if each_line(frame, true, shared, &mut each)?.is_none() {
            return Ok(None);
        }
    }
    // Reread the whole file on change.
    Ok(Some(0))
}

/// What is known from the lines before.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    context: Context,
    /// Codex session ID (for subagents, differs from context ID).
    thread: String,
    /// The edits that Claude Code has started, with the lines that each adds and removes.
    edits: HashMap<String, (u64, u64)>,
}

struct Lines {
    format: Format,
    events: Events,
    thread: String,
    edits: HashMap<String, (u64, u64)>,
    needles: Vec<Finder<'static>>,
    /// The tools of Claude Code that change files, in the call of one.
    tools: [Finder<'static>; 2],
    /// Home directory used to expand `~/` in Microagent session logs.
    microagent_home: Option<PathBuf>,
}

impl Lines {
    fn new(source: &Source, state: &str) -> Self {
        let mut state: State = serde_json::from_str(state).unwrap_or_default();
        source.format.provider().clone_into(&mut state.context.provider);
        let needles: &[&str] = match source.format {
            Format::Claude => {
                if state.context.subagent.is_empty() {
                    state.context.subagent = claude_subagent(&source.path).unwrap_or_default();
                }
                &["\"usage\":{", "\"structuredPatch\":[", "\"tool_use_id\""]
            }
            Format::Codex | Format::CodexArchive => &[
                "\"token_count\"",
                "\"turn_context\"",
                "\"session_meta\"",
                "\"thread_settings_applied\"",
                "\"FileChange\"",
            ],
            _ => {
                if let Some(name) = source.path.file_stem().and_then(|name| name.to_str()) {
                    name.clone_into(&mut state.context.session);
                }
                &["\"usage\""]
            }
        };
        let microagent_home =
            (source.format == Format::Microagent).then(|| microagent_home(&source.path)).flatten();
        Self {
            format: source.format,
            events: Events::new(state.context),
            thread: state.thread,
            edits: state.edits,
            tools: ["\"name\":\"Edit\"", "\"name\":\"Write\""].map(Finder::new),
            needles: needles.iter().map(|needle| Finder::new(*needle)).collect(),
            microagent_home,
        }
    }

    fn state(&self) -> String {
        let state = State {
            context: (*self.events.context).clone(),
            thread: self.thread.clone(),
            edits: self.edits.clone(),
        };
        serde_json::to_string(&state).unwrap_or_default()
    }

    fn take(&mut self, line: &[u8]) {
        let Some(at) = self.needles.iter().position(|needle| needle.find(line).is_some()) else {
            return;
        };
        // What does not parse is no record of the kind that is looked for.
        let _ = match (self.format, at) {
            (Format::Claude, 0) => self.claude_request(line),
            (Format::Claude, 1) => self.claude_patch(line),
            (Format::Claude, _) if self.edits.is_empty() => None,
            (Format::Claude, _) => self.claude_result(line),
            (Format::Codex | Format::CodexArchive, _) => self.codex(line),
            _ => self.microagent(line),
        };
    }
}

// Claude Code

/// Subagent transcripts sit in a `subagents/` folder or start with `agent-`, beside a type
/// metadata file.
fn claude_subagent(path: &Path) -> Option<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Meta {
        agent_type: String,
    }
    let in_subagents_dir = path
        .parent()
        .and_then(|parent| parent.file_name())
        .and_then(|name| name.to_str())
        == Some("subagents");
    let has_agent_prefix = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("agent-"));
    if !in_subagents_dir && !has_agent_prefix {
        return None;
    }
    let meta = std::fs::read(path.with_extension("meta.json")).ok();
    let meta = meta.and_then(|text| serde_json::from_slice::<Meta>(&text).ok());
    Some(meta.map(|meta| meta.agent_type).filter(|name| !name.is_empty()).unwrap_or_else(unnamed))
}

/// A subagent whose type is not recorded.
fn unnamed() -> String {
    "subagent".to_owned()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeLine<M> {
    #[serde(rename = "type")]
    kind: String,
    message: M,
    timestamp: String,
    #[serde(default)]
    uuid: String,
    #[serde(default)]
    session_id: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    is_sidechain: bool,
    #[serde(default)]
    agent_id: Option<String>,
}

#[derive(Deserialize)]
struct ClaudeAnswer {
    #[serde(default)]
    id: String,
    #[serde(default)]
    model: String,
    usage: ClaudeUsage,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ClaudeUsage {
    input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_creation: Option<ClaudeCache>,
    output_tokens_details: Option<ClaudeOutput>,
    server_tool_use: Option<ClaudeTools>,
    speed: Option<String>,
    inference_geo: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ClaudeCache {
    ephemeral_1h_input_tokens: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ClaudeOutput {
    thinking_tokens: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ClaudeTools {
    web_search_requests: Option<u64>,
}

#[derive(Deserialize)]
struct ClaudeResult {
    #[serde(default)]
    content: Blocks,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Blocks {
    Some(Vec<Block>),
    Other(IgnoredAny),
}

impl Default for Blocks {
    fn default() -> Self {
        Self::Some(Vec::new())
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Block {
    tool_use_id: String,
    is_error: Option<bool>,
    // Of a call.
    id: String,
    name: String,
    input: Option<ClaudeInput>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ClaudeInput {
    old_string: Option<String>,
    new_string: Option<String>,
    content: Option<String>,
}

impl ClaudeInput {
    /// The lines that a call adds and removes. For a file that is written as a whole it does not
    /// say what was there before.
    fn lines(&self) -> (u64, u64) {
        if let Some(text) = &self.content {
            return (text.lines().count() as u64, 0);
        }
        let old = self.old_string.as_deref().unwrap_or_default();
        let (added, removed) =
            unified_diff_stats(old, self.new_string.as_deref().unwrap_or_default());
        (added as u64, removed as u64)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeEdit {
    tool_use_result: ClaudePatch,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudePatch {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    content: Option<String>,
    structured_patch: Vec<Hunk>,
}

#[derive(Deserialize)]
struct Hunk {
    lines: Vec<String>,
}

/// Added and removed lines, in that order.
fn changed_lines<'a>(lines: impl IntoIterator<Item = &'a str>) -> (u64, u64) {
    lines.into_iter().fold((0, 0), |(added, removed), line| match line.as_bytes().first() {
        Some(b'+') => (added + 1, removed),
        Some(b'-') => (added, removed + 1),
        _ => (added, removed),
    })
}

/// The same for a patch with the names of the files, which are above the first `@@`.
fn changed_in_diff(diff: &str) -> (u64, u64) {
    changed_lines(diff.lines().skip_while(|line| !line.starts_with("@@")))
}

fn edit(added: u64, removed: u64) -> Amount {
    Amount { added, removed, edits: 1, ..Amount::default() }
}

impl Lines {
    fn claude_context<M>(&mut self, line: &ClaudeLine<M>) {
        self.events.set(|context| &mut context.session, &line.session_id);
        if let Some(folder) = &line.cwd {
            self.events.set(|context| &mut context.folder, folder);
        }
        if (line.is_sidechain || line.agent_id.as_deref().is_some_and(|id| !id.is_empty()))
            && self.events.context.subagent.is_empty()
        {
            self.events.set(|context| &mut context.subagent, &unnamed());
        }
    }

    fn claude_request(&mut self, line: &[u8]) -> Option<()> {
        if self.tools.iter().any(|tool| tool.find(line).is_some()) {
            self.claude_calls(line);
        }
        let line: ClaudeLine<ClaudeAnswer> = serde_json::from_slice(line).ok()?;
        let answer = &line.message;
        // Claude Code writes answers of its own when a request fails.
        if line.kind != "assistant" || answer.model == "<synthetic>" {
            return None;
        }
        let at = unix_time(&line.timestamp)?;
        self.claude_context(&line);
        let usage = &answer.usage;
        let is_fast = usage.speed.as_deref() == Some("fast");
        let is_us = usage.inference_geo.as_deref() == Some("us");
        let vendor = if answer.model.starts_with("claude") { "anthropic" } else { "" };
        self.events.set(|context| &mut context.vendor, vendor);
        self.events.set(|context| &mut context.model, &answer.model);
        self.events.set(|context| &mut context.effort, line.effort.as_deref().unwrap_or_default());
        self.events.mode(is_fast, is_us);
        let written = usage.cache_creation_input_tokens.unwrap_or(0);
        let hour = usage.cache_creation.as_ref().and_then(|c| c.ephemeral_1h_input_tokens);
        let hour = hour.unwrap_or(0).min(written);
        let output = usage.output_tokens.unwrap_or(0);
        let thought = usage.output_tokens_details.as_ref().and_then(|o| o.thinking_tokens);
        let searches = usage.server_tool_use.as_ref().and_then(|t| t.web_search_requests);
        let amount = Amount {
            input: usage.input_tokens.unwrap_or(0),
            cache_read: usage.cache_read_input_tokens.unwrap_or(0),
            cache_write: written - hour,
            cache_write_hour: hour,
            output,
            reasoning: thought.unwrap_or(0).min(output),
            requests: 1,
            searches: searches.unwrap_or(0),
            ..Amount::default()
        };
        // One line per reply part, plus duplicates in forked sessions.
        let id = if answer.id.is_empty() { &line.uuid } else { &answer.id };
        self.events.push(hash(&["claude", id]), at, amount);
        Some(())
    }

    /// Tracks pending edits until tool results arrive.
    fn claude_calls(&mut self, line: &[u8]) -> Option<()> {
        let line: ClaudeLine<ClaudeResult> = serde_json::from_slice(line).ok()?;
        let Blocks::Some(blocks) = line.message.content else { return None };
        for block in blocks.into_iter().filter(|block| matches!(&*block.name, "Edit" | "Write")) {
            self.edits.insert(block.id, block.input?.lines());
        }
        Some(())
    }

    /// Edit result in subagent transcript (no patch).
    fn claude_result(&mut self, line: &[u8]) -> Option<()> {
        let line: ClaudeLine<ClaudeResult> = serde_json::from_slice(line).ok()?;
        let at = unix_time(&line.timestamp).filter(|_| line.kind == "user")?;
        self.claude_context(&line);
        let Blocks::Some(blocks) = &line.message.content else { return None };
        for block in blocks {
            if let Some((added, removed)) = self.edits.remove(&block.tool_use_id)
                && block.is_error != Some(true)
            {
                self.claude_edit(&block.tool_use_id, at, added, removed);
            }
        }
        Some(())
    }

    /// Edit result carrying applied patch.
    fn claude_patch(&mut self, line: &[u8]) -> Option<()> {
        let patch = serde_json::from_slice::<ClaudeEdit>(line).ok()?.tool_use_result;
        let line: ClaudeLine<ClaudeResult> = serde_json::from_slice(line).ok()?;
        let at = unix_time(&line.timestamp).filter(|_| line.kind == "user")?;
        self.claude_context(&line);
        let lines = patch.structured_patch.iter().flat_map(|hunk| &hunk.lines);
        let (mut added, removed) = changed_lines(lines.map(String::as_str));
        if patch.kind.as_deref() == Some("create") {
            added = patch.content.map_or(0, |text| text.lines().count() as u64);
        }
        let call = match &line.message.content {
            Blocks::Some(blocks) => blocks.iter().find(|block| !block.tool_use_id.is_empty()),
            Blocks::Other(_) => None,
        };
        let id = call.map_or(&line.uuid, |block| &block.tool_use_id);
        self.edits.remove(id);
        self.claude_edit(id, at, added, removed);
        Some(())
    }

    fn claude_edit(&mut self, call: &str, at: i64, added: u64, removed: u64) {
        self.events.push(hash(&["claude edit", call]), at, edit(added, removed));
    }
}

impl Events {
    fn mode(&mut self, fast: bool, us_only: bool) {
        if (self.context.fast, self.context.us_only) != (fast, us_only) {
            self.context = Arc::new(Context { fast, us_only, ..(*self.context).clone() });
        }
    }
}

// Codex

#[derive(Deserialize)]
struct CodexLine {
    timestamp: String,
    #[serde(rename = "type")]
    kind: String,
    payload: CodexPayload,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CodexPayload {
    #[serde(rename = "type")]
    kind: Option<String>,
    // Of a session.
    id: Option<String>,
    session_id: Option<String>,
    cwd: Option<String>,
    model_provider: Option<String>,
    source: Option<CodexSource>,
    agent_role: Option<String>,
    agent_nickname: Option<String>,
    // Of a turn.
    model: Option<String>,
    effort: Option<String>,
    // Of a request.
    info: Option<CodexInfo>,
    thread_settings: Option<CodexSettings>,
    item: Option<CodexItem>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CodexSource {
    Subagent { subagent: serde_json::Value },
    Other(IgnoredAny),
}

#[derive(Deserialize)]
struct CodexInfo {
    total_token_usage: CodexUsage,
    last_token_usage: CodexUsage,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CodexUsage {
    input_tokens: u64,
    cached_input_tokens: u64,
    cache_write_input_tokens: u64,
    output_tokens: u64,
    reasoning_output_tokens: u64,
    total_tokens: u64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CodexSettings {
    model: Option<String>,
    model_provider_id: Option<String>,
    reasoning_effort: Option<String>,
    service_tier: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CodexItem {
    #[serde(rename = "type")]
    kind: String,
    id: String,
    status: Option<String>,
    changes: HashMap<String, CodexChange>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CodexChange {
    #[serde(rename = "type")]
    kind: String,
    unified_diff: Option<String>,
    content: Option<String>,
}

fn codex_subagent(
    source: &serde_json::Value,
    payload_role: Option<&str>,
    payload_nickname: Option<&str>,
) -> String {
    let named = |value: &serde_json::Value| {
        value.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
    };
    let clean = |value: Option<&str>| {
        value.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
    };
    let path_tail = source["thread_spawn"]["agent_path"].as_str().and_then(|path| {
        path.trim_end_matches('/').rsplit('/').next().filter(|s| !s.is_empty() && *s != "root")
    });
    named(source)
        .or_else(|| named(&source["other"]))
        .or_else(|| named(&source["thread_spawn"]["agent_role"]))
        .or_else(|| clean(payload_role))
        .or_else(|| named(&source["thread_spawn"]["agent_nickname"]))
        .or_else(|| clean(payload_nickname))
        .or_else(|| clean(path_tail))
        .unwrap_or_else(unnamed)
}

impl Lines {
    fn codex(&mut self, line: &[u8]) -> Option<()> {
        let CodexLine { timestamp, kind, payload } = serde_json::from_slice(line).ok()?;
        match (&*kind, payload.kind.as_deref()) {
            // Subsequent records belong to subagent's parent session.
            ("session_meta", _) if self.thread.is_empty() => {
                self.thread = payload.id?;
                let spawn_parent = match &payload.source {
                    Some(CodexSource::Subagent { subagent }) => subagent["thread_spawn"]
                        ["parent_thread_id"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned),
                    _ => None,
                };
                let session = payload
                    .session_id
                    .filter(|id| !id.is_empty())
                    .or(spawn_parent)
                    .unwrap_or_else(|| self.thread.clone());
                self.events.set(|context| &mut context.session, &session);
                self.events.set(|context| &mut context.folder, &payload.cwd.unwrap_or_default());
                let vendor = payload.model_provider.unwrap_or_default();
                self.events.set(|context| &mut context.vendor, &vendor);
                if let Some(CodexSource::Subagent { subagent }) = &payload.source {
                    let role = codex_subagent(
                        subagent,
                        payload.agent_role.as_deref(),
                        payload.agent_nickname.as_deref(),
                    );
                    self.events.set(|context| &mut context.subagent, &role);
                }
            }
            ("turn_context", _) => {
                self.events.set(|context| &mut context.model, &payload.model?);
                self.events.set(|context| &mut context.effort, &payload.effort.unwrap_or_default());
                if let Some(folder) = payload.cwd {
                    self.events.set(|context| &mut context.folder, &folder);
                }
            }
            ("event_msg", Some("thread_settings_applied")) => {
                let settings = payload.thread_settings?;
                self.events.set(|context| &mut context.model, &settings.model?);
                let effort = settings.reasoning_effort.unwrap_or_default();
                self.events.set(|context| &mut context.effort, &effort);
                if let Some(vendor) = settings.model_provider_id {
                    self.events.set(|context| &mut context.vendor, &vendor);
                }
                let is_fast = matches!(settings.service_tier.as_deref(), Some("fast" | "priority"));
                self.events.mode(is_fast, false);
            }
            ("event_msg", Some("token_count")) => {
                let CodexInfo { total_token_usage: total, last_token_usage: last } = payload.info?;
                let at = unix_time(&timestamp)?;
                // After a compaction there is a count of nothing.
                if last.input_tokens + last.output_tokens == 0 {
                    return None;
                }
                let read = last.cached_input_tokens.min(last.input_tokens);
                let written = last.cache_write_input_tokens.min(last.input_tokens - read);
                let amount = Amount {
                    input: last.input_tokens - read - written,
                    cache_read: read,
                    cache_write: written,
                    output: last.output_tokens,
                    reasoning: last.reasoning_output_tokens.min(last.output_tokens),
                    requests: 1,
                    ..Amount::default()
                };
                // A count is repeated when only the limits have changed. The file of a session
                // moves when it is archived, so its path says nothing.
                let sums = [total.input_tokens, total.output_tokens, total.total_tokens];
                let sums = sums.map(|sum| sum.to_string());
                let id = hash(&["codex", &self.thread, &sums[0], &sums[1], &sums[2]]);
                self.events.push(id, at, amount);
            }
            ("event_msg", Some("item_completed")) => {
                let item = payload.item.filter(|item| item.kind == "FileChange")?;
                if item.status.as_deref() != Some("completed") {
                    return None;
                }
                let (mut added, mut removed) = (0, 0);
                for change in item.changes.values() {
                    let lines = change.content.as_ref().map_or(0, |text| text.lines().count());
                    let (more, less) = match &*change.kind {
                        "add" => (lines as u64, 0),
                        "delete" => (0, lines as u64),
                        _ => change.unified_diff.as_deref().map_or((0, 0), changed_in_diff),
                    };
                    (added, removed) = (added + more, removed + less);
                }
                let id = hash(&["codex edit", &self.thread, &item.id]);
                self.events.push(id, unix_time(&timestamp)?, edit(added, removed));
            }
            _ => return None,
        }
        Some(())
    }
}

// microagent

#[derive(Deserialize)]
struct MicroagentLine {
    /// Milliseconds since 1970.
    ts: i64,
    #[serde(default)]
    turn: serde_json::Value,
    #[serde(default)]
    cwd: String,
    model: String,
    usage: MicroagentUsage,
    #[serde(default)]
    subagent: Option<String>,
    #[serde(default)]
    subagent_depth: Option<u32>,
    #[serde(default)]
    parent_session: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct MicroagentUsage {
    prompt_tokens: u64,
    cached_tokens: u64,
    completion_tokens: u64,
    reasoning_tokens: u64,
}

/// Expands a leading `~` or `~/` (or `~\`) against `home`.
pub(crate) fn expand_tilde<'a>(path: &'a str, home: Option<&Path>) -> Cow<'a, str> {
    let Some(home) = home.filter(|home| !home.as_os_str().is_empty()) else {
        return Cow::Borrowed(path);
    };
    if path == "~" {
        return Cow::Owned(home.to_string_lossy().into_owned());
    }
    if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        return Cow::Owned(home.join(rest).to_string_lossy().into_owned());
    }
    Cow::Borrowed(path)
}

/// Home directory owning `<home>/.microagent/sessions/...`, falling back to `$HOME`.
fn microagent_home(path: &Path) -> Option<PathBuf> {
    for ancestor in path.ancestors() {
        if ancestor.file_name().and_then(|name| name.to_str()) == Some(".microagent") {
            return ancestor.parent().map(Path::to_path_buf);
        }
    }
    std::env::home_dir()
}

impl Lines {
    fn microagent(&mut self, line: &[u8]) -> Option<()> {
        let line: MicroagentLine = serde_json::from_slice(line).ok()?;
        let usage = &line.usage;
        if usage.prompt_tokens + usage.completion_tokens == 0 {
            return None;
        }
        self.events.set(|context| &mut context.model, &line.model);
        let folder = expand_tilde(&line.cwd, self.microagent_home.as_deref());
        self.events.set(|context| &mut context.folder, &folder);
        if let Some(parent) = line.parent_session.as_deref().filter(|s| !s.is_empty()) {
            self.events.set(|context| &mut context.session, parent);
        }
        if let Some(name) = line.subagent.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            self.events.set(|context| &mut context.subagent, name);
        } else if (line.subagent_depth.is_some_and(|depth| depth > 0)
            || line.parent_session.as_deref().is_some_and(|s| !s.is_empty()))
            && self.events.context.subagent.is_empty()
        {
            self.events.set(|context| &mut context.subagent, &unnamed());
        }
        let read = usage.cached_tokens.min(usage.prompt_tokens);
        let amount = Amount {
            input: usage.prompt_tokens - read,
            cache_read: read,
            output: usage.completion_tokens,
            reasoning: usage.reasoning_tokens.min(usage.completion_tokens),
            requests: 1,
            ..Amount::default()
        };
        let session = self.events.context.session.clone();
        let (at, turn) = (line.ts.to_string(), line.turn.to_string());
        self.events.push(hash(&["microagent", &session, &at, &turn]), line.ts / 1000, amount);
        Some(())
    }
}

// OpenCode

#[derive(Deserialize)]
struct OpenCodeMessage {
    time: OpenCodeTime,
    #[serde(default)]
    agent: Option<String>,
    model: OpenCodeModel,
    #[serde(default)]
    cost: Option<f64>,
    #[serde(default)]
    tokens: Option<OpenCodeTokens>,
}

#[derive(Deserialize)]
struct OpenCodeTime {
    #[serde(default)]
    completed: Option<f64>,
}

#[derive(Deserialize)]
struct OpenCodeModel {
    id: String,
    #[serde(rename = "providerID", default)]
    provider_id: String,
    #[serde(default)]
    variant: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct OpenCodeTokens {
    input: u64,
    output: u64,
    reasoning: u64,
    cache: OpenCodeCache,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct OpenCodeCache {
    read: u64,
    write: u64,
}

#[derive(Deserialize)]
struct OpenCodeCall {
    #[serde(default)]
    name: String,
    state: OpenCodeState,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct OpenCodeState {
    status: String,
    input: OpenCodeInput,
    metadata: OpenCodeMetadata,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct OpenCodeInput {
    content: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct OpenCodeMetadata {
    files: Vec<OpenCodeFile>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct OpenCodeFile {
    additions: u64,
    deletions: u64,
}

/// Opens a database to read it. One without a log is opened as a file that does not change, for
/// which SQLite puts no files of its own beside it.
fn open_database(path: &Path) -> rusqlite::Result<Connection> {
    let has_log = log_of(path).metadata().is_ok_and(|log| log.len() > 0);
    let mut flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = match url::Url::from_file_path(path) {
        Ok(mut address) if !has_log => {
            address.set_query(Some("immutable=1"));
            flags |= OpenFlags::SQLITE_OPEN_URI;
            Connection::open_with_flags(address.as_str(), flags)?
        }
        _ => Connection::open_with_flags(path, flags)?,
    };
    db.busy_timeout(Duration::from_secs(5))?;
    crate::timeline_cache::configure_read_only_db(&db, 32_768, true);
    Ok(db)
}

/// Events since timestamp (ms) and newest message timestamp.
fn open_code(
    path: &Path,
    since: i64,
    shared: &Shared,
) -> rusqlite::Result<Option<(Vec<Event>, i64)>> {
    let db = open_database(path)?;
    let tx = db.unchecked_transaction()?;
    let mut sessions: HashMap<String, (String, String)> = HashMap::new();
    {
        let session_table = if tx.table_exists(None, "session_v2")? { "session_v2" } else { "session" };
        if tx.table_exists(None, session_table)? {
            let sql = format!("SELECT id, coalesce(parent_id, ''), directory FROM {session_table}");
            let mut query = tx.prepare(&sql)?;
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                sessions.insert(row.get(0)?, (row.get(1)?, row.get(2)?));
            }
        }
    }
    let mut events =
        Events::new(Context { provider: Format::OpenCode.provider().into(), ..Context::default() });
    let mut query = tx.prepare(
        "SELECT m.id, m.session_id, m.time_created, m.data, p.ordinal, p.data
         FROM session_message m
         LEFT JOIN session_part p ON p.message_id = m.id AND p.type = 'tool'
         WHERE m.type = 'assistant' AND m.time_created >= ?1
         ORDER BY m.time_created, m.id, p.ordinal",
    )?;
    let mut newest = since;
    let mut last_msg_id = String::new();
    let mut last_msg_at: Option<i64> = None;
    let mut rows = query.query([since])?;
    while let Some(row) = rows.next()? {
        if shared.stopped() {
            return Ok(None);
        }
        let id = row.get_ref(0)?.as_str()?;
        let is_new_message = id != last_msg_id;
        if is_new_message {
            last_msg_id.clear();
            last_msg_id.push_str(id);
            last_msg_at = None;
            let session = row.get_ref(1)?.as_str()?;
            let created: i64 = row.get(2)?;
            newest = newest.max(created);
            let Ok(message) = serde_json::from_slice::<OpenCodeMessage>(row.get_ref(3)?.as_bytes()?)
            else {
                continue;
            };
            // Tokens are there when a message is complete.
            if message.time.completed.is_none() {
                continue;
            }
            let folder = sessions.get(session).map(|(_, folder)| folder.as_str()).unwrap_or("");
            let mut root = session;
            for _ in 0..sessions.len() {
                match sessions.get(root) {
                    Some((parent, _)) if !parent.is_empty() => root = parent.as_str(),
                    _ => break,
                }
            }
            let is_subagent = root != session;
            let agent = message.agent.filter(|name| is_subagent && !name.is_empty());
            let subagent =
                agent.unwrap_or_else(|| if is_subagent { unnamed() } else { String::new() });
            events.set(|context| &mut context.session, root);
            events.set(|context| &mut context.folder, folder);
            events.set(|context| &mut context.subagent, &subagent);
            events.set(|context| &mut context.vendor, &message.model.provider_id);
            events.set(|context| &mut context.model, &message.model.id);
            events.set(
                |context| &mut context.effort,
                message.model.variant.as_deref().unwrap_or(""),
            );
            let at = created / 1000;
            last_msg_at = Some(at);
            if let Some(tokens) = message.tokens {
                let reported = message.cost.filter(|cost| *cost > 0.0).unwrap_or(0.0) * 1e6;
                let amount = Amount {
                    input: tokens.input,
                    cache_read: tokens.cache.read,
                    cache_write: tokens.cache.write,
                    // OpenCode counts them apart, and takes the same price for both.
                    output: tokens.output + tokens.reasoning,
                    reasoning: tokens.reasoning,
                    requests: 1,
                    reported: reported.round() as u64,
                    ..Amount::default()
                };
                if amount.tokens() > 0 {
                    events.push(hash(&["opencode", id]), at, amount);
                }
            }
        }
        let Some(at) = last_msg_at else {
            continue;
        };
        let Some(ordinal) = row.get::<_, Option<i64>>(4)? else {
            continue;
        };
        let Ok(call_bytes) = row.get_ref(5)?.as_bytes() else {
            continue;
        };
        let Ok(call) = serde_json::from_slice::<OpenCodeCall>(call_bytes) else {
            continue;
        };
        if call.state.status != "completed" {
            continue;
        }
        let files = &call.state.metadata.files;
        let sum = |count: fn(&OpenCodeFile) -> u64| files.iter().map(count).sum::<u64>();
        let (added, removed) = match (&*call.name, call.state.input.content) {
            ("edit" | "patch", _) => (sum(|file| file.additions), sum(|file| file.deletions)),
            ("write", Some(text)) => (text.lines().count() as u64, 0),
            _ => continue,
        };
        let edit_id = hash(&["opencode edit", id, &ordinal.to_string()]);
        events.push(edit_id, at, edit(added, removed));
    }
    drop(rows);
    drop(query);
    tx.commit()?;
    Ok(Some((events.list, newest)))
}

// Antigravity

/// A field of a protobuf message.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

fn varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (byte, rest) = bytes.split_first()?;
        *bytes = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

/// The last field with this number, as a reader of protobuf takes it.
fn field(mut bytes: &[u8], number: u64) -> Option<Field<'_>> {
    let mut found = None;
    while !bytes.is_empty() {
        let tag = varint(&mut bytes)?;
        let value = match tag & 7 {
            0 => Some(Field::Number(varint(&mut bytes)?)),
            2 => {
                let length = usize::try_from(varint(&mut bytes)?).ok()?;
                let (value, rest) = bytes.split_at_checked(length)?;
                bytes = rest;
                Some(Field::Bytes(value))
            }
            kind @ (1 | 5) => {
                bytes = bytes.get(if kind == 1 { 8 } else { 4 }..)?;
                None
            }
            _ => return None,
        };
        if tag >> 3 == number {
            found = value.or(found);
        }
    }
    found
}

fn message(bytes: &[u8], number: u64) -> Option<&[u8]> {
    match field(bytes, number)? {
        Field::Bytes(bytes) => Some(bytes),
        Field::Number(_) => None,
    }
}

fn number(bytes: &[u8], at: u64) -> u64 {
    match field(bytes, at) {
        Some(Field::Number(number)) => number,
        _ => 0,
    }
}

fn text(bytes: &[u8], number: u64) -> Option<&str> {
    std::str::from_utf8(message(bytes, number)?).ok()
}

/// Reads where conversations ran, their parent, and their subagent name from the databases beside
/// their folders.
pub fn conversations(homes: &Homes) -> Conversations {
    let mut found = Conversations::new();
    let queries = [
        "SELECT cs.conversation_id, coalesce(cs.workspace_uris, ''),
                coalesce(
                    nullif(cs.parent_conversation_id, ''),
                    nullif(cs.spawner_conversation_id, ''),
                    nullif(cp.parent_id, ''),
                    ''
                ),
                coalesce(cs.agent_name, '')
         FROM conversation_summaries cs
         LEFT JOIN conversation_parents cp ON cp.conversation_id = cs.conversation_id",
        "SELECT conversation_id, coalesce(workspace_uris, ''),
                coalesce(nullif(parent_conversation_id, ''), nullif(spawner_conversation_id, ''), ''),
                coalesce(agent_name, '')
         FROM conversation_summaries",
        "SELECT conversation_id, coalesce(workspace_uris, ''),
                coalesce(parent_conversation_id, ''), coalesce(agent_name, '')
         FROM conversation_summaries",
        "SELECT conversation_id, coalesce(workspace_uris, ''),
                coalesce(parent_conversation_id, ''), ''
         FROM conversation_summaries",
    ];
    for (_, home) in homes.iter().filter(|(provider, _)| *provider == "antigravity") {
        let file = home.join("conversation_summaries.db");
        if !file.is_file() {
            continue;
        }
        let mut read = || -> rusqlite::Result<()> {
            let db = open_database(&file)?;
            for sql in queries {
                let Ok(mut query) = db.prepare(sql) else { continue };
                let mut rows = query.query([])?;
                while let Some(row) = rows.next()? {
                    let uris: Vec<String> =
                        serde_json::from_str(&row.get::<_, String>(1)?).unwrap_or_default();
                    let folder = uris.first().map(|uri| crate::agent_data::unescape(uri));
                    found.insert(
                        row.get(0)?,
                        (folder.unwrap_or_default(), row.get(2)?, row.get(3)?),
                    );
                }
                return Ok(());
            }
            Ok(())
        };
        if let Err(error) = read() {
            log::warn!("cannot read where conversations of Antigravity ran: {error}");
        }
    }
    found
}

/// The model and how much it thinks, which the label has as in `Gemini Neon (High)`. Some ids end
/// in it too.
fn antigravity_model<'a>(id: &'a str, label: &str) -> (&'a str, String) {
    const EFFORTS: [&str; 5] = ["minimal", "low", "medium", "high", "max"];
    let labeled = label.rsplit_once('(').and_then(|(_, end)| end.strip_suffix(')'));
    let labeled = labeled.map(str::to_lowercase).unwrap_or_default();
    let split = id.rsplit_once('-').filter(|(_, end)| EFFORTS.contains(end));
    let effort = if EFFORTS.contains(&&*labeled) { &*labeled } else { split.map_or("", |(_, end)| end) };
    (split.map_or(id, |(model, _)| model), effort.to_owned())
}

fn antigravity(path: &Path, conversations: &Conversations) -> rusqlite::Result<Vec<Event>> {
    let db = open_database(path)?;
    let tx = db.unchecked_transaction()?;
    // One that was never used has no tables.
    if !tx.table_exists(None, "steps")? || !tx.table_exists(None, "gen_metadata")? {
        return Ok(Vec::new());
    }
    let conversation = path.file_stem().and_then(|name| name.to_str()).unwrap_or_default();
    let mut root = conversation;
    for _ in 0..conversations.len() {
        match conversations.get(root) {
            Some((_, parent, _)) if !parent.is_empty() => root = parent,
            _ => break,
        }
    }
    let folder = [conversation, root].into_iter().find_map(|id| {
        conversations
            .get(id)
            .map(|(folder, _, _)| folder.clone())
            .filter(|folder| !folder.is_empty())
    });
    let agent_name = conversations
        .get(conversation)
        .map(|(_, _, name)| name.trim())
        .filter(|name| !name.is_empty());
    let subagent = if root == conversation {
        agent_name.map(str::to_owned).unwrap_or_default()
    } else {
        agent_name.map(str::to_owned).unwrap_or_else(unnamed)
    };
    let mut events = Events::new(Context {
        provider: Format::Antigravity.provider().into(),
        session: root.to_owned(),
        subagent,
        folder: folder.unwrap_or_default(),
        ..Context::default()
    });
    // Steps carry timestamp and originating answer ID.
    let mut times: HashMap<String, i64> = HashMap::new();
    let (mut earliest, mut latest) = (i64::MAX, 0);
    {
        let mut query = tx.prepare("SELECT metadata FROM steps WHERE metadata IS NOT NULL ORDER BY idx")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let step = row.get_ref(0)?.as_blob()?;
            let Some(at) = message(step, 1).map(|time| number(time, 1).cast_signed()) else {
                continue;
            };
            if at <= 0 {
                continue;
            }
            (earliest, latest) = (earliest.min(at), latest.max(at));
            if let Some(id) = message(step, 9).and_then(|usage| text(usage, 7)) {
                times.entry(id.to_owned()).or_insert(at);
            }
        }
    }
    {
        let mut query = tx.prepare("SELECT idx, data FROM gen_metadata WHERE data IS NOT NULL ORDER BY idx")?;
        let mut rows = query.query([])?;
        let mut last = if earliest == i64::MAX { 0 } else { earliest };
        while let Some(row) = rows.next()? {
            let index: i64 = row.get(0)?;
            let Some(request) = message(row.get_ref(1)?.as_blob()?, 1) else { continue };
            let Some(usage) = message(request, 4) else { continue };
            let answer = text(usage, 7).unwrap_or_default();
            let at = times.get(answer).copied().unwrap_or(last);
            last = at;
            let (model, effort) = antigravity_model(
                text(request, 19).unwrap_or_default(),
                text(request, 21).unwrap_or_default(),
            );
            let amount = Amount {
                input: number(usage, 2),
                cache_read: number(usage, 5),
                output: number(usage, 3),
                reasoning: number(usage, 9).min(number(usage, 3)),
                requests: 1,
                ..Amount::default()
            };
            if at == 0 || amount.tokens() == 0 {
                continue;
            }
            events.set(|context| &mut context.model, model);
            events.set(|context| &mut context.effort, &effort);
            let own = index.to_string();
            let id = if answer.is_empty() {
                hash(&["antigravity", conversation, &own])
            } else {
                hash(&["antigravity", answer])
            };
            events.push(id, at, amount);
        }
    }
    tx.commit()?;
    Ok(events.list)
}
