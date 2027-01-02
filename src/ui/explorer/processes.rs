//! Explorer Processes tab: agent-grouped, coalesced, filterable workspace process manager.

use super::{MARGIN, show_waiting, sub_bar, sub_bar_height, tab_scroll, view_id};
use crate::clipboard::write_clipboard_text;
use crate::diff_cache::{
    ProcessConfirmTarget, ProcessFoldMode, ProcessGroupMode, ProcessQuickFilter, ProcessSort,
    with_explorer_state,
};
use crate::display::{error_text, home_relative, plural};
use crate::flow;
use crate::icons::Icon;
use crate::pane::Pane;
use crate::processes::{Owner, ProcessInfo};
use crate::protocol::AgentStatus;
use crate::state::{ActiveView, AppState};
use crate::theme::{Palette, ui_font, ui_mono, ui_px, ui_row};
use crate::toast::Toast;
use crate::ui::processes::{
    PortPillAction, apply_port_pill_action, command_line, cpu_tone, format_cpu, format_memory,
    format_uptime, has_port_forwards, paint_interactive_ports, show_port_forwards_card,
    show_process_details_with_parent,
};
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, IconButton, MenuRow, SelectStyle, TextButton, Tone,
    cached_no_wrap_galley, confirm_removal, context_menu, empty_state, frame_ctx_uid,
    frame_render_metrics, hairline, has_open_menu, lines_tooltip, menu_row, menu_separator,
    neutral_fill, paint_cached_text, paint_disclosure, paint_focus_ring, paint_hover, paint_icon,
    paint_status_indicator, paint_truncated_text, paint_vertical_rule, pointer_in, row_galley_top,
    search_field, select, selected_fill, tool_chip, tooltip, truncated_galley,
};
use egui::emath::GuiRounding as _;
use egui::{
    Align, Align2, Color32, CornerRadius, Id, Key, Layout, Pos2, Rect, Sense, Ui, UiBuilder, Vec2,
};
use fastframe_fonts::Weight;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash as _, Hasher as _};
use std::path::Path;

const PROCESS_ROW_HEIGHT: f32 = 30.0;
const AGENT_GROUP_ROW_HEIGHT: f32 = 32.0;
const PROCESS_INDENT: f32 = 14.0;
const PROCESS_FIRST_X: f32 = 14.0;
const MAX_CACHED_VIEWS: usize = 8;
const CROWDED_PROCESS_THRESHOLD: usize = 12;
const SINGLE_AGENT_EXPAND_LIMIT: usize = 8;

fn corner_px(p: &Palette, modern: u8) -> u8 {
    if p.macos9 || p.win2k || p.nextstep {
        0
    } else if p.winxp {
        modern.min(4)
    } else {
        modern
    }
}

const SHELLS: [&str; 9] = ["bash", "dash", "elvish", "fish", "ksh", "nu", "sh", "tcsh", "zsh"];
const GENERIC_ENTRY_FILES: [&str; 10] = [
    "index.js",
    "index.mjs",
    "index.cjs",
    "index.ts",
    "cli.js",
    "cli.mjs",
    "main.js",
    "main.py",
    "server.js",
    "server.mjs",
];

// ---------------------------------------------------------------------------
// Command-line label de-noising
// ---------------------------------------------------------------------------

/// Concise, scannable display label derived from a raw process name and arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProcessLabel {
    pub primary: String,
    pub detail: String,
}

/// Formats a process's raw `name` and `args` into a readable primary command and subtle detail.
///
/// Unwraps common shell (`zsh -c ...`, `bash -lc ...`) and launcher (`timeout`, `env`, `nice`,
/// `nohup`, `stdbuf`) wrappers, condenses noisy provider flags (`claude --output-format ...`),
/// highlights `opencode serve` and `node_modules/.bin/*` MCP tools, and shortens `$HOME` paths.
pub(crate) fn format_process_label(name: &str, args: &str) -> ProcessLabel {
    format_process_label_inner(name, args, 0)
}

fn format_process_label_inner(name: &str, args: &str, depth: usize) -> ProcessLabel {
    let base = basename_of(name.trim());
    let trimmed_args = args.trim();
    if depth >= 4 {
        return ProcessLabel {
            primary: base.to_owned(),
            detail: shorten_paths_in_text(trimmed_args),
        };
    }

    // 1. Unwrap shell `-c` / `-lc` / `-ic` wrappers (e.g. `zsh -c source ~/.claude-config/... && ...`).
    if is_shell(base)
        && let Some(script) = extract_shell_c_script(trimmed_args)
    {
        if let Some((inner_cmd, inner_args)) = unwrap_shell_script(&script) {
            return format_process_label_inner(&inner_cmd, &inner_args, depth + 1);
        }
        return ProcessLabel {
            primary: base.to_owned(),
            detail: shorten_paths_in_text(&script),
        };
    }

    // 2. Unwrap `timeout`, `env`, `nice`, `ionice`, `nohup`, `stdbuf`, `exec`.
    if let Some((inner_cmd, inner_args)) = unwrap_launcher(base, trimmed_args) {
        return format_process_label_inner(&inner_cmd, &inner_args, depth + 1);
    }

    // 3. Known provider / daemon / runtime commands.
    if let Some(label) = format_known_command(base, trimmed_args) {
        return label;
    }

    ProcessLabel {
        primary: base.to_owned(),
        detail: shorten_paths_in_text(trimmed_args),
    }
}

fn basename_of(cmd: &str) -> &str {
    cmd.rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(cmd)
}

fn is_shell(name: &str) -> bool {
    let stripped = name.strip_prefix('-').unwrap_or(name);
    let stem = stripped.strip_suffix(".exe").unwrap_or(stripped);
    SHELLS.iter().any(|s| s.eq_ignore_ascii_case(stem))
}

/// Tokenizes a command string while respecting single and double quotes and backslash escapes.
fn shell_tokens(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut started = false;

    for ch in input.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            started = true;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                cur.push(ch);
            }
            continue;
        }
        if in_double {
            match ch {
                '"' => in_double = false,
                '\\' => escaped = true,
                _ => cur.push(ch),
            }
            continue;
        }
        match ch {
            '\\' => {
                escaped = true;
                started = true;
            }
            '\'' => {
                in_single = true;
                started = true;
            }
            '"' => {
                in_double = true;
                started = true;
            }
            c if c.is_whitespace() => {
                if started {
                    tokens.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            _ => {
                cur.push(ch);
                started = true;
            }
        }
    }
    if started {
        tokens.push(cur);
    }
    tokens
}

fn strip_matching_quotes(s: &str) -> &str {
    let trimmed = s.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('\'') && trimmed.ends_with('\''))
            || (trimmed.starts_with('"') && trimmed.ends_with('"')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

/// Extracts the script passed to `-c` (or combined short flags like `-lc`, `-ic`, `-cl`).
fn extract_shell_c_script(args: &str) -> Option<String> {
    let mut rest = args.trim();
    while !rest.is_empty() {
        let (tok, after) = split_first_raw_token(rest);
        let tok_clean = strip_matching_quotes(tok);
        if tok_clean == "--" {
            return None;
        }
        if let Some(flags) = tok_clean.strip_prefix('-')
            && !flags.starts_with('-')
            && !flags.is_empty()
        {
            if flags.contains('c') {
                let script = after.trim();
                return (!script.is_empty()).then(|| strip_matching_quotes(script).to_owned());
            }
            if flags == "o" || flags == "+o" {
                let (_, after_opt) = split_first_raw_token(after.trim());
                rest = after_opt.trim();
                continue;
            }
            rest = after.trim();
            continue;
        }
        return None;
    }
    None
}

/// Splits the first shell-like token (preserving quotes in the token slice) and returns `(token, rest)`.
fn split_first_raw_token(input: &str) -> (&str, &str) {
    let trimmed = input.trim_start();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for (idx, ch) in trimmed.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        if in_double {
            match ch {
                '"' => in_double = false,
                '\\' => escaped = true,
                _ => {}
            }
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '\'' => in_single = true,
            '"' => in_double = true,
            c if c.is_whitespace() => {
                return (&trimmed[..idx], trimmed[idx..].trim_start());
            }
            _ => {}
        }
    }
    (trimmed, "")
}

/// Splits a shell script into top-level segments separated by `&&` or `;`.
fn split_shell_chain(script: &str) -> Vec<&str> {
    let bytes = script.as_bytes();
    let mut segments = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut paren_depth = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'\\' => escaped = true,
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b';' if paren_depth == 0 => {
                let seg = script[start..i].trim();
                if !seg.is_empty() {
                    segments.push(seg);
                }
                start = i + 1;
            }
            b'&' if paren_depth == 0 && i + 1 < bytes.len() && bytes[i + 1] == b'&' => {
                let seg = script[start..i].trim();
                if !seg.is_empty() {
                    segments.push(seg);
                }
                i += 2;
                start = i;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    let tail = script[start..].trim();
    if !tail.is_empty() {
        segments.push(tail);
    }
    segments
}

fn is_shell_preamble(segment: &str) -> bool {
    let (head, _) = split_first_raw_token(segment);
    let head = strip_matching_quotes(head);
    matches!(
        head,
        "source" | "." | "cd" | "export" | "set" | "setopt" | "unsetopt" | "shopt" | "unset" | "umask"
    ) || is_env_assignment(head)
}

fn is_env_assignment(tok: &str) -> bool {
    let Some((key, _)) = tok.split_once('=') else {
        return false;
    };
    !key.is_empty()
        && key
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
}

fn unwrap_shell_script(script: &str) -> Option<(String, String)> {
    let segments = split_shell_chain(script);
    if segments.is_empty() {
        return None;
    }
    let chosen = segments
        .iter()
        .copied()
        .find(|seg| !is_shell_preamble(seg))?;

    let mut current = chosen.trim();
    // Strip leading `eval ...`, `exec ...`, and inline `VAR=VAL` prefixes.
    for _ in 0..4 {
        let (head, rest) = split_first_raw_token(current);
        let head_clean = strip_matching_quotes(head);
        if head_clean == "eval" && !rest.is_empty() {
            current = strip_matching_quotes(rest).trim();
            continue;
        }
        if head_clean == "exec" && !rest.is_empty() {
            current = rest.trim();
            continue;
        }
        if is_env_assignment(head_clean) && !rest.is_empty() {
            current = rest.trim();
            continue;
        }
        break;
    }

    let (cmd, rest) = split_first_raw_token(current);
    let cmd = strip_matching_quotes(cmd).trim();
    if cmd.is_empty() {
        return None;
    }
    Some((cmd.to_owned(), rest.trim().to_owned()))
}

/// Unwraps `timeout`, `env`, `nice`, `ionice`, `nohup`, `stdbuf` wrappers into `(inner_cmd, inner_args)`.
fn unwrap_launcher(base: &str, args: &str) -> Option<(String, String)> {
    let tokens = shell_tokens(args);
    if tokens.is_empty() {
        return None;
    }
    let idx = match base {
        "timeout" => {
            let mut i = 0;
            while i < tokens.len() {
                let t = tokens[i].as_str();
                if t == "--" {
                    i += 1;
                    break;
                }
                if matches!(t, "-k" | "-s" | "--kill-after" | "--signal") {
                    i += 2;
                    continue;
                }
                if t.starts_with('-') {
                    i += 1;
                    continue;
                }
                // First positional token is the duration; command starts after it.
                i += 1;
                break;
            }
            i
        }
        "env" => {
            let mut i = 0;
            while i < tokens.len() {
                let t = tokens[i].as_str();
                if t == "--" {
                    i += 1;
                    break;
                }
                if matches!(t, "-u" | "-C" | "-S" | "--unset" | "--chdir" | "--split-string") {
                    i += 2;
                    continue;
                }
                if t.starts_with('-') || is_env_assignment(t) {
                    i += 1;
                    continue;
                }
                break;
            }
            i
        }
        "nice" => {
            let mut i = 0;
            while i < tokens.len() {
                let t = tokens[i].as_str();
                if t == "--" {
                    i += 1;
                    break;
                }
                if matches!(t, "-n" | "--adjustment") {
                    i += 2;
                    continue;
                }
                if t.starts_with('-') {
                    i += 1;
                    continue;
                }
                break;
            }
            i
        }
        "ionice" => {
            let mut i = 0;
            while i < tokens.len() {
                let t = tokens[i].as_str();
                if matches!(t, "-c" | "-n" | "-p" | "-P" | "-u") {
                    i += 2;
                    continue;
                }
                if t.starts_with('-') {
                    i += 1;
                    continue;
                }
                break;
            }
            i
        }
        "stdbuf" => {
            let mut i = 0;
            while i < tokens.len() {
                let t = tokens[i].as_str();
                if t == "--" {
                    i += 1;
                    break;
                }
                if matches!(t, "-i" | "-o" | "-e") {
                    i += 2;
                    continue;
                }
                if t.starts_with('-') {
                    i += 1;
                    continue;
                }
                break;
            }
            i
        }
        "nohup" | "exec" => 0,
        _ => return None,
    };

    let cmd = tokens.get(idx)?.clone();
    let rest = tokens[idx + 1..].join(" ");
    Some((cmd, rest))
}

fn format_known_command(base: &str, args: &str) -> Option<ProcessLabel> {
    let tokens = shell_tokens(args);
    match base {
        "claude" => {
            let mut kept = Vec::new();
            let mut saw_stream_json = false;
            let mut i = 0;
            while i < tokens.len() {
                let t = tokens[i].as_str();
                if matches!(t, "--output-format" | "--input-format") {
                    if tokens.get(i + 1).is_some_and(|v| v == "stream-json") {
                        saw_stream_json = true;
                    }
                    i += 2;
                    continue;
                }
                if matches!(
                    t,
                    "--verbose" | "--include-partial-messages" | "--dangerously-skip-permissions"
                ) {
                    i += 1;
                    continue;
                }
                if t == "--permission-prompt-tool" {
                    i += 2;
                    continue;
                }
                kept.push(shorten_token_path(t));
                i += 1;
            }
            let detail = if !kept.is_empty() {
                kept.join(" ")
            } else if saw_stream_json {
                "stream-json".to_owned()
            } else {
                shorten_paths_in_text(args)
            };
            Some(ProcessLabel {
                primary: "claude".to_owned(),
                detail,
            })
        }
        "opencode" => {
            if tokens.first().map(String::as_str) == Some("serve") {
                let mut host: Option<&str> = None;
                let mut port: Option<&str> = None;
                let mut rest = Vec::new();
                let mut i = 1;
                while i < tokens.len() {
                    match tokens[i].as_str() {
                        "--hostname" if i + 1 < tokens.len() => {
                            host = Some(tokens[i + 1].as_str());
                            i += 2;
                        }
                        "--port" if i + 1 < tokens.len() => {
                            port = Some(tokens[i + 1].as_str());
                            i += 2;
                        }
                        other => {
                            rest.push(shorten_token_path(other));
                            i += 1;
                        }
                    }
                }
                let mut parts = Vec::new();
                match (host, port) {
                    (Some(h), Some(p)) => parts.push(format!("{h}:{p}")),
                    (Some(h), None) => parts.push(h.to_owned()),
                    (None, Some(p)) => parts.push(format!(":{p}")),
                    (None, None) => {}
                }
                parts.extend(rest);
                return Some(ProcessLabel {
                    primary: "opencode serve".to_owned(),
                    detail: parts.join(" "),
                });
            }
            None
        }
        "node" | "bun" | "deno" => {
            // Find the first non-flag script token.
            let script_idx = tokens.iter().position(|t| !t.starts_with('-'))?;
            let script = tokens[script_idx].as_str();
            let rest: Vec<String> = tokens[script_idx + 1..]
                .iter()
                .map(|t| shorten_token_path(t))
                .collect();
            // Highlight `node_modules/.bin/<tool>` (MCP servers, build helpers, etc.).
            if let Some((_, bin)) = script.rsplit_once("node_modules/.bin/")
                && !bin.is_empty()
            {
                return Some(ProcessLabel {
                    primary: bin.to_owned(),
                    detail: rest.join(" "),
                });
            }
            if script.contains('/') || script.contains('\\') {
                let short_script = concise_script_path(script);
                let mut detail_parts = vec![short_script];
                detail_parts.extend(rest);
                return Some(ProcessLabel {
                    primary: base.to_owned(),
                    detail: detail_parts.join(" "),
                });
            }
            None
        }
        "npx" | "bunx" | "uvx" => {
            let mut i = 0;
            while i < tokens.len() {
                let t = tokens[i].as_str();
                if matches!(t, "-y" | "--yes" | "--no-install" | "-q" | "--quiet") {
                    i += 1;
                    continue;
                }
                if t.starts_with('-') {
                    i += 1;
                    continue;
                }
                break;
            }
            let pkg = tokens.get(i)?;
            let short_pkg = pkg
                .strip_prefix("@modelcontextprotocol/")
                .unwrap_or(pkg.as_str());
            let rest: Vec<String> = tokens[i + 1..]
                .iter()
                .map(|t| shorten_token_path(t))
                .collect();
            Some(ProcessLabel {
                primary: short_pkg.to_owned(),
                detail: rest.join(" "),
            })
        }
        _ => None,
    }
}

fn concise_script_path(path: &str) -> String {
    let norm = path.replace('\\', "/");
    let parts: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
    let Some(&file) = parts.last() else {
        return path.to_owned();
    };
    if GENERIC_ENTRY_FILES.contains(&file) && parts.len() >= 2 {
        format!("{}/{}", parts[parts.len() - 2], file)
    } else {
        file.to_owned()
    }
}

fn shorten_token_path(tok: &str) -> String {
    if let Some((flag, val)) = tok.split_once('=')
        && flag.starts_with('-')
    {
        return format!("{flag}={}", shorten_single_path(val));
    }
    shorten_single_path(tok)
}

fn shorten_single_path(s: &str) -> String {
    if s.starts_with('/') {
        let rel = home_relative(Path::new(s));
        if rel != s {
            return rel;
        }
        // Also collapse `/home/<user>/...` or `/Users/<user>/...` when `$HOME` differs in tests.
        for prefix in ["/home/", "/Users/"] {
            if let Some(after) = s.strip_prefix(prefix)
                && let Some((_, rest)) = after.split_once('/')
            {
                return format!("~/{rest}");
            }
        }
    }
    s.to_owned()
}

fn shorten_paths_in_text(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    if !text.contains('/') {
        return text.to_owned();
    }
    text.split_whitespace()
        .map(shorten_token_path)
        .collect::<Vec<_>>()
        .join(" ")
}

// ---------------------------------------------------------------------------
// Tree building, grouping, coalescing, filtering, sorting & caching
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) enum WorkspaceProcessRowKind {
    AgentGroup {
        /// `Some(id)` for a live agent in `state.agents`, `None` for "Other / Detached".
        agent_id: Option<String>,
        title: String,
        process_count: usize,
        root_targets: Vec<(u32, u64)>,
    },
    CoalescedGroup {
        label: ProcessLabel,
        raw_command: String,
        instance_count: usize,
        total_processes: usize,
        agent_id: Option<String>,
        root_targets: Vec<(u32, u64)>,
        pids: Vec<u32>,
    },
    Process {
        info: ProcessInfo,
        label: ProcessLabel,
        agent_id: Option<String>,
        has_children: bool,
        descendant_count: usize,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct WorkspaceProcessRow {
    pub kind: WorkspaceProcessRowKind,
    pub key: String,
    pub depth: u8,
    pub total_cpu: f32,
    pub total_memory: u64,
    pub listening_ports: Vec<u16>,
    /// `None` if leaf, `Some(true)` if expanded, `Some(false)` if collapsed.
    pub open: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct BuiltProcessList {
    pub rows: Vec<WorkspaceProcessRow>,
    pub total_spawned: usize,
    pub matched_processes: usize,
    pub total_cpu: f32,
    pub total_memory: u64,
    pub has_expandable: bool,
    pub any_open: bool,
}

#[derive(Clone, Debug)]
struct ProcessCacheKey {
    ws_id: Option<String>,
    ws_cwd: Option<String>,
    selected_agent_id: Option<String>,
    spawned_hash: u64,
    filter: String,
    quick_filter: ProcessQuickFilter,
    sort: ProcessSort,
    group_mode: ProcessGroupMode,
    fold_mode: ProcessFoldMode,
    toggled_version: u64,
}

impl ProcessCacheKey {
    #[allow(clippy::too_many_arguments)]
    fn matches(
        &self,
        ws_id: Option<&str>,
        ws_cwd: Option<&str>,
        selected_agent_id: Option<&str>,
        spawned_hash: u64,
        filter: &str,
        quick_filter: ProcessQuickFilter,
        sort: ProcessSort,
        group_mode: ProcessGroupMode,
        fold_mode: ProcessFoldMode,
        toggled_version: u64,
    ) -> bool {
        self.spawned_hash == spawned_hash
            && self.quick_filter == quick_filter
            && self.sort == sort
            && self.group_mode == group_mode
            && self.fold_mode == fold_mode
            && self.toggled_version == toggled_version
            && self.ws_id.as_deref() == ws_id
            && self.ws_cwd.as_deref() == ws_cwd
            && self.selected_agent_id.as_deref() == selected_agent_id
            && self.filter == filter
    }
}

struct CachedProcessList {
    key: ProcessCacheKey,
    built: BuiltProcessList,
    last_used: u64,
}

#[derive(Default)]
struct ProcessListCacheStore {
    entries: HashMap<Id, CachedProcessList>,
    clock: u64,
    rebuilds: u64,
    hits: u64,
}

thread_local! {
    static PROCESS_LIST_CACHE: RefCell<ProcessListCacheStore> = RefCell::new(ProcessListCacheStore::default());
}

fn resolve_agent_id<'a>(state: &'a AppState, owner: &'a Owner) -> Option<&'a str> {
    let Owner::Agent { id, .. } = owner else {
        return None;
    };
    if state.agents.contains_key(id) {
        return Some(id.as_str());
    }
    let listed = state.listed_agent(id);
    if state.agents.contains_key(listed) {
        return Some(listed);
    }
    None
}

fn process_agent_label(state: &AppState, owner: &Owner) -> Option<String> {
    let Owner::Agent { id, .. } = owner else {
        return None;
    };
    if let Some(agent_id) = resolve_agent_id(state, owner)
        && let Some(entry) = state.agents.get(agent_id)
    {
        return Some(entry.snapshot.display_title().to_owned());
    }
    let _ = id;
    Some("Archived agent".to_owned())
}

fn hash_spawned_inputs(state: &AppState, spawned: &[&ProcessInfo]) -> u64 {
    let mut h = crate::ui::widgets::FxHasher::default();
    state.processes.revision.hash(&mut h);
    spawned.len().hash(&mut h);
    let mut seen_agents: HashSet<&str> = HashSet::new();
    for p in spawned {
        p.pid.hash(&mut h);
        p.parent.hash(&mut h);
        p.started.hash(&mut h);
        p.cpu.to_bits().hash(&mut h);
        p.memory.hash(&mut h);
        p.listening_ports.hash(&mut h);
        p.name.hash(&mut h);
        p.args.hash(&mut h);
        p.live_cwd.hash(&mut h);
        if let Owner::Agent { id, .. } = &p.owner {
            id.hash(&mut h);
            if seen_agents.insert(id.as_str()) {
                if let Some(resolved) = resolve_agent_id(state, &p.owner) {
                    resolved.hash(&mut h);
                    if let Some(entry) = state.agents.get(resolved) {
                        entry.snapshot.display_title().hash(&mut h);
                    }
                } else {
                    0u8.hash(&mut h);
                }
            }
        }
    }
    h.finish()
}

struct RawProcNode {
    info: ProcessInfo,
    label: ProcessLabel,
    key: String,
    agent_id: Option<String>,
    agent_title: Option<String>,
    total_cpu: f32,
    total_memory: u64,
    total_processes: usize,
    listening_ports: Vec<u16>,
    children: Vec<Self>,
}

impl RawProcNode {
    fn from_info(
        state: &AppState,
        info: ProcessInfo,
        children: Vec<Self>,
    ) -> Self {
        let label = format_process_label(&info.name, &info.args);
        let key = format!("{}:{}", info.pid, info.started);
        let agent_id = resolve_agent_id(state, &info.owner).map(str::to_owned);
        let agent_title = agent_id
            .as_deref()
            .and_then(|id| state.agents.get(id))
            .map(|e| e.snapshot.display_title().to_owned());
        let mut node = Self {
            info,
            label,
            key,
            agent_id,
            agent_title,
            total_cpu: 0.0,
            total_memory: 0,
            total_processes: 1,
            listening_ports: Vec::new(),
            children,
        };
        node.recompute_totals();
        node
    }

    fn recompute_totals(&mut self) {
        let mut ports = self.info.listening_ports.clone();
        let mut cpu = self.info.cpu;
        let mut mem = self.info.memory;
        let mut count = 1usize;
        for child in &self.children {
            cpu += child.total_cpu;
            mem = mem.saturating_add(child.total_memory);
            count += child.total_processes;
            ports.extend_from_slice(&child.listening_ports);
        }
        ports.sort_unstable();
        ports.dedup();
        self.total_cpu = cpu;
        self.total_memory = mem;
        self.total_processes = count;
        self.listening_ports = ports;
    }

    fn matches_quick(&self, quick: ProcessQuickFilter) -> bool {
        match quick {
            ProcessQuickFilter::All => true,
            ProcessQuickFilter::Active => self.info.cpu > 0.0,
            ProcessQuickFilter::Ports => !self.info.listening_ports.is_empty(),
        }
    }

    fn matches_query(&self, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        if let Some(port_q) = query.strip_prefix(':') {
            if port_q.is_empty() {
                return !self.info.listening_ports.is_empty();
            }
            return self
                .info
                .listening_ports
                .iter()
                .any(|p| p.to_string().contains(port_q));
        }
        let port_exact = query
            .parse::<u16>()
            .ok()
            .is_some_and(|p| self.info.listening_ports.contains(&p));
        if port_exact || self.info.pid.to_string() == query {
            return true;
        }
        if self.info.name.to_lowercase().contains(query)
            || self.info.args.to_lowercase().contains(query)
            || self.label.primary.to_lowercase().contains(query)
            || self.label.detail.to_lowercase().contains(query)
        {
            return true;
        }
        if self
            .info
            .live_cwd
            .as_deref()
            .is_some_and(|cwd| cwd.to_lowercase().contains(query))
        {
            return true;
        }
        self.agent_title
            .as_deref()
            .is_some_and(|t| t.to_lowercase().contains(query))
    }

    /// Filters by both `quick` and `query`, returning `(filtered_node, matched_count)`.
    fn filter(
        mut self,
        quick: ProcessQuickFilter,
        query: &str,
        ancestor_text_matched: bool,
    ) -> Option<(Self, usize)> {
        let own_text = ancestor_text_matched || self.matches_query(query);
        let own_quick = self.matches_quick(quick);
        let own_matched = own_text && own_quick;

        let children = std::mem::take(&mut self.children);
        let mut kept_children = Vec::new();
        let mut child_matches = 0usize;
        for child in children {
            if let Some((kept, count)) = child.filter(quick, query, own_text) {
                kept_children.push(kept);
                child_matches += count;
            }
        }
        self.children = kept_children;
        let total_matches = child_matches + usize::from(own_matched);
        if total_matches == 0 {
            return None;
        }
        self.recompute_totals();
        Some((self, total_matches))
    }
}

enum DisplayNode {
    Process {
        info: ProcessInfo,
        label: ProcessLabel,
        key: String,
        agent_id: Option<String>,
        total_cpu: f32,
        total_memory: u64,
        total_processes: usize,
        listening_ports: Vec<u16>,
        children: Vec<Self>,
    },
    Coalesced {
        key: String,
        label: ProcessLabel,
        raw_command: String,
        total_cpu: f32,
        total_memory: u64,
        total_processes: usize,
        listening_ports: Vec<u16>,
        agent_id: Option<String>,
        root_targets: Vec<(u32, u64)>,
        pids: Vec<u32>,
        members: Vec<Self>,
    },
}

impl DisplayNode {
    fn key(&self) -> &str {
        match self {
            Self::Process { key, .. } | Self::Coalesced { key, .. } => key,
        }
    }

    fn sort_name(&self) -> &str {
        match self {
            Self::Process { label, .. } | Self::Coalesced { label, .. } => &label.primary,
        }
    }

    fn total_cpu(&self) -> f32 {
        match self {
            Self::Process { total_cpu, .. } | Self::Coalesced { total_cpu, .. } => *total_cpu,
        }
    }

    fn total_memory(&self) -> u64 {
        match self {
            Self::Process { total_memory, .. } | Self::Coalesced { total_memory, .. } => {
                *total_memory
            }
        }
    }

    fn listening_ports(&self) -> &[u16] {
        match self {
            Self::Process { listening_ports, .. } | Self::Coalesced { listening_ports, .. } => {
                listening_ports
            }
        }
    }

    fn sort_recursive(&mut self, sort: ProcessSort) {
        let children = match self {
            Self::Process { children, .. } => children,
            Self::Coalesced { members, .. } => members,
        };
        children.sort_by(|a, b| compare_display_nodes(a, b, sort));
        for child in children {
            child.sort_recursive(sort);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_rows(
        self,
        depth: u8,
        fold_mode: ProcessFoldMode,
        filtering: bool,
        crowded: bool,
        toggled: &BTreeSet<String>,
        has_expandable: &mut bool,
        any_open: &mut bool,
        out: &mut Vec<WorkspaceProcessRow>,
    ) {
        match self {
            Self::Process {
                info,
                label,
                key,
                agent_id,
                total_cpu,
                total_memory,
                total_processes,
                listening_ports,
                children,
            } => {
                let has_children = !children.is_empty();
                let open = has_children.then(|| {
                    *has_expandable = true;
                    let default_open = match fold_mode {
                        ProcessFoldMode::AllExpanded => true,
                        ProcessFoldMode::AllCollapsed => false,
                        ProcessFoldMode::Smart => filtering || (!crowded && depth < 2),
                    };
                    let is_open = default_open ^ toggled.contains(&key);
                    *any_open |= is_open;
                    is_open
                });
                let descendant_count = total_processes.saturating_sub(1);
                out.push(WorkspaceProcessRow {
                    kind: WorkspaceProcessRowKind::Process {
                        info,
                        label,
                        agent_id,
                        has_children,
                        descendant_count,
                    },
                    key,
                    depth,
                    total_cpu,
                    total_memory,
                    listening_ports,
                    open,
                });
                if open == Some(true) {
                    for child in children {
                        child.push_rows(
                            depth.saturating_add(1),
                            fold_mode,
                            filtering,
                            crowded,
                            toggled,
                            has_expandable,
                            any_open,
                            out,
                        );
                    }
                }
            }
            Self::Coalesced {
                key,
                label,
                raw_command,
                total_cpu,
                total_memory,
                total_processes,
                listening_ports,
                agent_id,
                root_targets,
                pids,
                members,
            } => {
                *has_expandable = true;
                let default_open = matches!(fold_mode, ProcessFoldMode::AllExpanded);
                let is_open = default_open ^ toggled.contains(&key);
                *any_open |= is_open;
                let instance_count = members.len();
                out.push(WorkspaceProcessRow {
                    kind: WorkspaceProcessRowKind::CoalescedGroup {
                        label,
                        raw_command,
                        instance_count,
                        total_processes,
                        agent_id,
                        root_targets,
                        pids,
                    },
                    key,
                    depth,
                    total_cpu,
                    total_memory,
                    listening_ports,
                    open: Some(is_open),
                });
                if is_open {
                    for member in members {
                        member.push_rows(
                            depth.saturating_add(1),
                            fold_mode,
                            filtering,
                            crowded,
                            toggled,
                            has_expandable,
                            any_open,
                            out,
                        );
                    }
                }
            }
        }
    }
}

struct AgentGroupNode {
    key: String,
    agent_id: Option<String>,
    title: String,
    process_count: usize,
    total_cpu: f32,
    total_memory: u64,
    listening_ports: Vec<u16>,
    root_targets: Vec<(u32, u64)>,
    children: Vec<DisplayNode>,
}

fn cmp_ascii_ci(a: &str, b: &str) -> Ordering {
    for (&x, &y) in a.as_bytes().iter().zip(b.as_bytes()) {
        let ord = x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase());
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

fn compare_metrics(
    a_cpu: f32,
    b_cpu: f32,
    a_mem: u64,
    b_mem: u64,
    a_name: &str,
    b_name: &str,
    a_ports: &[u16],
    b_ports: &[u16],
    a_key: &str,
    b_key: &str,
    sort: ProcessSort,
) -> Ordering {
    let cpu_ord = || (b_cpu.round() as u32).cmp(&(a_cpu.round() as u32));
    let mem_ord = || b_mem.cmp(&a_mem);
    let name_ord = || cmp_ascii_ci(a_name, b_name);
    let ports_ord = || {
        a_ports
            .is_empty()
            .cmp(&b_ports.is_empty())
            .then_with(|| b_ports.len().cmp(&a_ports.len()))
            .then_with(|| a_ports.first().cmp(&b_ports.first()))
    };
    let primary = match sort {
        ProcessSort::Cpu => cpu_ord().then_with(mem_ord).then_with(name_ord),
        ProcessSort::Ram => mem_ord().then_with(cpu_ord).then_with(name_ord),
        ProcessSort::Name => name_ord().then_with(mem_ord).then_with(cpu_ord),
        ProcessSort::Ports => ports_ord()
            .then_with(cpu_ord)
            .then_with(mem_ord)
            .then_with(name_ord),
    };
    primary.then_with(|| a_key.cmp(b_key))
}

fn compare_display_nodes(a: &DisplayNode, b: &DisplayNode, sort: ProcessSort) -> Ordering {
    compare_metrics(
        a.total_cpu(),
        b.total_cpu(),
        a.total_memory(),
        b.total_memory(),
        a.sort_name(),
        b.sort_name(),
        a.listening_ports(),
        b.listening_ports(),
        a.key(),
        b.key(),
        sort,
    )
}

fn compare_agent_groups(a: &AgentGroupNode, b: &AgentGroupNode, sort: ProcessSort) -> Ordering {
    if sort == ProcessSort::Name {
        // Keep "Other / Detached" at the end when sorting alphabetically by agent name.
        let detached_ord = a.agent_id.is_none().cmp(&b.agent_id.is_none());
        if detached_ord != Ordering::Equal {
            return detached_ord;
        }
    }
    compare_metrics(
        a.total_cpu,
        b.total_cpu,
        a.total_memory,
        b.total_memory,
        &a.title,
        &b.title,
        &a.listening_ports,
        &b.listening_ports,
        &a.key,
        &b.key,
        sort,
    )
}

fn build_raw_forest(state: &AppState, procs: &[&ProcessInfo]) -> Vec<RawProcNode> {
    fn build_node(
        state: &AppState,
        process: &ProcessInfo,
        children: &BTreeMap<u32, Vec<&ProcessInfo>>,
        depth: usize,
    ) -> RawProcNode {
        let below = children.get(&process.pid).filter(|_| depth < 64);
        let nodes = below
            .into_iter()
            .flatten()
            .map(|child| build_node(state, child, children, depth + 1))
            .collect();
        RawProcNode::from_info(state, process.clone(), nodes)
    }

    let pids: HashSet<u32> = procs.iter().map(|p| p.pid).collect();
    let mut children: BTreeMap<u32, Vec<&ProcessInfo>> = BTreeMap::new();
    let mut roots = Vec::new();
    for &process in procs {
        if pids.contains(&process.parent) && process.parent != process.pid {
            children.entry(process.parent).or_default().push(process);
        } else {
            roots.push(process);
        }
    }
    roots
        .into_iter()
        .map(|p| build_node(state, p, &children, 0))
        .collect()
}

/// Coalesces repeated identical sibling processes into `DisplayNode::Coalesced` groups.
fn coalesce_siblings(scope: &str, nodes: Vec<RawProcNode>) -> Vec<DisplayNode> {
    let mut uncoalesced = Vec::new();
    let mut buckets: BTreeMap<(String, String), Vec<RawProcNode>> = BTreeMap::new();

    for node in nodes {
        let trimmed_args = node.info.args.trim();
        let can_coalesce = node.children.is_empty() || !trimmed_args.is_empty();
        if can_coalesce {
            buckets
                .entry((node.info.name.clone(), trimmed_args.to_owned()))
                .or_default()
                .push(node);
        } else {
            uncoalesced.push(node);
        }
    }

    let mut out = Vec::with_capacity(uncoalesced.len() + buckets.len());
    for node in uncoalesced {
        out.push(raw_to_display(node));
    }

    for ((raw_name, trimmed_args), mut group) in buckets {
        if group.len() == 1 {
            out.push(raw_to_display(group.pop().unwrap()));
            continue;
        }
        let label = group[0].label.clone();
        let raw_command = command_line(&group[0].info);
        let first_agent = group[0].agent_id.clone();
        let shared_agent = if group.iter().all(|n| n.agent_id == first_agent) {
            first_agent
        } else {
            None
        };
        let mut total_cpu = 0.0f32;
        let mut total_memory = 0u64;
        let mut total_processes = 0usize;
        let mut listening_ports = Vec::new();
        let mut root_targets = Vec::with_capacity(group.len());
        let mut pids = Vec::with_capacity(group.len());
        let mut members = Vec::with_capacity(group.len());

        for member in group {
            total_cpu += member.total_cpu;
            total_memory = total_memory.saturating_add(member.total_memory);
            total_processes += member.total_processes;
            listening_ports.extend_from_slice(&member.listening_ports);
            root_targets.push((member.info.pid, member.info.started));
            pids.push(member.info.pid);
            members.push(raw_to_display(member));
        }
        listening_ports.sort_unstable();
        listening_ports.dedup();
        pids.sort_unstable();
        let key = format!("group:{scope}:{raw_name}\0{trimmed_args}");
        out.push(DisplayNode::Coalesced {
            key,
            label,
            raw_command,
            total_cpu,
            total_memory,
            total_processes,
            listening_ports,
            agent_id: shared_agent,
            root_targets,
            pids,
            members,
        });
    }
    out
}

fn raw_to_display(node: RawProcNode) -> DisplayNode {
    let scope = format!("pid:{}", node.key);
    let children = coalesce_siblings(&scope, node.children);
    DisplayNode::Process {
        info: node.info,
        label: node.label,
        key: node.key,
        agent_id: node.agent_id,
        total_cpu: node.total_cpu,
        total_memory: node.total_memory,
        total_processes: node.total_processes,
        listening_ports: node.listening_ports,
        children,
    }
}

/// Builds the full flat row list for the Explorer Processes tab without caching.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_workspace_process_list(
    state: &AppState,
    spawned: &[&ProcessInfo],
    filter: &str,
    quick_filter: ProcessQuickFilter,
    sort: ProcessSort,
    group_mode: ProcessGroupMode,
    fold_mode: ProcessFoldMode,
    toggled: &BTreeSet<String>,
) -> BuiltProcessList {
    let total_spawned = spawned.len();
    let total_cpu: f32 = spawned.iter().map(|p| p.cpu).sum();
    let total_memory: u64 = spawned.iter().map(|p| p.memory).sum();
    if total_spawned == 0 {
        return BuiltProcessList::default();
    }

    let query = filter.trim().to_lowercase();
    let filtering = !query.is_empty() || quick_filter != ProcessQuickFilter::All;
    let crowded = total_spawned > CROWDED_PROCESS_THRESHOLD;
    let mut rows = Vec::new();
    let mut matched_processes = 0usize;
    let mut has_expandable = false;
    let mut any_open = false;

    match group_mode {
        ProcessGroupMode::ByAgent => {
            let mut by_agent: BTreeMap<&str, Vec<&ProcessInfo>> = BTreeMap::new();
            let mut detached: Vec<&ProcessInfo> = Vec::new();
            for &proc in spawned {
                if let Some(agent_id) = resolve_agent_id(state, &proc.owner) {
                    by_agent.entry(agent_id).or_default().push(proc);
                } else {
                    detached.push(proc);
                }
            }

            let mut groups: Vec<AgentGroupNode> = Vec::new();
            let mut push_bucket = |agent_id: Option<&str>, title: String, procs: &[&ProcessInfo]| {
                if procs.is_empty() {
                    return;
                }
                let raw_roots = build_raw_forest(state, procs);
                let mut filtered_roots = Vec::new();
                let mut bucket_matches = 0usize;
                for root in raw_roots {
                    if filtering {
                        if let Some((kept, count)) = root.filter(quick_filter, &query, false) {
                            filtered_roots.push(kept);
                            bucket_matches += count;
                        }
                    } else {
                        bucket_matches += root.total_processes;
                        filtered_roots.push(root);
                    }
                }
                if filtered_roots.is_empty() {
                    return;
                }
                matched_processes += bucket_matches;
                let group_cpu: f32 = filtered_roots.iter().map(|r| r.total_cpu).sum();
                let group_mem: u64 = filtered_roots.iter().map(|r| r.total_memory).sum();
                let group_count: usize = filtered_roots.iter().map(|r| r.total_processes).sum();
                let root_targets: Vec<(u32, u64)> = filtered_roots
                    .iter()
                    .map(|r| (r.info.pid, r.info.started))
                    .collect();
                let mut ports = Vec::new();
                for root in &filtered_roots {
                    ports.extend_from_slice(&root.listening_ports);
                }
                ports.sort_unstable();
                ports.dedup();
                let scope = agent_id.map_or_else(|| "detached".to_owned(), |id| format!("agent:{id}"));
                let mut children = coalesce_siblings(&scope, filtered_roots);
                children.sort_by(|a, b| compare_display_nodes(a, b, sort));
                for child in &mut children {
                    child.sort_recursive(sort);
                }
                let key = agent_id.map_or_else(|| "agent:__detached__".to_owned(), |id| format!("agent:{id}"));
                groups.push(AgentGroupNode {
                    key,
                    agent_id: agent_id.map(str::to_owned),
                    title,
                    process_count: group_count,
                    total_cpu: group_cpu,
                    total_memory: group_mem,
                    listening_ports: ports,
                    root_targets,
                    children,
                });
            };

            for (agent_id, procs) in by_agent {
                let title = state
                    .agents
                    .get(agent_id)
                    .map_or_else(|| agent_id.to_owned(), |e| e.snapshot.display_title().to_owned());
                push_bucket(Some(agent_id), title, &procs);
            }
            push_bucket(None, "Other / Detached".to_owned(), &detached);

            groups.sort_by(|a, b| compare_agent_groups(a, b, sort));
            let single_compact_group = groups.len() == 1 && groups[0].children.len() <= SINGLE_AGENT_EXPAND_LIMIT;

            for group in groups {
                has_expandable = true;
                let default_open = match fold_mode {
                    ProcessFoldMode::AllExpanded => true,
                    ProcessFoldMode::AllCollapsed => false,
                    ProcessFoldMode::Smart => filtering || !crowded || single_compact_group,
                };
                let is_open = default_open ^ toggled.contains(&group.key);
                any_open |= is_open;
                rows.push(WorkspaceProcessRow {
                    kind: WorkspaceProcessRowKind::AgentGroup {
                        agent_id: group.agent_id,
                        title: group.title,
                        process_count: group.process_count,
                        root_targets: group.root_targets,
                    },
                    key: group.key,
                    depth: 0,
                    total_cpu: group.total_cpu,
                    total_memory: group.total_memory,
                    listening_ports: group.listening_ports,
                    open: Some(is_open),
                });
                if is_open {
                    for child in group.children {
                        child.push_rows(
                            1,
                            fold_mode,
                            filtering,
                            crowded,
                            toggled,
                            &mut has_expandable,
                            &mut any_open,
                            &mut rows,
                        );
                    }
                }
            }
        }
        ProcessGroupMode::Tree => {
            let raw_roots = build_raw_forest(state, spawned);
            let mut filtered_roots = Vec::new();
            for root in raw_roots {
                if filtering {
                    if let Some((kept, count)) = root.filter(quick_filter, &query, false) {
                        filtered_roots.push(kept);
                        matched_processes += count;
                    }
                } else {
                    matched_processes += root.total_processes;
                    filtered_roots.push(root);
                }
            }
            let mut display_roots = coalesce_siblings("root", filtered_roots);
            display_roots.sort_by(|a, b| compare_display_nodes(a, b, sort));
            for root in &mut display_roots {
                root.sort_recursive(sort);
            }
            for root in display_roots {
                root.push_rows(
                    0,
                    fold_mode,
                    filtering,
                    crowded,
                    toggled,
                    &mut has_expandable,
                    &mut any_open,
                    &mut rows,
                );
            }
        }
    }

    BuiltProcessList {
        rows,
        total_spawned,
        matched_processes,
        total_cpu,
        total_memory,
        has_expandable,
        any_open,
    }
}

/// Returns the cached `BuiltProcessList` for `id`, rebuilding only when any input key changed.
#[allow(clippy::too_many_arguments)]
fn cached_workspace_process_list_hashed<R>(
    id: Id,
    state: &AppState,
    spawned: &[&ProcessInfo],
    spawned_hash: u64,
    filter: &str,
    quick_filter: ProcessQuickFilter,
    sort: ProcessSort,
    group_mode: ProcessGroupMode,
    fold_mode: ProcessFoldMode,
    toggled: &BTreeSet<String>,
    toggled_version: u64,
    f: impl FnOnce(&BuiltProcessList) -> R,
) -> R {
    let ws_id = state.explorer_workspace_id();
    let ws_cwd = state.selected_directory();
    let selected_agent_id = state.selected_agent_id.as_deref();
    let norm_filter = filter.trim().to_lowercase();

    PROCESS_LIST_CACHE.with(|cell| {
        let mut store = cell.borrow_mut();
        store.clock = store.clock.wrapping_add(1);
        let clock = store.clock;

        let hit = store.entries.get(&id).is_some_and(|entry| {
            entry.key.matches(
                ws_id,
                ws_cwd,
                selected_agent_id,
                spawned_hash,
                &norm_filter,
                quick_filter,
                sort,
                group_mode,
                fold_mode,
                toggled_version,
            )
        });
        if hit {
            store.hits = store.hits.wrapping_add(1);
            let entry = store.entries.get_mut(&id).unwrap();
            entry.last_used = clock;
            return f(&entry.built);
        }

        let built = build_workspace_process_list(
            state,
            spawned,
            &norm_filter,
            quick_filter,
            sort,
            group_mode,
            fold_mode,
            toggled,
        );
        store.rebuilds = store.rebuilds.wrapping_add(1);

        if store.entries.len() >= MAX_CACHED_VIEWS && !store.entries.contains_key(&id) {
            if let Some(evict_id) = store
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| *k)
            {
                store.entries.remove(&evict_id);
            }
        }
        let key = ProcessCacheKey {
            ws_id: ws_id.map(str::to_owned),
            ws_cwd: ws_cwd.map(str::to_owned),
            selected_agent_id: selected_agent_id.map(str::to_owned),
            spawned_hash,
            filter: norm_filter,
            quick_filter,
            sort,
            group_mode,
            fold_mode,
            toggled_version,
        };
        store.entries.insert(
            id,
            CachedProcessList {
                key,
                built,
                last_used: clock,
            },
        );
        f(&store.entries[&id].built)
    })
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn cached_workspace_process_list<R>(
    id: Id,
    state: &AppState,
    spawned: &[&ProcessInfo],
    filter: &str,
    quick_filter: ProcessQuickFilter,
    sort: ProcessSort,
    group_mode: ProcessGroupMode,
    fold_mode: ProcessFoldMode,
    toggled: &BTreeSet<String>,
    toggled_version: u64,
    f: impl FnOnce(&BuiltProcessList) -> R,
) -> R {
    let spawned_hash = hash_spawned_inputs(state, spawned);
    cached_workspace_process_list_hashed(
        id,
        state,
        spawned,
        spawned_hash,
        filter,
        quick_filter,
        sort,
        group_mode,
        fold_mode,
        toggled,
        toggled_version,
        f,
    )
}

// ---------------------------------------------------------------------------
// Actions & UI rendering
// ---------------------------------------------------------------------------

enum ProcessRowAction {
    ToggleCollapse(String),
    ToggleInspect(String),
    JumpToAgent(String),
    AskConfirm(ProcessConfirmTarget),
    CancelConfirm,
    EndTargets {
        targets: Vec<(u32, u64)>,
        label: String,
    },
    CopyToast(String, String),
    Port(PortPillAction),
    OpenResources,
    ClearFilters,
}

fn agent_status_text(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::Running => "Running",
        AgentStatus::NeedsInput => "Needs input",
        AgentStatus::Failed => "Failed",
        AgentStatus::RateLimited => "Rate limited",
        AgentStatus::Unread => "Unread",
        AgentStatus::Idle => "Idle",
    }
}

/// Renders the Explorer Processes tab.
pub(super) fn show(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    if state.selected_workspace_id.is_none() && state.selected_agent_id.is_none() {
        empty_state(
            ui,
            &p,
            Icon::Cpu,
            "No workspace open",
            "Open a workspace to inspect processes spawned by its agents.",
            None,
        );
        return;
    }
    if !state.has_resources_view() {
        match state.no_resources_text() {
            Some(text) => {
                if has_port_forwards(state) {
                    ui.add_space(6.0);
                    let mut port_action = None;
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(MARGIN as i8, 0))
                        .show(ui, |ui| {
                            port_action = show_port_forwards_card(
                                ui,
                                state,
                                &p,
                                "explorer_port_forwards",
                            );
                        });
                    if let Some(port) = port_action {
                        apply_port_pill_action(ui, state, port);
                    }
                }
                empty_state(ui, &p, Icon::Cpu, "Processes not available", &text, None);
            }
            None => show_waiting(ui, &p, &state.connection, "Loading processes"),
        }
        return;
    }
    let has_sample = if state.sees_processes() {
        state.processes.snapshot.cores > 0
    } else {
        state.remote_resources.received_any || !state.processes.snapshot.processes.is_empty()
    };
    if !has_sample {
        super::show_loading(ui, &p, "Loading processes");
        return;
    }

    let can_end = state.sees_processes();
    let cores = state.processes.snapshot.cores.max(1);
    let mut action: Option<ProcessRowAction> = None;

    // Escape cancels any open inline termination confirmation, or closes an inspected process drawer.
    let escape_pressed = ui.memory(|m| m.focused().is_none())
        && !egui::Popup::is_any_open(ui.ctx())
        && with_explorer_state(view_id(), |view| {
            view.process_confirming.is_some() || view.process_inspected.is_some()
        })
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));

    let spawned = state.workspace_spawned_processes();
    let spawned_count = spawned.len();

    let (
        quick_filter,
        sort,
        group_mode,
        fold_mode,
        toggled_version,
        filter_snapshot,
        is_filtered,
    ) = with_explorer_state(view_id(), |view| {
        if escape_pressed {
            if view.process_confirming.is_some() {
                view.process_confirming = None;
            } else {
                view.process_inspected = None;
            }
        }
        // Search bar.
        sub_bar(ui, &p, sub_bar_height(), |ui| {
            let width = ui.available_width();
            let resp = search_field(
                ui,
                &p,
                "explorer_process_filter",
                &mut view.process_filter,
                "Filter processes or :port",
                width,
            );
            if resp.changed() {
                // Typing in search auto-expands matching branches cleanly.
                view.set_process_fold_mode(ProcessFoldMode::Smart);
            }
            if resp.lost_focus()
                && !view.process_filter.is_empty()
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
            {
                view.process_filter.clear();
                view.set_process_fold_mode(ProcessFoldMode::Smart);
                resp.request_focus();
            }
        });
        let is_filtered = !view.process_filter.trim().is_empty()
            || view.process_quick_filter != ProcessQuickFilter::All;
        (
            view.process_quick_filter,
            view.process_sort,
            view.process_group_mode,
            view.process_fold_mode,
            view.process_toggled_version,
            view.process_filter.clone(),
            is_filtered,
        )
    });

    if spawned_count == 0 {
        if has_port_forwards(state) {
            ui.add_space(6.0);
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(MARGIN as i8, 0))
                .show(ui, |ui| {
                    if let Some(pa) =
                        show_port_forwards_card(ui, state, &p, "explorer_port_forwards")
                    {
                        action = Some(ProcessRowAction::Port(pa));
                    }
                });
            if let Some(ProcessRowAction::Port(pa)) = action {
                apply_port_pill_action(ui, state, pa);
            }
        }
        empty_state(
            ui,
            &p,
            Icon::Cpu,
            "No spawned processes",
            "Processes started by agents in this workspace appear here.",
            None,
        );
        return;
    }

    // Build or retrieve cached rows once (also yields summary counts and fold state for toolbar).
    let spawned_hash = hash_spawned_inputs(state, &spawned);
    let (mut built_summary, has_expandable, any_open) = with_explorer_state(view_id(), |view| {
        cached_workspace_process_list_hashed(
            view_id(),
            state,
            &spawned,
            spawned_hash,
            &filter_snapshot,
            quick_filter,
            sort,
            group_mode,
            fold_mode,
            &view.process_toggled,
            toggled_version,
            |built| {
                (
                    (
                        built.total_spawned,
                        built.matched_processes,
                        built.total_cpu,
                        built.total_memory,
                        built.rows.is_empty(),
                    ),
                    built.has_expandable,
                    built.any_open,
                )
            },
        )
    });

    // Compact toolbar strip: quick filter chips + sort + group toggle + collapse/expand all.
    let mut toolbar_mutated = false;
    let mut is_filtered = is_filtered;
    let mut active_quick_filter = quick_filter;
    with_explorer_state(view_id(), |view| {
        toolbar_mutated = show_controls_toolbar(ui, &p, view, has_expandable, any_open);
        if toolbar_mutated {
            active_quick_filter = view.process_quick_filter;
            is_filtered = !view.process_filter.trim().is_empty()
                || view.process_quick_filter != ProcessQuickFilter::All;
            built_summary = cached_workspace_process_list_hashed(
                view_id(),
                state,
                &spawned,
                spawned_hash,
                &view.process_filter,
                view.process_quick_filter,
                view.process_sort,
                view.process_group_mode,
                view.process_fold_mode,
                &view.process_toggled,
                view.process_toggled_version,
                |built| {
                    (
                        built.total_spawned,
                        built.matched_processes,
                        built.total_cpu,
                        built.total_memory,
                        built.rows.is_empty(),
                    )
                },
            );
            ui.ctx().request_repaint();
        }
    });
    let (total_spawned, matched_processes, total_cpu, total_memory, is_empty) = built_summary;

    // Compact summary strip with shortcut to full Resources view.
    let strip_h = ui_row(26.0);
    let (strip_rect, strip_resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), strip_h), Sense::hover());
    let cy = strip_rect.center().y;
    let count_text = if is_filtered {
        format!("{matched_processes} of {}", plural(total_spawned, "process"))
    } else {
        plural(total_spawned, "process")
    };
    let summary = format!(
        "{count_text} \u{b7} {} CPU \u{b7} {}",
        format_cpu(total_cpu),
        format_memory(total_memory),
    );
    let btn_center = Pos2::new(strip_rect.right() - MARGIN - 12.0, cy);
    let summary_x = strip_rect.left() + MARGIN + 4.0;
    let summary_room = (btn_center.x - 16.0 - summary_x).max(0.0);
    let summary_font = ui_font(Weight::Regular, 11.5);
    paint_truncated_text(
        ui.painter(),
        summary_x,
        cy,
        summary_room,
        &summary,
        summary_font.clone(),
        p.foreground_muted,
    );
    let summary_rect = Rect::from_min_max(
        Pos2::new(summary_x, strip_rect.top()),
        Pos2::new((btn_center.x - 14.0).max(summary_x), strip_rect.bottom()),
    );
    if pointer_in(ui, summary_rect) {
        let full_w = cached_no_wrap_galley(ui.painter(), &summary, summary_font, Color32::PLACEHOLDER)
            .size()
            .x;
        if full_w > summary_room + 1.0 {
            tooltip(strip_resp, &p, &summary, None);
        }
    }
    if IconButton::new(Icon::ArrowRight, "Open Resources")
        .small()
        .show_at(ui, &p, btn_center, ui.scope_id().with("open_resources"))
        .clicked()
    {
        action = Some(ProcessRowAction::OpenResources);
    }
    hairline(ui, &p);

    if !state.port_forwards.forwards.is_empty()
        || (active_quick_filter == ProcessQuickFilter::Ports && has_port_forwards(state))
    {
        ui.add_space(6.0);
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(MARGIN as i8, 0))
            .show(ui, |ui| {
                if let Some(pa) =
                    show_port_forwards_card(ui, state, &p, "explorer_port_forwards")
                {
                    action = Some(ProcessRowAction::Port(pa));
                }
            });
        ui.add_space(4.0);
    }

    if is_empty {
        let clear = is_filtered.then(|| TextButton::new(ButtonKind::Secondary, "Clear filters"));
        if empty_state(
            ui,
            &p,
            Icon::Search,
            "No matching processes",
            "Try a different filter or clear the active filters.",
            clear,
        ) {
            action = Some(ProcessRowAction::ClearFilters);
        }
    } else {
        with_explorer_state(view_id(), |view| {
            let confirming = view.process_confirming.clone();
            let inspected_key = view.process_inspected.clone();
            let (
                cur_quick,
                cur_sort,
                cur_group,
                cur_fold,
                cur_toggled_ver,
                cur_filter,
            ) = (
                view.process_quick_filter,
                view.process_sort,
                view.process_group_mode,
                view.process_fold_mode,
                view.process_toggled_version,
                view.process_filter.clone(),
            );
            let mut confirm_target_seen = false;
            let mut inspected_seen = false;

            cached_workspace_process_list_hashed(
                view_id(),
                state,
                &spawned,
                spawned_hash,
                &cur_filter,
                cur_quick,
                cur_sort,
                cur_group,
                cur_fold,
                &view.process_toggled,
                cur_toggled_ver,
                |built| {
                    if let Some(ref c) = confirming {
                        confirm_target_seen = built.rows.iter().any(|row| row_matches_confirm(row, c));
                    }
                    let inspected_idx = inspected_key.as_deref().and_then(|key| {
                        built.rows.iter().position(|row| row.key == key)
                    });
                    inspected_seen = inspected_idx.is_some();

                    let drawer_cache_id = Id::unique("explorer_process_drawer_h");
                    let avail_w = ui.available_width();
                    let (ppp_bits, atlas_generation) = frame_render_metrics(ui.ctx());
                    let drawer_layout_key = (
                        inspected_key.clone(),
                        spawned_hash,
                        avail_w.to_bits(),
                        ui_px(13.0).to_bits(),
                        ui_row(100.0).to_bits(),
                        p.has_classic_font(),
                        ppp_bits,
                        atlas_generation,
                        frame_ctx_uid(),
                    );
                    let cached_drawer_h = inspected_idx.map_or(0.0, |_| {
                        ui.ctx()
                            .data(|d| {
                                d.get_temp::<((Option<String>, u64, u32, u32, u32, bool, u32, u32, u64), f32)>(
                                    drawer_cache_id,
                                )
                                .filter(|(k, _)| *k == drawer_layout_key)
                                .map(|(_, h)| h)
                            })
                            .unwrap_or_else(|| ui_row(120.0))
                    });

                    let top_pad = 4.0;
                    let bottom_pad = 8.0;
                    let agent_h = ui_row(AGENT_GROUP_ROW_HEIGHT);
                    let proc_h = ui_row(PROCESS_ROW_HEIGHT);
                    let mut tops = Vec::with_capacity(built.rows.len() + 1);
                    let mut y = top_pad;
                    for (i, row) in built.rows.iter().enumerate() {
                        tops.push(y);
                        let row_h = match row.kind {
                            WorkspaceProcessRowKind::AgentGroup { .. } => agent_h,
                            _ => proc_h,
                        };
                        y += row_h;
                        if inspected_idx == Some(i)
                            && matches!(row.kind, WorkspaceProcessRowKind::Process { .. })
                        {
                            y += cached_drawer_h;
                        }
                    }
                    let total_h = y + bottom_pad;
                    tops.push(total_h);

                    let area = egui::ScrollArea::vertical().auto_shrink([false, false]);
                    let scroll_key = format!("processes/{}", state.explorer.current_cwd);
                    tab_scroll(ui, &scroll_key, area, |ui, area| {
                        area.show_viewport(ui, |ui, viewport| {
                            let (outer, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), total_h),
                                Sense::hover(),
                            );
                            let first = tops
                                .partition_point(|&top| top < viewport.min.y)
                                .saturating_sub(1)
                                .min(built.rows.len());
                            let last = tops
                                .partition_point(|&top| top <= viewport.max.y)
                                .min(built.rows.len());
                            for i in first..last {
                                let row = &built.rows[i];
                                let inspected = inspected_idx == Some(i);
                                let slot_h = if inspected {
                                    10_000.0
                                } else {
                                    (tops[i + 1] - tops[i]).max(1.0)
                                };
                                let slot = Rect::from_min_size(
                                    Pos2::new(outer.left(), outer.top() + tops[i]),
                                    Vec2::new(outer.width(), slot_h),
                                );
                                let mut child = ui.new_child(
                                    UiBuilder::new()
                                        .max_rect(slot)
                                        .layout(Layout::top_down(Align::Min)),
                                );
                                if let Some(picked) = show_workspace_row(
                                    &mut child,
                                    state,
                                    &p,
                                    row,
                                    &built.rows[i + 1..],
                                    inspected,
                                    confirming.as_ref(),
                                    can_end,
                                    cores,
                                ) {
                                    action = Some(picked);
                                }
                                if inspected
                                    && let WorkspaceProcessRowKind::Process { ref info, .. } = row.kind
                                {
                                    let before_drawer = child.cursor().top();
                                    show_inspected_process(&mut child, state, &p, info);
                                    let measured = (child.cursor().top() - before_drawer).ceil();
                                    if measured > 0.0 && (measured - cached_drawer_h).abs() > 1.0 {
                                        child.ctx().data_mut(|d| {
                                            d.insert_temp(
                                                drawer_cache_id,
                                                (drawer_layout_key.clone(), measured),
                                            );
                                        });
                                        child.ctx().request_repaint();
                                    }
                                }
                            }
                        })
                    });
                },
            );

            if confirming.is_some() && !confirm_target_seen {
                view.process_confirming = None;
            }
            if inspected_key.is_some() && !inspected_seen {
                view.process_inspected = None;
            }
        });
    }

    // Drop borrowed `spawned` before mutating `state`.
    drop(spawned);
    if toolbar_mutated {
        state.changes.pane(Pane::Explorer);
    }

    match action {
        Some(ProcessRowAction::ToggleCollapse(key)) => {
            with_explorer_state(view_id(), |view| {
                view.toggle_process_row(key);
            });
            state.changes.pane(Pane::Explorer);
        }
        Some(ProcessRowAction::ToggleInspect(key)) => {
            with_explorer_state(view_id(), |view| {
                if view.process_inspected.as_deref() == Some(key.as_str()) {
                    view.process_inspected = None;
                } else {
                    view.process_inspected = Some(key);
                }
            });
            state.changes.pane(Pane::Explorer);
        }
        Some(ProcessRowAction::JumpToAgent(agent_id)) => {
            if state.agents.contains_key(&agent_id) {
                state.select_agent(agent_id);
            }
        }
        Some(ProcessRowAction::AskConfirm(target)) => {
            with_explorer_state(view_id(), |view| {
                view.process_confirming = Some(target);
            });
            state.changes.pane(Pane::Explorer);
        }
        Some(ProcessRowAction::CancelConfirm) => {
            with_explorer_state(view_id(), |view| {
                view.process_confirming = None;
            });
            state.changes.pane(Pane::Explorer);
        }
        Some(ProcessRowAction::EndTargets { targets, label }) => {
            with_explorer_state(view_id(), |view| {
                view.process_confirming = None;
            });
            let toast = end_verified_targets(state, &targets, &label);
            state.show_toast(toast);
        }
        Some(ProcessRowAction::CopyToast(text, msg)) => {
            write_clipboard_text(ui.ctx(), &text);
            state.show_toast(Toast::done(msg));
        }
        Some(ProcessRowAction::Port(pa)) => {
            apply_port_pill_action(ui, state, pa);
        }
        Some(ProcessRowAction::OpenResources) => {
            state.active_view = ActiveView::Processes;
            state.changes.everything();
        }
        Some(ProcessRowAction::ClearFilters) => {
            with_explorer_state(view_id(), |view| {
                view.process_filter.clear();
                view.process_quick_filter = ProcessQuickFilter::All;
                view.set_process_fold_mode(ProcessFoldMode::Smart);
            });
            state.changes.pane(Pane::Explorer);
        }
        None => {}
    }
}

/// Ends each `(pid, started)` target after verifying it still exists in the current snapshot
/// with matching start timestamp (guarding against PID reuse).
pub(crate) fn end_verified_targets(
    state: &mut AppState,
    targets: &[(u32, u64)],
    label: &str,
) -> Toast {
    let mut ended = 0usize;
    let mut failed = 0usize;
    let mut first_error: Option<String> = None;

    for &(pid, started) in targets {
        let still_live = state
            .processes
            .snapshot
            .processes
            .iter()
            .any(|p| p.pid == pid && p.started == started);
        if !still_live {
            continue;
        }
        match state.processes.end_tree(pid) {
            Ok(()) => ended += 1,
            Err(error) => {
                failed += 1;
                if first_error.is_none() {
                    first_error = Some(error_text(&error));
                }
            }
        }
    }

    if ended > 0 {
        state.changes.everything();
    }
    match (ended, failed) {
        (0, 0) => Toast::note(format!("{label} has ended already")),
        (1, 0) if targets.len() == 1 => Toast::done(format!("Ended {label}")),
        (n, 0) => Toast::done(format!("Ended {} of {label}", plural(n, "process"))),
        (0, _) => Toast::failed(format!("Could not end {label}")).detail(first_error.unwrap_or_default()),
        (n, f) => Toast::failed(format!("Ended {n} of {} processes of {label}", n + f))
            .detail(first_error.unwrap_or_default()),
    }
}

fn show_controls_toolbar(
    ui: &mut Ui,
    p: &Palette,
    view: &mut crate::diff_cache::ExplorerViewState,
    has_expandable: bool,
    any_open: bool,
) -> bool {
    let mut changed = false;
    let bar_h = ui_row(CONTROL_HEIGHT) + 8.0;
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), bar_h), Sense::hover());
    let inner = Rect::from_min_max(
        Pos2::new(bar_rect.left() + MARGIN, bar_rect.top()),
        Pos2::new(bar_rect.right() - MARGIN, bar_rect.bottom()),
    );
    let show_group_text = inner.width() >= ui_row(360.0);

    let mut row_ui = ui.new_child(
        UiBuilder::new()
            .id_salt("explorer_processes_toolbar")
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row_ui.spacing_mut().item_spacing.x = 4.0;

    // Quick filter chips: All / Active / Ports.
    for filter in ProcessQuickFilter::ALL {
        let active = view.process_quick_filter == filter;
        let tip = match filter {
            ProcessQuickFilter::All => "Show all workspace processes",
            ProcessQuickFilter::Active => "Show processes that use the processor",
            ProcessQuickFilter::Ports => "Show processes listening on TCP ports",
        };
        if tool_chip(&mut row_ui, p, None, filter.label(), active, tip).clicked() {
            view.process_quick_filter = if active && filter != ProcessQuickFilter::All {
                ProcessQuickFilter::All
            } else {
                filter
            };
            view.set_process_fold_mode(ProcessFoldMode::Smart);
            changed = true;
        }
    }

    // Right side: Collapse/Expand all, Grouping toggle, Sort dropdown.
    row_ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if has_expandable {
            let (icon, tip) = if any_open {
                (Icon::ListChevronsDownUp, "Collapse all")
            } else {
                (Icon::ListChevronsUpDown, "Expand all")
            };
            if IconButton::new(icon, tip).small().show(ui, p).clicked() {
                let next = if any_open {
                    ProcessFoldMode::AllCollapsed
                } else {
                    ProcessFoldMode::AllExpanded
                };
                view.set_process_fold_mode(next);
                changed = true;
            }
        }

        let by_agent = view.process_group_mode == ProcessGroupMode::ByAgent;
        let (group_icon, group_tip) = if by_agent {
            (Icon::Users, "Grouped by agent (switch to flat tree)")
        } else {
            (Icon::GitFork, "Flat process tree (switch to group by agent)")
        };
        let toggled_group = if show_group_text {
            tool_chip(ui, p, Some(group_icon), view.process_group_mode.label(), by_agent, group_tip).clicked()
        } else {
            IconButton::new(group_icon, group_tip)
                .small()
                .active(by_agent)
                .show(ui, p)
                .clicked()
        };
        if toggled_group {
            view.process_group_mode = if by_agent {
                ProcessGroupMode::Tree
            } else {
                ProcessGroupMode::ByAgent
            };
            view.set_process_fold_mode(ProcessFoldMode::Smart);
            changed = true;
        }

        let sort_max_w = (ui.available_width() - 32.0).clamp(ui_row(28.0), ui_row(58.0));
        let style = SelectStyle {
            tooltip: "Sort processes",
            max_text_width: sort_max_w,
            menu_width: ui_row(140.0),
            ..Default::default()
        };
        let mut picked_sort: Option<ProcessSort> = None;
        select(
            ui,
            p,
            "explorer_process_sort",
            view.process_sort.label(),
            style,
            |ui| {
                for option in ProcessSort::ALL {
                    let detail = match option {
                        ProcessSort::Cpu => "Highest first",
                        ProcessSort::Ram => "Largest first",
                        ProcessSort::Name => "A to Z",
                        ProcessSort::Ports => "Listening first",
                    };
                    if menu_row(
                        ui,
                        p,
                        MenuRow {
                            label: option.label(),
                            detail,
                            selected: view.process_sort == option,
                            ..Default::default()
                        },
                    )
                    .clicked()
                    {
                        picked_sort = Some(option);
                    }
                }
            },
        );
        if let Some(sort) = picked_sort {
            view.process_sort = sort;
            changed = true;
        }
    });

    hairline(ui, p);
    changed
}

fn row_matches_confirm(row: &WorkspaceProcessRow, target: &ProcessConfirmTarget) -> bool {
    match (&row.kind, target) {
        (WorkspaceProcessRowKind::Process { info, .. }, ProcessConfirmTarget::Process { pid, started }) => {
            info.pid == *pid && info.started == *started
        }
        (
            WorkspaceProcessRowKind::AgentGroup { .. }
            | WorkspaceProcessRowKind::CoalescedGroup { .. },
            ProcessConfirmTarget::Group { key },
        ) => row.key == *key,
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn show_workspace_row(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    row: &WorkspaceProcessRow,
    below: &[WorkspaceProcessRow],
    inspected: bool,
    confirming: Option<&ProcessConfirmTarget>,
    can_end: bool,
    cores: usize,
) -> Option<ProcessRowAction> {
    let row_h = match row.kind {
        WorkspaceProcessRowKind::AgentGroup { .. } => ui_row(AGENT_GROUP_ROW_HEIGHT),
        _ => ui_row(PROCESS_ROW_HEIGHT),
    };
    let size = Vec2::new(ui.available_width(), row_h);
    let (slot, _) = ui.allocate_exact_size(size, Sense::hover());
    if !ui.is_rect_visible(slot) {
        return None;
    }

    let rect = slot.shrink2(Vec2::new(MARGIN, 0.0));
    let id = ui.scope_id().with(&row.key);
    let resp = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let hovered = resp.has_focus() || pointer_in(ui, rect);
    let menu_open = has_open_menu(ui, &resp);
    let is_agent_group = matches!(row.kind, WorkspaceProcessRowKind::AgentGroup { .. });

    let r = corner_px(p, 6);
    let bottom = if inspected { 0 } else { r };
    let radius = CornerRadius { nw: r, ne: r, sw: bottom, se: bottom };
    if inspected {
        ui.painter().rect_filled(rect, radius, selected_fill(p));
    } else if is_agent_group {
        ui.painter().rect_filled(
            rect,
            radius,
            p.foreground.gamma_multiply(if p.dark { 0.035 } else { 0.03 }),
        );
    }
    paint_hover(ui, p, resp.id, rect, radius, (hovered || menu_open) && !inspected);
    paint_focus_ring(ui, p, rect, &resp);
    flow::opens(&resp);
    let (on_page, p) = (p, &p.in_row(inspected));

    let cy = rect.center().y;
    let vis_depth = row.depth.min(6);
    let chevron_x = rect.left() + PROCESS_FIRST_X + f32::from(vis_depth) * PROCESS_INDENT;
    if p.win2k {
        // The lines start at the box of a row, and lead to the next box or to a name.
        let mark = Rect::from_center_size(Pos2::new(chevron_x, cy), Vec2::splat(10.0));
        let to = Some(if row.open.is_some() { mark.left() } else { chevron_x + 8.0 });
        let lines = crate::win2k::lines_below(row.depth.into(), below.iter().map(|row| row.depth.into()));
        crate::win2k::paint_tree_lines(
            ui.painter(), mark, to, rect.y_range(), PROCESS_INDENT, vis_depth.into(), lines,
        );
    } else {
        for level in 0..vis_depth {
            let x = rect.left() + PROCESS_FIRST_X + f32::from(level) * PROCESS_INDENT;
            paint_vertical_rule(ui, x.floor(), rect.y_range(), p.tree_guide);
        }
    }

    let mut action = None;
    if let Some(open) = row.open {
        let chevron_rect = Rect::from_center_size(Pos2::new(chevron_x, cy), Vec2::splat(20.0));
        let chev_resp = ui
            .interact(chevron_rect, id.with("chev"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let tint = if hovered || chev_resp.hovered() {
            p.foreground
        } else {
            p.foreground_muted
        };
        paint_disclosure(ui, p, Pos2::new(chevron_x, cy), open, tint);
        let chev_name = row_accessible_title(row);
        chev_resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::DisclosureTriangle, ui.is_enabled(), open, chev_name)
        });
        if chev_resp.clicked() {
            action = Some(ProcessRowAction::ToggleCollapse(row.key.clone()));
        }
    }

    let left = chevron_x + 12.0;
    let mut right = rect.right() - if can_end { 30.0 } else { 8.0 };

    // Two-step confirmation bar (with built-in double-click guard via `confirm_removal`).
    let asked = can_end && confirming.is_some_and(|c| row_matches_confirm(row, c));
    let mut pointer_in_confirm = false;
    if asked {
        let (confirm_label, targets, toast_label) = confirm_details_for_row(row);
        let confirm_area = Rect::from_min_max(
            Pos2::new(left, rect.top()),
            Pos2::new(rect.right() - 4.0, rect.bottom()),
        );
        let mut confirm_ui = ui.new_child(
            UiBuilder::new()
                .id_salt(id.with("confirm_bar"))
                .max_rect(confirm_area)
                .layout(Layout::right_to_left(Align::Center)),
        );
        let answer = confirm_removal(&mut confirm_ui, p, &confirm_label);
        let used = confirm_ui.min_rect();
        pointer_in_confirm = ui.rect_contains_pointer(used);
        right = (used.left() - 8.0).max(left);
        match answer {
            Some(true) => {
                action = Some(ProcessRowAction::EndTargets {
                    targets,
                    label: toast_label,
                });
            }
            Some(false) => {
                action = Some(ProcessRowAction::CancelConfirm);
            }
            None => {}
        }
    } else if can_end && hovered {
        let (tip, confirm_target) = end_trigger_for_row(row);
        let center = Pos2::new(rect.right() - 16.0, cy);
        let btn = IconButton::new(Icon::X, &tip).small().danger().tooltip_palette(on_page);
        if btn.show_at(ui, p, center, id.with("end")).clicked() {
            action = Some(ProcessRowAction::AskConfirm(confirm_target));
        }
    }

    // Metrics: shown when not in confirmation state.
    let collapsed = row.open == Some(false);
    let (shown_cpu, shown_mem, shown_ports): (f32, u64, &[u16]) = match &row.kind {
        WorkspaceProcessRowKind::Process { info, .. } if !collapsed => {
            (info.cpu, info.memory, info.listening_ports.as_slice())
        }
        _ => (row.total_cpu, row.total_memory, row.listening_ports.as_slice()),
    };

    if !asked {
        let font = ui_font(Weight::Regular, 12.0);
        let mut figure = |widest: &str, text: String, color: Color32| {
            let column = cached_no_wrap_galley(ui.painter(), widest, font.clone(), color)
                .size()
                .x;
            let text_w = cached_no_wrap_galley(ui.painter(), &text, font.clone(), color)
                .size()
                .x;
            let used_w = text_w.max(column);
            if right - used_w - 6.0 > left + 64.0 {
                let at = Pos2::new(right, cy);
                paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, text, font.clone(), color);
                right -= used_w.ceil() + 8.0;
            }
        };
        figure("888 MB", format_memory(shown_mem), p.foreground_muted);
        let idle = shown_cpu < 0.5;
        let color = match cpu_tone(shown_cpu, cores) {
            Some(tone) => tone.color(p),
            None if idle => p.foreground_extra_muted,
            None => p.foreground,
        };
        figure("888%", format_cpu(shown_cpu), color);
    }

    let summary_ports = !matches!(row.kind, WorkspaceProcessRowKind::Process { .. });
    let mut pointer_in_ports = false;
    if !asked && right - left >= 104.0 {
        let label = match &row.kind {
            WorkspaceProcessRowKind::Process { info, .. } => Some(info.name.as_str()),
            _ => None,
        };
        let mut port_action = None;
        let (used, hit) = paint_row_ports(
            ui,
            p,
            state,
            id.with("ports"),
            shown_ports,
            label,
            summary_ports,
            left + 56.0..=right,
            cy,
            &mut port_action,
        );
        right -= used;
        pointer_in_ports = hit;
        if let Some(pa) = port_action {
            action = Some(ProcessRowAction::Port(pa));
        }
    }

    // Paint row content according to kind.
    match &row.kind {
        WorkspaceProcessRowKind::AgentGroup {
            agent_id,
            title,
            process_count,
            ..
        } => {
            let icon_at = Pos2::new(left + 6.0, cy);
            let mut text_x = left + 18.0;
            let status_desc = if let Some(aid) = agent_id.as_deref()
                && state.agents.contains_key(aid)
            {
                let status = state.agent_status(aid);
                paint_status_indicator(ui.painter(), icon_at, status, p, state.anim_time());
                Some(agent_status_text(status))
            } else {
                paint_icon(ui, Icon::Archive, icon_at, 14.0, p.foreground_muted);
                None
            };
            let badge_text = process_count.to_string();
            let badge_w = measure_count_pill(ui, p, &badge_text);
            let title_room = (right - text_x - badge_w - 6.0).max(0.0);
            let title_w = paint_truncated_text(
                ui.painter(),
                text_x,
                cy,
                title_room,
                title,
                ui_font(Weight::Medium, 12.5),
                p.foreground,
            );
            text_x += title_w + 6.0;
            if text_x + badge_w <= right {
                paint_count_pill(ui, p, text_x, cy, &badge_text, false);
            }
            if action.is_none() && resp.clicked() && !pointer_in_confirm && !pointer_in_ports {
                action = Some(ProcessRowAction::ToggleCollapse(row.key.clone()));
            }
            resp.widget_info(|| {
                let spoken = match status_desc {
                    Some(st) => format!(
                        "{title}, {st}, {}, {} CPU, {}",
                        plural(*process_count, "process"),
                        format_cpu(shown_cpu),
                        format_memory(shown_mem)
                    ),
                    None => format!(
                        "{title}, {}, {} CPU, {}",
                        plural(*process_count, "process"),
                        format_cpu(shown_cpu),
                        format_memory(shown_mem)
                    ),
                };
                egui::WidgetInfo::selected(
                    egui::Role::DisclosureTriangle,
                    ui.is_enabled(),
                    row.open == Some(true),
                    spoken,
                )
            });
            paint_agent_context_menu(on_page, &resp, row, can_end, &mut action);
            let mut tip = vec![(title.clone(), true)];
            let mut meta = plural(*process_count, "process");
            if let Some(st) = status_desc {
                meta = format!("{st} \u{b7} {meta}");
            }
            tip.push((meta, false));
            if !shown_ports.is_empty() {
                tip.push((format_ports_tooltip(shown_ports), false));
            }
            lines_tooltip(resp, on_page, &tip);
        }
        WorkspaceProcessRowKind::CoalescedGroup {
            label,
            raw_command,
            instance_count,
            total_processes,
            pids,
            ..
        } => {
            let count_text = format!("\u{d7}{instance_count}");
            let pill_w = measure_count_pill(ui, p, &count_text);
            let primary_room = (right - left - pill_w - 6.0).max(0.0);
            let name_w = paint_truncated_text(
                ui.painter(),
                left,
                cy,
                primary_room,
                &label.primary,
                ui_font(Weight::Medium, 12.5),
                p.foreground,
            );
            let mut x = left + name_w + 6.0;
            if x + pill_w <= right {
                paint_count_pill(ui, p, x, cy, &count_text, true);
                x += pill_w + 6.0;
            }
            if !label.detail.is_empty() && right - x >= 24.0 {
                paint_truncated_text(
                    ui.painter(),
                    x,
                    cy,
                    right - x,
                    &label.detail,
                    ui_mono(11.5),
                    p.foreground_extra_muted,
                );
            }
            if action.is_none() && resp.clicked() && !pointer_in_confirm && !pointer_in_ports {
                action = Some(ProcessRowAction::ToggleCollapse(row.key.clone()));
            }
            resp.widget_info(|| {
                let spoken = format!(
                    "{}, {} instances, {} CPU, {}",
                    label.primary,
                    instance_count,
                    format_cpu(shown_cpu),
                    format_memory(shown_mem),
                );
                egui::WidgetInfo::selected(
                    egui::Role::DisclosureTriangle,
                    ui.is_enabled(),
                    row.open == Some(true),
                    spoken,
                )
            });
            paint_coalesced_context_menu(on_page, &resp, row, can_end, &mut action);
            let mut tip = vec![(raw_command.clone(), true)];
            let sub = if *total_processes > *instance_count {
                format!(
                    "{instance_count} identical instances ({} total)",
                    plural(*total_processes, "process")
                )
            } else {
                format!("{instance_count} identical instances")
            };
            tip.push((sub, false));
            if !pids.is_empty() {
                let preview: Vec<String> = pids.iter().take(6).map(u32::to_string).collect();
                let suffix = if pids.len() > 6 {
                    format!(" +{}", pids.len() - 6)
                } else {
                    String::new()
                };
                tip.push((format!("PIDs: {}{suffix}", preview.join(", ")), false));
            }
            if !shown_ports.is_empty() {
                tip.push((format_ports_tooltip(shown_ports), false));
            }
            lines_tooltip(resp, on_page, &tip);
        }
        WorkspaceProcessRowKind::Process {
            info,
            label,
            descendant_count,
            ..
        } => {
            let mut x = left;
            let count_badge = (collapsed && *descendant_count > 0)
                .then(|| format!("+{descendant_count}"));
            let badge_w = count_badge
                .as_deref()
                .map_or(0.0, |t| measure_count_pill(ui, p, t) + 6.0);
            let name_room = (right - x - badge_w).max(0.0);
            let name_w = paint_truncated_text(
                ui.painter(),
                x,
                cy,
                name_room,
                &label.primary,
                ui_font(Weight::Regular, 13.0),
                p.foreground,
            );
            x += name_w + 6.0;
            if let Some(ref badge) = count_badge {
                let pw = measure_count_pill(ui, p, badge);
                if x + pw <= right {
                    paint_count_pill(ui, p, x, cy, badge, false);
                    x += pw + 6.0;
                }
            }
            if !label.detail.is_empty() && right - x >= 20.0 {
                paint_truncated_text(
                    ui.painter(),
                    x,
                    cy,
                    right - x,
                    &label.detail,
                    ui_mono(11.5),
                    p.foreground_extra_muted,
                );
            }
            if action.is_none() && resp.clicked() && !pointer_in_confirm && !pointer_in_ports {
                action = Some(ProcessRowAction::ToggleInspect(row.key.clone()));
            }
            resp.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::Button,
                    ui.is_enabled(),
                    inspected,
                    format!(
                        "{}, PID {}, {} CPU, {}",
                        label.primary,
                        info.pid,
                        format_cpu(shown_cpu),
                        format_memory(shown_mem)
                    ),
                )
            });
            paint_process_context_menu(on_page, &resp, row, inspected, shown_ports, can_end, &mut action);
            if !inspected {
                let tip = process_hover_tooltip(state, info, shown_ports);
                lines_tooltip(resp, on_page, &tip);
            }
        }
    }

    action
}

fn row_accessible_title(row: &WorkspaceProcessRow) -> &str {
    match &row.kind {
        WorkspaceProcessRowKind::AgentGroup { title, .. } => title,
        WorkspaceProcessRowKind::CoalescedGroup { label, .. }
        | WorkspaceProcessRowKind::Process { label, .. } => &label.primary,
    }
}

fn end_trigger_for_row(row: &WorkspaceProcessRow) -> (String, ProcessConfirmTarget) {
    match &row.kind {
        WorkspaceProcessRowKind::AgentGroup {
            title,
            process_count,
            ..
        } => (
            format!("End all {} of {title}", plural(*process_count, "process")),
            ProcessConfirmTarget::Group {
                key: row.key.clone(),
            },
        ),
        WorkspaceProcessRowKind::CoalescedGroup {
            label,
            instance_count,
            ..
        } => (
            format!("End all {instance_count} {} instances", label.primary),
            ProcessConfirmTarget::Group {
                key: row.key.clone(),
            },
        ),
        WorkspaceProcessRowKind::Process {
            info, has_children, ..
        } => (
            if *has_children {
                "End this process and everything under it".to_owned()
            } else {
                "End this process".to_owned()
            },
            ProcessConfirmTarget::Process {
                pid: info.pid,
                started: info.started,
            },
        ),
    }
}

fn confirm_details_for_row(row: &WorkspaceProcessRow) -> (String, Vec<(u32, u64)>, String) {
    match &row.kind {
        WorkspaceProcessRowKind::AgentGroup {
            title,
            process_count,
            root_targets,
            ..
        } => (
            format!("End all {process_count}"),
            root_targets.clone(),
            title.clone(),
        ),
        WorkspaceProcessRowKind::CoalescedGroup {
            label,
            instance_count,
            root_targets,
            ..
        } => (
            format!("End all {instance_count}"),
            root_targets.clone(),
            label.primary.clone(),
        ),
        WorkspaceProcessRowKind::Process {
            info, has_children, ..
        } => (
            if *has_children {
                "End tree".to_owned()
            } else {
                "End".to_owned()
            },
            vec![(info.pid, info.started)],
            info.name.clone(),
        ),
    }
}

fn measure_count_pill(ui: &Ui, p: &Palette, text: &str) -> f32 {
    let galley = cached_no_wrap_galley(
        ui.painter(),
        text,
        ui_font(Weight::Medium, 10.5),
        p.foreground_muted,
    );
    (galley.size().x + 10.0).ceil()
}

fn paint_count_pill(ui: &Ui, p: &Palette, left: f32, cy: f32, text: &str, emphasized: bool) {
    let (fill, color) = if emphasized {
        let fill = p.accent_tint(if p.dark { 0.22 } else { 0.14 });
        let color = p.status_text(p.accent_text(), p.surface_sidebar.blend(fill));
        (fill, color)
    } else {
        (neutral_fill(p), p.foreground_muted)
    };
    let galley = cached_no_wrap_galley(ui.painter(), text, ui_font(Weight::Medium, 10.5), color);
    let width = (galley.size().x + 10.0).ceil();
    let pill_h = ui_row(16.0);
    let top = (cy - pill_h * 0.5).round_to_pixels(ui.pixels_per_point());
    let pill = Rect::from_min_size(Pos2::new(left, top), Vec2::new(width, pill_h));
    ui.painter()
        .rect_filled(pill, CornerRadius::same(corner_px(p, 4)), fill);
    let at = Pos2::new(
        (pill.center().x - galley.size().x * 0.5).round(),
        row_galley_top(ui.painter(), pill.center().y, &galley),
    );
    ui.painter().galley(at, galley, color);
}

#[allow(clippy::too_many_arguments)]
fn paint_row_ports(
    ui: &Ui,
    p: &Palette,
    state: &AppState,
    id_salt: Id,
    ports: &[u16],
    process_label: Option<&str>,
    summarize_many: bool,
    room: std::ops::RangeInclusive<f32>,
    cy: f32,
    action: &mut Option<PortPillAction>,
) -> (f32, bool) {
    if ports.is_empty() {
        return (0.0, false);
    }
    if summarize_many && ports.len() >= 3 {
        let text = plural(ports.len(), "port");
        let fill = Tone::Info.badge_fill(p);
        let color = p.status_text(Tone::Info.color(p), p.surface_sidebar.blend(fill));
        let galley = truncated_galley(ui.painter(), &text, ui_mono(10.5), color, 88.0);
        let width = (galley.size().x + 10.0).ceil();
        let left = room.end() - width;
        if left - 8.0 <= *room.start() {
            return (0.0, false);
        }
        let pill_h = ui_row(16.0);
        let top = (cy - pill_h * 0.5).round_to_pixels(ui.pixels_per_point());
        let pill = Rect::from_min_size(Pos2::new(left, top), Vec2::new(width, pill_h));
        ui.painter()
            .rect_filled(pill, CornerRadius::same(corner_px(p, 4)), fill);
        let at = Pos2::new(
            (pill.center().x - galley.size().x * 0.5).round(),
            row_galley_top(ui.painter(), pill.center().y, &galley),
        );
        ui.painter().galley(at, galley, color);
        return (width + 8.0, false);
    }
    paint_interactive_ports(ui, p, state, id_salt, ports, process_label, room, cy, action)
}

fn format_ports_tooltip(ports: &[u16]) -> String {
    let preview: Vec<String> = ports.iter().take(8).map(|p| format!(":{p}")).collect();
    let suffix = if ports.len() > 8 {
        format!(" +{} more", ports.len() - 8)
    } else {
        String::new()
    };
    format!("Listening: {}{suffix}", preview.join(", "))
}

fn process_hover_tooltip(
    state: &AppState,
    info: &ProcessInfo,
    shown_ports: &[u16],
) -> Vec<(String, bool)> {
    let mut tip = vec![(command_line(info), true)];
    let mut meta = format!("PID {} \u{b7} PPID {}", info.pid, info.parent);
    if let Some(uptime) = format_uptime(info.started_at) {
        meta.push_str(&format!(" \u{b7} up {uptime}"));
    }
    if let Some(agent) = process_agent_label(state, &info.owner) {
        meta.push_str(&format!(" \u{b7} {agent}"));
    }
    tip.push((meta, false));
    if let Some(cwd) = info.live_cwd.as_deref().filter(|s| !s.is_empty()) {
        tip.push((format!("cwd {}", home_relative(Path::new(cwd))), false));
    }
    if !shown_ports.is_empty() {
        tip.push((format_ports_tooltip(shown_ports), false));
    }
    tip
}

fn paint_agent_context_menu(
    p: &Palette,
    resp: &egui::Response,
    row: &WorkspaceProcessRow,
    can_end: bool,
    action: &mut Option<ProcessRowAction>,
) {
    let WorkspaceProcessRowKind::AgentGroup {
        agent_id,
        process_count,
        ..
    } = &row.kind
    else {
        return;
    };
    let is_open = row.open == Some(true);
    let ports = &row.listening_ports;
    context_menu(resp, |ui| {
        if menu_row(
            ui,
            p,
            MenuRow {
                icon: Some(if is_open { Icon::ChevronRight } else { Icon::ChevronDown }),
                label: if is_open { "Collapse" } else { "Expand" },
                ..Default::default()
            },
        )
        .clicked()
        {
            *action = Some(ProcessRowAction::ToggleCollapse(row.key.clone()));
            ui.close();
        }
        if let Some(id) = agent_id {
            if menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(Icon::ArrowRight),
                    label: "Jump to agent",
                    ..Default::default()
                },
            )
            .clicked()
            {
                *action = Some(ProcessRowAction::JumpToAgent(id.clone()));
                ui.close();
            }
        }
        if !ports.is_empty() {
            let ports_str = ports
                .iter()
                .map(|port| format!(":{port}"))
                .collect::<Vec<_>>()
                .join(", ");
            if menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(Icon::Copy),
                    label: "Copy ports",
                    ..Default::default()
                },
            )
            .clicked()
            {
                *action = Some(ProcessRowAction::CopyToast(
                    ports_str,
                    "Copied listening ports".to_owned(),
                ));
                ui.close();
            }
        }
        if can_end {
            menu_separator(ui, p);
            let end_label = format!("End all {process_count}");
            if menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(Icon::X),
                    label: &end_label,
                    danger: true,
                    ..Default::default()
                },
            )
            .clicked()
            {
                *action = Some(ProcessRowAction::AskConfirm(ProcessConfirmTarget::Group {
                    key: row.key.clone(),
                }));
                ui.close();
            }
        }
    });
}

fn paint_coalesced_context_menu(
    p: &Palette,
    resp: &egui::Response,
    row: &WorkspaceProcessRow,
    can_end: bool,
    action: &mut Option<ProcessRowAction>,
) {
    let WorkspaceProcessRowKind::CoalescedGroup {
        raw_command,
        instance_count,
        agent_id,
        pids,
        ..
    } = &row.kind
    else {
        return;
    };
    let is_open = row.open == Some(true);
    let ports = &row.listening_ports;
    context_menu(resp, |ui| {
        if menu_row(
            ui,
            p,
            MenuRow {
                icon: Some(if is_open { Icon::ChevronRight } else { Icon::ChevronDown }),
                label: if is_open { "Collapse" } else { "Expand" },
                ..Default::default()
            },
        )
        .clicked()
        {
            *action = Some(ProcessRowAction::ToggleCollapse(row.key.clone()));
            ui.close();
        }
        if let Some(id) = agent_id {
            if menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(Icon::ArrowRight),
                    label: "Jump to agent",
                    ..Default::default()
                },
            )
            .clicked()
            {
                *action = Some(ProcessRowAction::JumpToAgent(id.clone()));
                ui.close();
            }
        }
        menu_separator(ui, p);
        if menu_row(
            ui,
            p,
            MenuRow {
                icon: Some(Icon::Copy),
                label: "Copy command",
                ..Default::default()
            },
        )
        .clicked()
        {
            *action = Some(ProcessRowAction::CopyToast(
                raw_command.clone(),
                "Copied command line".to_owned(),
            ));
            ui.close();
        }
        if menu_row(
            ui,
            p,
            MenuRow {
                icon: Some(Icon::Copy),
                label: "Copy PIDs",
                ..Default::default()
            },
        )
        .clicked()
        {
            let text = pids
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(" ");
            *action = Some(ProcessRowAction::CopyToast(
                text,
                format!("Copied {} PIDs", pids.len()),
            ));
            ui.close();
        }
        if !ports.is_empty() {
            let ports_str = ports
                .iter()
                .map(|port| format!(":{port}"))
                .collect::<Vec<_>>()
                .join(", ");
            if menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(Icon::Copy),
                    label: "Copy ports",
                    ..Default::default()
                },
            )
            .clicked()
            {
                *action = Some(ProcessRowAction::CopyToast(
                    ports_str,
                    "Copied listening ports".to_owned(),
                ));
                ui.close();
            }
        }
        if can_end {
            menu_separator(ui, p);
            let end_label = format!("End group ({instance_count})");
            if menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(Icon::X),
                    label: &end_label,
                    danger: true,
                    ..Default::default()
                },
            )
            .clicked()
            {
                *action = Some(ProcessRowAction::AskConfirm(ProcessConfirmTarget::Group {
                    key: row.key.clone(),
                }));
                ui.close();
            }
        }
    });
}

fn paint_process_context_menu(
    p: &Palette,
    resp: &egui::Response,
    row: &WorkspaceProcessRow,
    inspected: bool,
    shown_ports: &[u16],
    can_end: bool,
    action: &mut Option<ProcessRowAction>,
) {
    let WorkspaceProcessRowKind::Process {
        info,
        agent_id,
        has_children,
        ..
    } = &row.kind
    else {
        return;
    };
    let full_cmd = command_line(info);
    context_menu(resp, |ui| {
        if menu_row(
            ui,
            p,
            MenuRow {
                icon: Some(Icon::Info),
                label: if inspected { "Hide details" } else { "Inspect" },
                ..Default::default()
            },
        )
        .clicked()
        {
            *action = Some(ProcessRowAction::ToggleInspect(row.key.clone()));
            ui.close();
        }
        if let Some(id) = agent_id {
            if menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(Icon::ArrowRight),
                    label: "Jump to agent",
                    ..Default::default()
                },
            )
            .clicked()
            {
                *action = Some(ProcessRowAction::JumpToAgent(id.clone()));
                ui.close();
            }
        }
        menu_separator(ui, p);
        if menu_row(
            ui,
            p,
            MenuRow {
                icon: Some(Icon::Copy),
                label: "Copy PID",
                ..Default::default()
            },
        )
        .clicked()
        {
            *action = Some(ProcessRowAction::CopyToast(
                info.pid.to_string(),
                format!("Copied PID {}", info.pid),
            ));
            ui.close();
        }
        if menu_row(
            ui,
            p,
            MenuRow {
                icon: Some(Icon::Copy),
                label: "Copy command",
                ..Default::default()
            },
        )
        .clicked()
        {
            *action = Some(ProcessRowAction::CopyToast(
                full_cmd.clone(),
                "Copied command line".to_owned(),
            ));
            ui.close();
        }
        if !shown_ports.is_empty() {
            let ports_str = shown_ports
                .iter()
                .map(|port| format!(":{port}"))
                .collect::<Vec<_>>()
                .join(", ");
            if menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(Icon::Copy),
                    label: "Copy ports",
                    ..Default::default()
                },
            )
            .clicked()
            {
                *action = Some(ProcessRowAction::CopyToast(
                    ports_str,
                    "Copied listening ports".to_owned(),
                ));
                ui.close();
            }
        }
        if can_end {
            menu_separator(ui, p);
            if menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(Icon::X),
                    label: if *has_children { "End tree" } else { "End process" },
                    danger: true,
                    ..Default::default()
                },
            )
            .clicked()
            {
                *action = Some(ProcessRowAction::AskConfirm(ProcessConfirmTarget::Process {
                    pid: info.pid,
                    started: info.started,
                }));
                ui.close();
            }
        }
    });
}

/// Inline process inspector drawer rendered underneath an inspected process row.
fn show_inspected_process(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    info: &ProcessInfo,
) {
    let slot = ui.available_rect_before_wrap();
    let room = slot.shrink2(Vec2::new(MARGIN, 0.0));
    let inset = PROCESS_FIRST_X + 12.0;
    let r = corner_px(p, 6);
    let radius = CornerRadius { nw: 0, ne: 0, sw: r, se: r };
    let agent = process_agent_label(state, &info.owner);
    let mut column = ui.new_child(UiBuilder::new().id_salt("details").max_rect(room));
    let rect = show_process_details_with_parent(&mut column, p, info, agent, inset, radius);
    ui.advance_cursor_after_rect(rect.with_max_x(slot.right()));
    ui.add_space(4.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processes::{DiskUse, NetUse};
    use crate::state::{AgentEntry, ConnectionState, ExplorerTab};
    use crate::ui::explorer::show_right_explorer;

    fn test_agent(id: &str, ws: Option<&str>, cwd: &str, title: &str) -> AgentEntry {
        let snap: crate::protocol::AgentSnapshot = serde_json::from_value(serde_json::json!({
            "id": id,
            "cwd": cwd,
            "provider": "claude",
            "title": title,
            "workspaceId": ws,
        }))
        .unwrap();
        AgentEntry::from_snapshot(snap, None)
    }

    fn test_proc(
        pid: u32,
        parent: u32,
        name: &str,
        args: &str,
        owner: Owner,
        cpu: f32,
        memory: u64,
        ports: Vec<u16>,
    ) -> ProcessInfo {
        ProcessInfo {
            live_cwd: Some("/repo".into()),
            pid,
            parent,
            started: 100 + u64::from(pid),
            started_at: 1_700_000_000,
            name: name.into(),
            args: args.into(),
            owner,
            cpu,
            memory,
            disk: DiskUse::default(),
            net: NetUse::default(),
            gpu: 0.0,
            vram: 0,
            listening_ports: ports,
            active_connections: Vec::new(),
            open_scratch_paths: Vec::new(),
            threads: 4,
            open_fds: 12,
        }
    }

    fn test_state() -> AppState {
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
            .unwrap_or_default()
            .trim()
            .to_owned();
        state.connection = ConnectionState::Connected(
            serde_json::from_value(serde_json::json!({ "hostname": host })).unwrap(),
        );
        let ws = serde_json::json!({ "id": "ws-1", "workspaceDirectory": "/repo" });
        state
            .workspaces
            .insert("ws-1".into(), serde_json::from_value(ws).unwrap());
        state.selected_workspace_id = Some("ws-1".into());
        state.processes.snapshot.cores = 8;
        state
    }

    #[test]
    fn the_tab_says_why_it_shows_no_processes() {
        let ctx = egui::Context::default();
        let mut state = test_state();
        state.show_right_explorer = true;
        state.explorer.active_tab = ExplorerTab::Processes;
        state.remote_resources.unsupported = Some("not on this daemon".into());
        let mut shows = |connection: ConnectionState, wanted: &str| {
            state.connection = connection;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| show_right_explorer(ui, &mut state));
            out.textures_delta.clear();
            out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == wanted))
        };
        let elsewhere = serde_json::from_value(serde_json::json!({ "hostname": "elsewhere" })).unwrap();
        assert!(shows(ConnectionState::Connected(elsewhere), "Processes not available"));
        let standard = serde_json::from_value(serde_json::json!({
            "hostname": "elsewhere", "features": { "networkTunnel": true }
        })).unwrap();
        assert!(shows(ConnectionState::Connected(standard), "Forward a port"));
        assert!(shows(ConnectionState::Disconnected("gone".into()), "Not connected"));
        assert!(shows(ConnectionState::Connecting(String::new()), "Loading processes"));
    }

    #[test]
    fn plural_formats_process_and_other_nouns_correctly() {
        assert_eq!(plural(0, "process"), "0 processes");
        assert_eq!(plural(1, "process"), "1 process");
        assert_eq!(plural(292, "process"), "292 processes");
        assert_eq!(plural(1, "port"), "1 port");
        assert_eq!(plural(15, "port"), "15 ports");
        assert_eq!(plural(1, "agent"), "1 agent");
        assert_eq!(plural(4, "agent"), "4 agents");
    }

    #[test]
    fn format_process_label_denoises_shell_wrappers_launchers_and_providers() {
        let zsh_wrapped = format_process_label(
            "zsh",
            "-c source /home/maci/.claude-config/shell-snapshots/snapshot-zsh-1.sh && eval 'cargo test --locked'",
        );
        assert_eq!(zsh_wrapped.primary, "cargo");
        assert_eq!(zsh_wrapped.detail, "test --locked");

        let bash_wrapped = format_process_label(
            "bash",
            "-lc \"cd /home/maci/Projects/app && export RUST_LOG=info && bun run dev\"",
        );
        assert_eq!(bash_wrapped.primary, "bun");
        assert_eq!(bash_wrapped.detail, "run dev");

        let timeout_wrapped = format_process_label("timeout", "-k 5s 120 cargo build --locked");
        assert_eq!(timeout_wrapped.primary, "cargo");
        assert_eq!(timeout_wrapped.detail, "build --locked");

        let env_wrapped = format_process_label("env", "NODE_ENV=test node /home/maci/app/server.mjs --port 3000");
        assert_eq!(env_wrapped.primary, "node");
        assert_eq!(env_wrapped.detail, "app/server.mjs --port 3000");

        let claude_stream = format_process_label(
            "claude",
            "--output-format stream-json --verbose --input-format stream-json --model opus",
        );
        assert_eq!(claude_stream.primary, "claude");
        assert_eq!(claude_stream.detail, "--model opus");

        let claude_plain = format_process_label(
            "claude",
            "--output-format stream-json --verbose --input-format stream-json",
        );
        assert_eq!(claude_plain.primary, "claude");
        assert_eq!(claude_plain.detail, "stream-json");

        let opencode = format_process_label("opencode", "serve --hostname 127.0.0.1 --port 0");
        assert_eq!(opencode.primary, "opencode serve");
        assert_eq!(opencode.detail, "127.0.0.1:0");

        let mcp = format_process_label(
            "node",
            "/home/maci/.npm/_npx/deadbeef/node_modules/.bin/mcp-server-github --stdio",
        );
        assert_eq!(mcp.primary, "mcp-server-github");
        assert_eq!(mcp.detail, "--stdio");

        let plain_shell = format_process_label("zsh", "-c source /home/maci/.claude-config/env.sh");
        assert_eq!(plain_shell.primary, "zsh");
        assert_eq!(plain_shell.detail, "source ~/.claude-config/env.sh");
    }

    #[test]
    fn agent_grouping_rolls_up_totals_and_isolates_detached_processes() {
        let mut state = test_state();
        state
            .agents
            .insert("a1".into(), test_agent("a1", Some("ws-1"), "/repo", "Builder"));
        state
            .agents
            .insert("a2".into(), test_agent("a2", Some("ws-1"), "/repo", "Reviewer"));
        state.selected_agent_id = Some("a1".into());

        let o1 = Owner::Agent { id: "a1".into(), cwd: Some("/repo".into()), workspace: Some("ws-1".into()) };
        let o2 = Owner::Agent { id: "a2".into(), cwd: Some("/repo".into()), workspace: Some("ws-1".into()) };
        let o_old = Owner::Agent { id: "archived-99".into(), cwd: Some("/repo".into()), workspace: Some("ws-1".into()) };

        state.processes.snapshot.processes = vec![
            test_proc(10, 1, "paseo-bun", "daemon", Owner::Paseo, 0.5, 50_000_000, vec![]),
            test_proc(20, 10, "claude", "", o1.clone(), 2.0, 100_000_000, vec![]),
            test_proc(21, 20, "cargo", "build", o1.clone(), 20.0, 200_000_000, vec![]),
            test_proc(22, 21, "rustc", "--crate-name hexu-ui", o1, 60.0, 500_000_000, vec![]),
            test_proc(30, 10, "claude", "", o2.clone(), 1.0, 100_000_000, vec![]),
            test_proc(31, 30, "vite", "--port 5173", o2, 5.0, 120_000_000, vec![5173]),
            test_proc(40, 1, "node", "orphan.js", o_old, 1.0, 80_000_000, vec![3000]),
        ];

        let spawned = state.workspace_spawned_processes();
        let built = build_workspace_process_list(
            &state,
            &spawned,
            "",
            ProcessQuickFilter::All,
            ProcessSort::Cpu,
            ProcessGroupMode::ByAgent,
            ProcessFoldMode::AllCollapsed,
            &BTreeSet::new(),
        );
        assert_eq!(built.total_spawned, 4);
        assert_eq!(built.rows.len(), 3);

        // Highest CPU first: Builder (80% CPU, 700 MB, 2 procs), Reviewer (5%, 120 MB, 1 proc), Other / Detached (1%, 80 MB, 1 proc).
        match &built.rows[0].kind {
            WorkspaceProcessRowKind::AgentGroup { agent_id, title, process_count, .. } => {
                assert_eq!(agent_id.as_deref(), Some("a1"));
                assert_eq!(title, "Builder");
                assert_eq!(*process_count, 2);
            }
            other => panic!("expected AgentGroup, got {other:?}"),
        }
        assert!((built.rows[0].total_cpu - 80.0).abs() < 0.01);
        assert_eq!(built.rows[0].total_memory, 700_000_000);

        match &built.rows[1].kind {
            WorkspaceProcessRowKind::AgentGroup { agent_id, title, process_count, .. } => {
                assert_eq!(agent_id.as_deref(), Some("a2"));
                assert_eq!(title, "Reviewer");
                assert_eq!(*process_count, 1);
            }
            other => panic!("expected AgentGroup, got {other:?}"),
        }
        assert_eq!(built.rows[1].listening_ports, vec![5173]);

        match &built.rows[2].kind {
            WorkspaceProcessRowKind::AgentGroup { agent_id, title, process_count, .. } => {
                assert!(agent_id.is_none());
                assert_eq!(title, "Other / Detached");
                assert_eq!(*process_count, 1);
            }
            other => panic!("expected detached AgentGroup, got {other:?}"),
        }
        assert_eq!(built.rows[2].listening_ports, vec![3000]);
    }

    #[test]
    fn coalesces_identical_opencode_siblings_and_expands_to_individuals() {
        let mut state = test_state();
        state
            .agents
            .insert("a1".into(), test_agent("a1", Some("ws-1"), "/repo", "Worker"));
        state.selected_agent_id = Some("a1".into());
        let o1 = Owner::Agent { id: "a1".into(), cwd: Some("/repo".into()), workspace: Some("ws-1".into()) };

        let mut procs = vec![
            test_proc(10, 1, "paseo-bun", "daemon", Owner::Paseo, 0.0, 10_000_000, vec![]),
            test_proc(20, 10, "claude", "", o1.clone(), 0.0, 10_000_000, vec![]),
        ];
        for i in 0..15u32 {
            procs.push(test_proc(
                100 + i,
                20,
                "opencode",
                "serve --hostname 127.0.0.1 --port 0",
                o1.clone(),
                1.0,
                300_000_000,
                vec![41000 + i as u16],
            ));
        }
        state.processes.snapshot.processes = procs;
        let spawned = state.workspace_spawned_processes();

        // Smart mode with 1 agent and 1 coalesced top-level item: agent is open, coalesced group is collapsed.
        let collapsed = build_workspace_process_list(
            &state,
            &spawned,
            "",
            ProcessQuickFilter::All,
            ProcessSort::Ram,
            ProcessGroupMode::ByAgent,
            ProcessFoldMode::Smart,
            &BTreeSet::new(),
        );
        assert_eq!(collapsed.total_spawned, 15);
        assert_eq!(collapsed.rows.len(), 2, "agent header + 1 coalesced group row");
        let group_row = &collapsed.rows[1];
        assert_eq!(group_row.open, Some(false));
        assert!((group_row.total_cpu - 15.0).abs() < 0.01);
        assert_eq!(group_row.total_memory, 15 * 300_000_000);
        assert_eq!(group_row.listening_ports.len(), 15);
        let group_key = group_row.key.clone();
        match &group_row.kind {
            WorkspaceProcessRowKind::CoalescedGroup {
                label,
                instance_count,
                root_targets,
                pids,
                ..
            } => {
                assert_eq!(label.primary, "opencode serve");
                assert_eq!(*instance_count, 15);
                assert_eq!(root_targets.len(), 15);
                assert_eq!(pids.len(), 15);
            }
            other => panic!("expected CoalescedGroup, got {other:?}"),
        }

        // Expanding the coalesced group reveals all 15 individual rows underneath.
        let mut toggled = BTreeSet::new();
        toggled.insert(group_key);
        let expanded = build_workspace_process_list(
            &state,
            &spawned,
            "",
            ProcessQuickFilter::All,
            ProcessSort::Ram,
            ProcessGroupMode::ByAgent,
            ProcessFoldMode::Smart,
            &toggled,
        );
        assert_eq!(expanded.rows.len(), 17, "agent header + coalesced row + 15 individual rows");
        assert_eq!(expanded.rows[1].open, Some(true));
        for row in &expanded.rows[2..] {
            assert_eq!(row.depth, 2);
            assert!(matches!(row.kind, WorkspaceProcessRowKind::Process { .. }));
        }
    }

    #[test]
    fn quick_filters_sorting_collapse_expand_and_search_auto_expansion_work() {
        let mut state = test_state();
        for idx in 1..=3 {
            state.agents.insert(
                format!("a{idx}"),
                test_agent(&format!("a{idx}"), Some("ws-1"), "/repo", &format!("Agent {idx}")),
            );
        }
        state.selected_agent_id = Some("a1".into());
        let o1 = Owner::Agent { id: "a1".into(), cwd: Some("/repo".into()), workspace: Some("ws-1".into()) };
        let o2 = Owner::Agent { id: "a2".into(), cwd: Some("/repo".into()), workspace: Some("ws-1".into()) };
        let o3 = Owner::Agent { id: "a3".into(), cwd: Some("/repo".into()), workspace: Some("ws-1".into()) };

        let mut procs = vec![
            test_proc(10, 1, "paseo-bun", "daemon", Owner::Paseo, 0.0, 10_000_000, vec![]),
            test_proc(20, 10, "claude", "", o1.clone(), 0.0, 10_000_000, vec![]),
            test_proc(30, 10, "claude", "", o2.clone(), 0.0, 10_000_000, vec![]),
            test_proc(40, 10, "claude", "", o3.clone(), 0.0, 10_000_000, vec![]),
            // Agent 1: idle high-RAM worker + 10 idle helpers -> crowded (>12 total).
            test_proc(101, 20, "zebra", "--big", o1.clone(), 0.0, 900_000_000, vec![]),
            // Agent 2: active CPU process, low RAM.
            test_proc(201, 30, "alpha", "--hot", o2, 75.0, 100_000_000, vec![]),
            // Agent 3: idle port listener.
            test_proc(301, 40, "middle", "--listen", o3, 0.0, 200_000_000, vec![8080]),
        ];
        for i in 0..12u32 {
            procs.push(test_proc(500 + i, 20, "worker", "--idle", o1.clone(), 0.0, 5_000_000, vec![]));
        }
        state.processes.snapshot.processes = procs;
        let spawned = state.workspace_spawned_processes();

        // 1. Crowded workspace folds all agent groups by default in Smart mode.
        let smart = build_workspace_process_list(
            &state,
            &spawned,
            "",
            ProcessQuickFilter::All,
            ProcessSort::Cpu,
            ProcessGroupMode::ByAgent,
            ProcessFoldMode::Smart,
            &BTreeSet::new(),
        );
        assert_eq!(smart.rows.len(), 3, "only the 3 collapsed agent summary rows");
        assert!(smart.rows.iter().all(|r| r.open == Some(false)));

        // 2. Active filter keeps only >0% CPU and auto-expands matching agent.
        let active = build_workspace_process_list(
            &state,
            &spawned,
            "",
            ProcessQuickFilter::Active,
            ProcessSort::Cpu,
            ProcessGroupMode::ByAgent,
            ProcessFoldMode::Smart,
            &BTreeSet::new(),
        );
        assert_eq!(active.matched_processes, 1);
        assert_eq!(active.rows.len(), 2);
        assert_eq!(active.rows[0].open, Some(true));
        assert!(matches!(&active.rows[1].kind, WorkspaceProcessRowKind::Process { info, .. } if info.pid == 201));

        // 3. Ports quick filter and :8080 text filter keep only port listener and auto-expand.
        let ports = build_workspace_process_list(
            &state,
            &spawned,
            "",
            ProcessQuickFilter::Ports,
            ProcessSort::Cpu,
            ProcessGroupMode::ByAgent,
            ProcessFoldMode::Smart,
            &BTreeSet::new(),
        );
        assert_eq!(ports.matched_processes, 1);
        assert_eq!(ports.rows.len(), 2);
        assert!(matches!(&ports.rows[1].kind, WorkspaceProcessRowKind::Process { info, .. } if info.pid == 301));

        let port_text = build_workspace_process_list(
            &state,
            &spawned,
            ":8080",
            ProcessQuickFilter::All,
            ProcessSort::Cpu,
            ProcessGroupMode::ByAgent,
            ProcessFoldMode::Smart,
            &BTreeSet::new(),
        );
        assert_eq!(port_text.matched_processes, 1);
        assert_eq!(port_text.rows.len(), 2);
        assert_eq!(port_text.rows[0].open, Some(true));

        // 4. Sorting in Tree mode: CPU vs RAM vs Name vs Ports.
        let tree_order = |sort| -> Vec<String> {
            build_workspace_process_list(
                &state,
                &spawned,
                "",
                ProcessQuickFilter::All,
                sort,
                ProcessGroupMode::Tree,
                ProcessFoldMode::Smart,
                &BTreeSet::new(),
            )
            .rows
            .into_iter()
            .map(|r| row_accessible_title(&r).to_owned())
            .collect()
        };
        assert_eq!(tree_order(ProcessSort::Cpu)[0], "alpha");
        assert_eq!(tree_order(ProcessSort::Ram)[0], "zebra");
        assert_eq!(tree_order(ProcessSort::Name), vec!["alpha", "middle", "worker", "zebra"]);
        assert_eq!(tree_order(ProcessSort::Ports)[0], "middle");

        // 5. Expand all expands agent groups and coalesced groups; Collapse all folds everything.
        let expanded = build_workspace_process_list(
            &state,
            &spawned,
            "",
            ProcessQuickFilter::All,
            ProcessSort::Cpu,
            ProcessGroupMode::ByAgent,
            ProcessFoldMode::AllExpanded,
            &BTreeSet::new(),
        );
        assert!(expanded.any_open);
        assert!(expanded.rows.len() > 15);

        let collapsed = build_workspace_process_list(
            &state,
            &spawned,
            "",
            ProcessQuickFilter::All,
            ProcessSort::Cpu,
            ProcessGroupMode::ByAgent,
            ProcessFoldMode::AllCollapsed,
            &BTreeSet::new(),
        );
        assert!(!collapsed.any_open);
        assert_eq!(collapsed.rows.len(), 3);
    }

    #[test]
    fn process_list_cache_hits_on_identical_inputs_and_invalidates_per_key_input() {
        let mut state = test_state();
        state
            .agents
            .insert("a1".into(), test_agent("a1", Some("ws-1"), "/repo", "Alpha"));
        state.selected_agent_id = Some("a1".into());
        let o1 = Owner::Agent { id: "a1".into(), cwd: Some("/repo".into()), workspace: Some("ws-1".into()) };
        state.processes.snapshot.processes = vec![
            test_proc(10, 1, "paseo-bun", "daemon", Owner::Paseo, 0.0, 10_000_000, vec![]),
            test_proc(20, 10, "claude", "", o1.clone(), 0.0, 10_000_000, vec![]),
            test_proc(21, 20, "cargo", "test", o1.clone(), 2.0, 200_000_000, vec![]),
            test_proc(22, 20, "vite", "--port 5173", o1, 30.0, 100_000_000, vec![5173]),
        ];

        let cache_id = Id::unique("test_process_cache_hit_and_invalidation");
        let toggled = BTreeSet::new();
        let counts = || PROCESS_LIST_CACHE.with(|c| (c.borrow().rebuilds, c.borrow().hits));

        let spawned = state.workspace_spawned_processes();
        let (r0, h0) = counts();
        let first_len = cached_workspace_process_list(
            cache_id,
            &state,
            &spawned,
            "",
            ProcessQuickFilter::All,
            ProcessSort::Cpu,
            ProcessGroupMode::ByAgent,
            ProcessFoldMode::Smart,
            &toggled,
            0,
            |b| b.rows.len(),
        );
        let second_len = cached_workspace_process_list(
            cache_id,
            &state,
            &spawned,
            "",
            ProcessQuickFilter::All,
            ProcessSort::Cpu,
            ProcessGroupMode::ByAgent,
            ProcessFoldMode::Smart,
            &toggled,
            0,
            |b| b.rows.len(),
        );
        assert_eq!(first_len, second_len);
        let (r1, h1) = counts();
        assert_eq!(r1 - r0, 1, "first call rebuilds once");
        assert_eq!(h1 - h0, 1, "second identical call hits cache");

        // Changing each key input alone from the baseline state must invalidate and match a fresh build.
        let check_matches_fresh = |state: &AppState,
                                   filter: &str,
                                   quick: ProcessQuickFilter,
                                   sort: ProcessSort,
                                   group: ProcessGroupMode,
                                   fold: ProcessFoldMode,
                                   cur_toggled: &BTreeSet<String>,
                                   ver: u64| {
            let spawned = state.workspace_spawned_processes();
            // Prime cache with baseline key first so only the mutated field differs.
            cached_workspace_process_list(
                cache_id,
                state,
                &spawned,
                "",
                ProcessQuickFilter::All,
                ProcessSort::Cpu,
                ProcessGroupMode::ByAgent,
                ProcessFoldMode::Smart,
                &toggled,
                0,
                |_| (),
            );
            let cached_keys: Vec<(String, Option<bool>)> = cached_workspace_process_list(
                cache_id,
                state,
                &spawned,
                filter,
                quick,
                sort,
                group,
                fold,
                cur_toggled,
                ver,
                |b| b.rows.iter().map(|r| (r.key.clone(), r.open)).collect(),
            );
            let fresh_keys: Vec<(String, Option<bool>)> =
                build_workspace_process_list(state, &spawned, filter, quick, sort, group, fold, cur_toggled)
                    .rows
                    .into_iter()
                    .map(|r| (r.key, r.open))
                    .collect();
            assert_eq!(cached_keys, fresh_keys);
        };

        check_matches_fresh(&state, "vite", ProcessQuickFilter::All, ProcessSort::Cpu, ProcessGroupMode::ByAgent, ProcessFoldMode::Smart, &toggled, 0);
        check_matches_fresh(&state, "", ProcessQuickFilter::Ports, ProcessSort::Cpu, ProcessGroupMode::ByAgent, ProcessFoldMode::Smart, &toggled, 0);
        check_matches_fresh(&state, "", ProcessQuickFilter::All, ProcessSort::Name, ProcessGroupMode::ByAgent, ProcessFoldMode::Smart, &toggled, 0);
        check_matches_fresh(&state, "", ProcessQuickFilter::All, ProcessSort::Cpu, ProcessGroupMode::Tree, ProcessFoldMode::Smart, &toggled, 0);
        check_matches_fresh(&state, "", ProcessQuickFilter::All, ProcessSort::Cpu, ProcessGroupMode::ByAgent, ProcessFoldMode::AllCollapsed, &toggled, 0);
        let mut flipped = BTreeSet::new();
        flipped.insert("agent:a1".into());
        check_matches_fresh(&state, "", ProcessQuickFilter::All, ProcessSort::Cpu, ProcessGroupMode::ByAgent, ProcessFoldMode::Smart, &flipped, 1);

        // Mutating snapshot data invalidates cache even without bumping revision.
        {
            let spawned_before = state.workspace_spawned_processes();
            cached_workspace_process_list(
                cache_id,
                &state,
                &spawned_before,
                "",
                ProcessQuickFilter::All,
                ProcessSort::Cpu,
                ProcessGroupMode::ByAgent,
                ProcessFoldMode::Smart,
                &toggled,
                0,
                |_| (),
            );
        }
        state.processes.snapshot.processes.pop();
        let spawned_after = state.workspace_spawned_processes();
        let cached_after: Vec<String> = cached_workspace_process_list(
            cache_id,
            &state,
            &spawned_after,
            "",
            ProcessQuickFilter::All,
            ProcessSort::Cpu,
            ProcessGroupMode::ByAgent,
            ProcessFoldMode::Smart,
            &toggled,
            0,
            |b| b.rows.iter().map(|r| r.key.clone()).collect(),
        );
        let fresh_after: Vec<String> = build_workspace_process_list(
            &state,
            &spawned_after,
            "",
            ProcessQuickFilter::All,
            ProcessSort::Cpu,
            ProcessGroupMode::ByAgent,
            ProcessFoldMode::Smart,
            &toggled,
        )
        .rows
        .into_iter()
        .map(|r| r.key)
        .collect();
        assert_eq!(cached_after, fresh_after);
        assert_eq!(cached_after.len(), 2, "agent header + remaining cargo process");
    }

    #[test]
    fn the_texts_of_an_inspected_row_are_readable_on_the_classic_selection() {
        let ctx = egui::Context::default();
        let state = test_state();
        let p = Palette::for_theme(crate::theme::ThemeKind::Windows2000);
        let info = test_proc(20, 1, "vite", "--port 5173", Owner::Paseo, 0.0, 10_000_000, vec![]);
        let row = WorkspaceProcessRow {
            key: "p20".into(),
            depth: 1,
            total_cpu: 0.0,
            total_memory: info.memory,
            listening_ports: Vec::new(),
            open: Some(true),
            kind: WorkspaceProcessRowKind::Process {
                label: ProcessLabel { primary: "vite".into(), detail: "--port 5173".into() },
                info,
                agent_id: None,
                has_children: true,
                descendant_count: 0,
            },
        };
        let worst = |inspected: bool, under: Color32| {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                show_workspace_row(ui, &state, &p, &row, &[], inspected, None, true, 8);
            });
            out.textures_delta.clear();
            let inks = out.shapes.iter().filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.override_text_color.unwrap_or(text.fallback_color)),
                _ => None,
            });
            let contrasts: Vec<_> = inks.map(|ink| crate::theme::contrast(under.blend(ink), under)).collect();
            assert_eq!(contrasts.len(), 4, "name, command, processor and memory");
            contrasts.into_iter().fold(f32::INFINITY, f32::min)
        };
        assert!(worst(true, crate::win2k::SELECTION) >= 4.5);
        assert!(worst(false, crate::win2k::WINDOW) >= 4.5);
    }

    #[test]
    fn two_step_confirmation_guards_against_double_click_for_process_and_coalesced_group() {
        let ctx = egui::Context::default();
        let mut state = test_state();
        state
            .agents
            .insert("a1".into(), test_agent("a1", Some("ws-1"), "/repo", "Worker"));
        state.selected_agent_id = Some("a1".into());
        state.show_right_explorer = true;
        state.right_explorer_width = 400.0;
        state.explorer.active_tab = ExplorerTab::Processes;

        let o1 = Owner::Agent { id: "a1".into(), cwd: Some("/repo".into()), workspace: Some("ws-1".into()) };
        // Use non-existent high PIDs so even if kill ran it cannot touch real processes,
        // and verify double-click NEVER even triggers termination!
        state.processes.snapshot.processes = vec![
            test_proc(10, 1, "paseo-bun", "daemon", Owner::Paseo, 0.0, 10_000_000, vec![]),
            test_proc(20, 10, "claude", "", o1.clone(), 0.0, 10_000_000, vec![]),
            test_proc(999_001, 20, "opencode", "serve --hostname 127.0.0.1 --port 0", o1.clone(), 0.0, 100_000_000, vec![41001]),
            test_proc(999_002, 20, "opencode", "serve --hostname 127.0.0.1 --port 0", o1.clone(), 0.0, 100_000_000, vec![41002]),
            test_proc(999_003, 20, "vite", "--port 5173", o1, 5.0, 50_000_000, vec![5173]),
        ];

        with_explorer_state(view_id(), |view| {
            view.process_filter.clear();
            view.process_quick_filter = ProcessQuickFilter::All;
            view.process_group_mode = ProcessGroupMode::ByAgent;
            view.process_sort = ProcessSort::Cpu;
            view.set_process_fold_mode(ProcessFoldMode::Smart);
            view.process_confirming = None;
        });

        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 480.0));
        let mut time = 0.0f64;
        let run_frame = |state: &mut AppState, events: Vec<egui::Event>, t: f64| -> Vec<egui::epaint::ClippedShape> {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(t),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| show_right_explorer(ui, state));
            out.textures_delta.clear();
            out.shapes
        };

        // Render initial frame to locate the vite row and coalesced opencode row.
        let shapes = run_frame(&mut state, Vec::new(), time);
        let find_text_y = |shapes: &[egui::epaint::ClippedShape], needle: &str| -> f32 {
            shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == needle => Some(t.pos.y + t.galley.size().y * 0.5),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing text {needle:?}"))
        };

        // 1. Double-clicking the X button on the single `vite` process opens confirm ("End" + "Keep")
        //    and MUST NOT terminate on the second click.
        let vite_y = find_text_y(&shapes, "vite");
        let end_pos = Pos2::new(screen.right() - MARGIN - 16.0, vite_y);
        for _ in 0..2 {
            for pressed in [false, true, false] {
                time += 0.03;
                run_frame(
                    &mut state,
                    vec![
                        egui::Event::PointerMoved(end_pos),
                        egui::Event::PointerButton {
                            pos: end_pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    time,
                );
            }
        }
        let still_asking_vite = with_explorer_state(view_id(), |v| {
            matches!(v.process_confirming, Some(ProcessConfirmTarget::Process { pid: 999_003, .. }))
        });
        assert!(still_asking_vite, "double-click must stay in confirmation state for single process");
        assert!(
            state.processes.snapshot.processes.iter().any(|p| p.pid == 999_003),
            "single process must not be ended by double-click"
        );

        // 2. Now test double-clicking the X button on the coalesced `opencode serve` (×2) group.
        time += 2.0;
        let shapes = run_frame(&mut state, Vec::new(), time);
        let opencode_y = find_text_y(&shapes, "opencode serve");
        let group_end_pos = Pos2::new(screen.right() - MARGIN - 16.0, opencode_y);
        for _ in 0..2 {
            for pressed in [false, true, false] {
                time += 0.03;
                run_frame(
                    &mut state,
                    vec![
                        egui::Event::PointerMoved(group_end_pos),
                        egui::Event::PointerButton {
                            pos: group_end_pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    time,
                );
            }
        }
        let shapes = run_frame(&mut state, vec![egui::Event::PointerMoved(group_end_pos)], time + 0.05);
        let texts: Vec<String> = shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t == "End all 2"),
            "coalesced group confirm button should show count: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "Keep"),
            "confirm bar should offer Keep button: {texts:?}"
        );
        assert_eq!(
            state.processes.snapshot.processes.iter().filter(|p| p.name == "opencode").count(),
            2,
            "coalesced group must not be ended by double-click"
        );

        // 3. Verify PID+started validation skips stale targets without touching snapshot.
        let toast = end_verified_targets(&mut state, &[(999_001, 999_999)], "opencode serve");
        assert_eq!(toast.text(), "opencode serve has ended already");
        assert_eq!(
            state.processes.snapshot.processes.iter().filter(|p| p.name == "opencode").count(),
            2
        );
    }

    #[test]
    fn processes_tab_virtualizes_large_list_to_visible_rows() {
        let ctx = egui::Context::default();
        let mut state = test_state();
        state
            .agents
            .insert("a1".into(), test_agent("a1", Some("ws-1"), "/repo", "ScaleWorker"));
        state.selected_agent_id = Some("a1".into());
        state.show_right_explorer = true;
        state.right_explorer_width = 400.0;
        state.explorer.active_tab = ExplorerTab::Processes;

        let o1 = Owner::Agent {
            id: "a1".into(),
            cwd: Some("/repo".into()),
            workspace: Some("ws-1".into()),
        };
        let mut procs = vec![
            test_proc(10, 1, "paseo-bun", "daemon", Owner::Paseo, 0.0, 10_000_000, vec![]),
            test_proc(20, 10, "claude", "", o1.clone(), 0.0, 10_000_000, vec![]),
        ];
        for i in 0..300u32 {
            procs.push(test_proc(
                1000 + i,
                20,
                &format!("worker_{i:03}"),
                "--run",
                o1.clone(),
                0.5,
                20_000_000,
                vec![],
            ));
        }
        state.processes.snapshot.processes = procs;

        with_explorer_state(view_id(), |view| {
            view.process_filter.clear();
            view.process_quick_filter = ProcessQuickFilter::All;
            view.process_group_mode = ProcessGroupMode::Tree;
            view.process_sort = ProcessSort::Name;
            view.set_process_fold_mode(ProcessFoldMode::AllExpanded);
            view.process_confirming = None;
            view.process_inspected = None;
        });

        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 480.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| show_right_explorer(ui, &mut state),
        );
        out.textures_delta.clear();
        let painted = out
            .shapes
            .iter()
            .filter(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().starts_with("worker_")))
            .count();
        assert!(
            painted > 0 && painted < 30,
            "expected viewport culling to paint only visible process rows, got {painted}"
        );
    }

    #[test]
    fn clicking_quick_filter_updates_summary_and_empty_state_immediately() {
        let ctx = egui::Context::default();
        let mut state = test_state();
        state
            .agents
            .insert("a1".into(), test_agent("a1", Some("ws-1"), "/repo", "Worker"));
        state.selected_agent_id = Some("a1".into());
        state.show_right_explorer = true;
        state.right_explorer_width = 400.0;
        state.explorer.active_tab = ExplorerTab::Processes;
        let o1 = Owner::Agent {
            id: "a1".into(),
            cwd: Some("/repo".into()),
            workspace: Some("ws-1".into()),
        };
        state.processes.snapshot.processes = vec![
            test_proc(10, 1, "paseo-bun", "daemon", Owner::Paseo, 0.0, 10_000_000, vec![]),
            test_proc(20, 10, "claude", "", o1.clone(), 0.0, 10_000_000, vec![]),
            test_proc(30, 20, "cargo", "build", o1, 5.0, 100_000_000, vec![]),
        ];
        with_explorer_state(view_id(), |view| {
            view.process_filter.clear();
            view.process_quick_filter = ProcessQuickFilter::All;
            view.process_group_mode = ProcessGroupMode::ByAgent;
            view.process_sort = ProcessSort::Cpu;
            view.set_process_fold_mode(ProcessFoldMode::Smart);
        });

        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 480.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| show_right_explorer(ui, &mut state),
        );
        let ports_pos = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Ports" => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("Ports quick filter chip");
        out.textures_delta.clear();

        // Click "Ports" (no process listens on a port): the release frame itself must show
        // "0 of 1 process" and "No matching processes" with zero 1-frame stale flicker.
        let mut release_texts = Vec::new();
        for pressed in [true, false] {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(ports_pos),
                        egui::Event::PointerButton {
                            pos: ports_pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| show_right_explorer(ui, &mut state),
            );
            if !pressed {
                release_texts = out
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                        _ => None,
                    })
                    .collect();
            }
            out.textures_delta.clear();
        }
        assert!(
            release_texts.iter().any(|t| t.starts_with("0 of 1 process")),
            "expected immediate summary update on click frame, got {release_texts:?}"
        );
        assert!(
            release_texts.iter().any(|t| t == "No matching processes"),
            "expected immediate empty state on click frame, got {release_texts:?}"
        );
    }
}
