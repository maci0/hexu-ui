//! Checks that the Manager reaches every control of the app, or that `surfaces.json` says why it must not.
//!
//! `settings` maps `settings.<target>` controls to their Manager setting keys.
//! `reachable` names the Manager action for each control. `USER_ONLY_SURFACES` has the reason for each control
//! that stays with the user. `PAGE_CONTROLS` has the enums of a single page that are not listed one by one: what
//! they ask of the daemon is in `UiCommand` and `Ask`, which are.

use super::{parse_active_view, parse_explorer_tab};
use crate::state::{ActiveView, ExplorerTab};
use crate::ui::settings;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const AGENT_TOOLS: &str = include_str!("../../bundled-plugins/manager/server/agent-tools.ts");
const SURFACE_TOOLS: &str = include_str!("../../bundled-plugins/manager/server/surface.ts");
const SURFACE: &str = include_str!("../../bundled-plugins/manager/shared/surface.ts");
const CONTRACTS: &str = include_str!("../../bundled-plugins/manager/shared/contracts.ts");
const PLUGIN_SUMMARY: &str = include_str!("../../bundled-plugins/manager/shared/plugin-summary.ts");
const SETTINGS_GUIDE: &str = include_str!("../../bundled-plugins/manager/server/settings-guide.ts");
const MANIFEST: &str = "src/manager/surfaces.json";
const MANIFEST_SECTIONS: [&str; 4] = ["settings", "reachable", "USER_ONLY_SURFACES", "PAGE_CONTROLS"];
const CONTROL_ENUM_SUFFIXES: [&str; 7] = ["Action", "Command", "Screen", "Tab", "Page", "View", "Menu"];

fn manifest() -> Value {
    serde_json::from_str(include_str!("surfaces.json")).expect("surfaces.json is JSON")
}

fn source_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn word(text: &str) -> &str {
    &text[..text.find(|c| !is_word(c)).unwrap_or(text.len())]
}

/// If `text[i..]` starts a TypeScript comment, returns the byte index right after it.
fn skip_ts_comment(text: &str, i: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(i) != Some(&b'/') {
        return None;
    }
    match bytes.get(i + 1) {
        Some(&b'/') => {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j] != b'\n' {
                j += 1;
            }
            Some(j)
        }
        Some(&b'*') => {
            let mut j = i + 2;
            while j + 1 < bytes.len() && !(bytes[j] == b'*' && bytes[j + 1] == b'/') {
                j += 1;
            }
            Some((j + 2).min(bytes.len()))
        }
        _ => None,
    }
}

/// If `text[i..]` starts a TypeScript single- or double-quoted string literal, returns the byte index after it.
fn skip_ts_string(text: &str, i: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let quote = *bytes.get(i)?;
    if !matches!(quote, b'"' | b'\'') {
        return None;
    }
    let mut j = i + 1;
    while j < bytes.len() && bytes[j] != quote {
        if bytes[j] == b'\\' && j + 1 < bytes.len() {
            j += 2;
        } else {
            j += 1;
        }
    }
    Some(if j < bytes.len() { j + 1 } else { bytes.len() })
}

/// Advances past whitespace and TypeScript comments starting at `i`.
fn skip_ts_ws_and_comments(text: &str, mut i: usize) -> usize {
    let bytes = text.as_bytes();
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
        } else if let Some(next) = skip_ts_comment(text, i) {
            i = next;
        } else {
            break;
        }
    }
    i
}

/// Returns the slice of `text` up to its first top-level `;` (skipping comments, strings, and nested delimiters).
fn ts_statement_slice(text: &str) -> &str {
    let bytes = text.as_bytes();
    let (mut paren, mut bracket, mut brace) = (0_usize, 0_usize, 0_usize);
    let mut i = 0;
    while i < bytes.len() {
        if let Some(next) = skip_ts_comment(text, i).or_else(|| skip_ts_string(text, i)) {
            i = next;
            continue;
        }
        match bytes[i] {
            b';' if paren == 0 && bracket == 0 && brace == 0 => return &text[..i],
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    text
}

/// The quoted string entries up to the closing `]` of a TypeScript array literal.
fn quoted(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        if let Some(next) = skip_ts_comment(text, i) {
            i = next;
            continue;
        }
        match bytes[i] {
            b']' => break,
            quote @ (b'"' | b'\'') => {
                let start = i + 1;
                i = start;
                while i < bytes.len() && bytes[i] != quote {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                out.push(&text[start..i]);
                if i < bytes.len() {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    out
}

/// The names in the first `field: z.enum([` of `text`, skipping TypeScript comments and strings.
fn enum_field<'a>(text: &'a str, field: &str) -> Option<Vec<&'a str>> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(next) = skip_ts_comment(text, i).or_else(|| skip_ts_string(text, i)) {
            i = next;
            continue;
        }
        if text[i..].starts_with(field)
            && (i == 0 || !is_word_byte(bytes[i - 1]))
            && bytes.get(i + field.len()).is_none_or(|&b| !is_word_byte(b))
        {
            let mut j = skip_ts_ws_and_comments(text, i + field.len());
            if bytes.get(j) == Some(&b':') {
                j = skip_ts_ws_and_comments(text, j + 1);
                if bytes.get(j) == Some(&b'z') && bytes.get(j + 1).is_none_or(|&b| !is_word_byte(b)) {
                    j = skip_ts_ws_and_comments(text, j + 1);
                    if let Some(rest) = text[j..].strip_prefix(".enum([") {
                        return Some(quoted(rest));
                    }
                }
            }
            i += field.len();
            continue;
        }
        i += 1;
    }
    None
}

/// Extracts all string-literal property values for `field: "..."` or `field: '...'`, skipping TS comments and strings.
fn ts_string_fields<'a>(text: &'a str, field: &str) -> Vec<&'a str> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(next) = skip_ts_comment(text, i).or_else(|| skip_ts_string(text, i)) {
            i = next;
            continue;
        }
        if text[i..].starts_with(field)
            && (i == 0 || !is_word_byte(bytes[i - 1]))
            && bytes.get(i + field.len()).is_none_or(|&b| !is_word_byte(b))
        {
            let mut j = skip_ts_ws_and_comments(text, i + field.len());
            if bytes.get(j) == Some(&b':') {
                j = skip_ts_ws_and_comments(text, j + 1);
                if let Some(end) = skip_ts_string(text, j)
                    && end >= j + 2
                {
                    out.push(&text[j + 1..end - 1]);
                    i = end;
                    continue;
                }
            }
            i += field.len();
            continue;
        }
        i += 1;
    }
    out
}

/// Every Manager tool, and `tool.action` for each action it takes.
fn routes() -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for tool in AGENT_TOOLS.split("name: \"manager_").skip(1) {
        let name = format!("manager_{}", word(tool));
        let mut actions: Vec<&str> = Vec::new();
        if tool.contains("input: scheduleInput") {
            let (_, input) = SURFACE.split_once("const scheduleInput = ").expect("schedule input");
            actions.extend(enum_field(ts_statement_slice(input), "action").expect("schedule actions"));
        } else if tool.contains("input: pluginSummariesInputSchema") {
            let (_, input) = PLUGIN_SUMMARY
                .split_once("const pluginSummariesInputSchema = ")
                .expect("plugin summaries input");
            actions.extend(enum_field(ts_statement_slice(input), "action").expect("plugin summaries actions"));
        } else if let Some(list) = enum_field(tool, "action") {
            actions.extend(list);
        } else {
            for field in ["action:", "kind:"] {
                let kind = tool
                    .match_indices(field)
                    .find(|&(at, _)| at == 0 || !is_word_byte(tool.as_bytes()[at - 1]))
                    .map(|(at, _)| word(tool[at + field.len()..].trim_start()))
                    .unwrap_or_default();
                if !kind.is_empty()
                    && let Some((_, list)) = CONTRACTS.split_once(&format!("const {kind} = z.enum(["))
                {
                    actions.extend(quoted(list));
                    break;
                }
            }
        }
        found.extend(actions.iter().map(|action| format!("{name}.{action}")));
        found.insert(name);
    }
    for tool in SURFACE_TOOLS.split("\"manager_").skip(1) {
        let name = format!("manager_{}", word(tool));
        let (before, _) = tool.split_once(".input,").expect("surface tool input");
        let input = before.rsplit(|c| !is_word(c)).next().unwrap_or_default();
        let (_, schema) = SURFACE.split_once(&format!("const {input} = defineRpc(")).expect("surface schema");
        let actions = enum_field(ts_statement_slice(schema), "action").expect("surface actions");
        found.extend(actions.into_iter().map(|action| format!("{name}.{action}")));
        found.insert(name);
    }
    found
}

/// If `source[i..]` starts a Rust comment, returns the byte index right after it (stopping before `\n` for `//`).
fn skip_rust_comment(source: &str, i: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    if bytes.get(i) != Some(&b'/') {
        return None;
    }
    match bytes.get(i + 1) {
        Some(&b'/') => {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j] != b'\n' {
                j += 1;
            }
            Some(j)
        }
        Some(&b'*') => {
            let mut j = i + 2;
            let mut depth = 1_usize;
            while j + 1 < bytes.len() && depth > 0 {
                if bytes[j] == b'/' && bytes[j + 1] == b'*' {
                    depth += 1;
                    j += 2;
                } else if bytes[j] == b'*' && bytes[j + 1] == b'/' {
                    depth -= 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            Some(if depth == 0 { j } else { bytes.len() })
        }
        _ => None,
    }
}

/// If `source[i..]` starts a Rust string, raw string, C-string, or char literal (not a lifetime), returns the byte index after it.
fn skip_rust_literal(source: &str, i: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let b = *bytes.get(i)?;
    // Raw string: r"..." / r#"..."# / br"..." / br#"..."# / cr"..." / cr#"..."#
    let raw_r = if b == b'r' && (i == 0 || !is_word_byte(bytes[i - 1])) {
        Some(i)
    } else if matches!(b, b'b' | b'c')
        && bytes.get(i + 1) == Some(&b'r')
        && (i == 0 || !is_word_byte(bytes[i - 1]))
    {
        Some(i + 1)
    } else {
        None
    };
    if let Some(r_pos) = raw_r {
        let mut hashes = 0_usize;
        let mut j = r_pos + 1;
        while bytes.get(j) == Some(&b'#') {
            hashes += 1;
            j += 1;
        }
        if bytes.get(j) == Some(&b'"') {
            j += 1;
            while j < bytes.len() {
                if bytes[j] == b'"' && (0..hashes).all(|k| bytes.get(j + 1 + k) == Some(&b'#')) {
                    return Some(j + 1 + hashes);
                }
                j += 1;
            }
            return Some(bytes.len());
        }
    }
    // Normal, byte, or C string: "..." / b"..." / c"..."
    let quote_pos = if b == b'"' {
        Some(i)
    } else if matches!(b, b'b' | b'c')
        && bytes.get(i + 1) == Some(&b'"')
        && (i == 0 || !is_word_byte(bytes[i - 1]))
    {
        Some(i + 1)
    } else {
        None
    };
    if let Some(start) = quote_pos {
        let mut j = start + 1;
        while j < bytes.len() {
            if bytes[j] == b'\\' && j + 1 < bytes.len() {
                j += 2;
            } else if bytes[j] == b'"' {
                return Some(j + 1);
            } else {
                j += 1;
            }
        }
        return Some(bytes.len());
    }
    // Char literal: 'x', '\n', '\'', '\\', '\x7f', '\u{...}' (never a lifetime like 'a or 'static)
    if b == b'\'' {
        if bytes.get(i + 1) == Some(&b'\\') {
            if i + 2 < bytes.len() && bytes[i + 2] != b'\n' {
                let mut j = i + 3;
                while j < bytes.len() && bytes[j] != b'\n' {
                    if bytes[j] == b'\'' {
                        return Some(j + 1);
                    }
                    j += 1;
                }
            }
        } else if let Some(ch) = source[i + 1..].chars().next()
            && ch != '\''
            && ch != '\n'
        {
            let after = i + 1 + ch.len_utf8();
            if bytes.get(after) == Some(&b'\'') {
                return Some(after + 1);
            }
        }
    }
    None
}

/// Advances past whitespace and Rust comments starting at `i`.
fn skip_ws_and_comments(source: &str, mut i: usize) -> usize {
    let bytes = source.as_bytes();
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
        } else if let Some(next) = skip_rust_comment(source, i) {
            i = next;
        } else {
            break;
        }
    }
    i
}

/// Advances past a single `#...]` attribute starting at `i` (which must point to `#`).
fn skip_attribute(source: &str, i: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    if bytes.get(i) != Some(&b'#') {
        return None;
    }
    let mut j = skip_ws_and_comments(source, i + 1);
    if bytes.get(j) == Some(&b'!') {
        j = skip_ws_and_comments(source, j + 1);
    }
    if bytes.get(j) != Some(&b'[') {
        return None;
    }
    let mut depth = 1_usize;
    j += 1;
    while j < bytes.len() && depth > 0 {
        if let Some(next) = skip_rust_comment(source, j).or_else(|| skip_rust_literal(source, j)) {
            j = next;
            continue;
        }
        match bytes[j] {
            b'[' => depth += 1,
            b']' => depth -= 1,
            _ => {}
        }
        j += 1;
    }
    (depth == 0).then_some(j)
}

/// If `source[i..]` is an outer `#[cfg(test)]` or `#[cfg(all(test, ...))]` attribute, returns the byte index after it.
fn skip_test_cfg(source: &str, i: usize) -> Option<usize> {
    let end = skip_attribute(source, i)?;
    let attr = &source[i..end];
    let inner = attr.strip_prefix('#')?.trim_start();
    if inner.starts_with('!') {
        return None;
    }
    let body = inner.strip_prefix('[')?.strip_suffix(']')?.trim();
    let cfg_args = body.strip_prefix("cfg")?.trim_start().strip_prefix('(')?.strip_suffix(')')?.trim();
    if cfg_args == "test" {
        return Some(end);
    }
    let all_args = cfg_args.strip_prefix("all")?.trim_start().strip_prefix('(')?.strip_suffix(')')?;
    let mut depth = 0_usize;
    let mut start = 0_usize;
    for (idx, ch) in all_args.char_indices() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                if all_args[start..idx].trim() == "test" {
                    return Some(end);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    (all_args[start..].trim() == "test").then_some(end)
}

/// Removes inline `#[cfg(test)] mod <name> { ... }` (and `#[cfg(all(test, ...))] mod ...`) blocks while keeping
/// `#[cfg(test)] mod tests;` declarations and non-module `#[cfg(test)]` items intact.
fn strip_test_modules(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut i = 0;
    while i < bytes.len() {
        if let Some(next) = skip_rust_comment(source, i).or_else(|| skip_rust_literal(source, i)) {
            out.push_str(&source[i..next]);
            i = next;
            continue;
        }
        if bytes[i] == b'#'
            && let Some(after_cfg) = skip_test_cfg(source, i)
            && let Some(end) = test_module_end(source, after_cfg)
        {
            i = end;
            continue;
        }
        let ch = source[i..].chars().next().expect("valid UTF-8 char");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// If `source[after_cfg..]` is an inline `[pub(...)] mod <name> { ... }`, returns the byte index after its `}`.
fn test_module_end(source: &str, after_cfg: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut j = skip_ws_and_comments(source, after_cfg);
    while let Some(next) = skip_attribute(source, j) {
        j = skip_ws_and_comments(source, next);
    }
    if source[j..].starts_with("pub") && bytes.get(j + 3).is_none_or(|&b| !is_word_byte(b)) {
        j = skip_ws_and_comments(source, j + 3);
        if bytes.get(j) == Some(&b'(') {
            let mut depth = 1_usize;
            j += 1;
            while j < bytes.len() && depth > 0 {
                if let Some(next) = skip_rust_comment(source, j).or_else(|| skip_rust_literal(source, j)) {
                    j = next;
                    continue;
                }
                match bytes[j] {
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    _ => {}
                }
                j += 1;
            }
            j = skip_ws_and_comments(source, j);
        }
    }
    if !source[j..].starts_with("mod") || bytes.get(j + 3).is_some_and(|&b| is_word_byte(b)) {
        return None;
    }
    j = skip_ws_and_comments(source, j + 3);
    let name_len = word(&source[j..]).len();
    if name_len == 0 {
        return None;
    }
    j = skip_ws_and_comments(source, j + name_len);
    if bytes.get(j) != Some(&b'{') {
        return None;
    }
    let mut depth = 1_usize;
    j += 1;
    while j < bytes.len() && depth > 0 {
        if let Some(next) = skip_rust_comment(source, j).or_else(|| skip_rust_literal(source, j)) {
            j = next;
            continue;
        }
        match bytes[j] {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            _ => {}
        }
        j += 1;
    }
    Some(j)
}

/// Returns the slice starting right after `{` of `enum <type_name>` or `struct <type_name>`.
fn find_type_body<'a>(source: &'a str, type_name: &str) -> Option<&'a str> {
    let bytes = source.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(next) = skip_rust_comment(source, i).or_else(|| skip_rust_literal(source, i)) {
            i = next;
            continue;
        }
        let kind_len = if source[i..].starts_with("enum")
            && (i == 0 || !is_word_byte(bytes[i - 1]))
            && bytes.get(i + 4).is_none_or(|&b| !is_word_byte(b))
        {
            Some(4)
        } else if source[i..].starts_with("struct")
            && (i == 0 || !is_word_byte(bytes[i - 1]))
            && bytes.get(i + 6).is_none_or(|&b| !is_word_byte(b))
        {
            Some(6)
        } else {
            None
        };
        if let Some(len) = kind_len {
            let name_start = skip_ws_and_comments(source, i + len);
            if source[name_start..].starts_with(type_name)
                && bytes
                    .get(name_start + type_name.len())
                    .is_none_or(|&b| !is_word_byte(b))
            {
                let mut j = name_start + type_name.len();
                while j < bytes.len() {
                    if let Some(next) =
                        skip_rust_comment(source, j).or_else(|| skip_rust_literal(source, j))
                    {
                        j = next;
                        continue;
                    }
                    match bytes[j] {
                        b'{' => return Some(&source[j + 1..]),
                        b';' => break,
                        _ => j += 1,
                    }
                }
            }
            i += len;
            continue;
        }
        i += 1;
    }
    None
}

/// The variants or fields of `type_name`, without attributes and comments.
fn members(source: &str, type_name: &str) -> Option<Vec<String>> {
    let body = find_type_body(source, type_name)?;
    let bytes = body.as_bytes();
    let (mut paren, mut bracket, mut brace, mut angle) = (0_usize, 0_usize, 0_usize, 0_usize);
    let mut item = String::new();
    let mut items = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(next) = skip_rust_comment(body, i) {
            item.push(' ');
            i = next;
            continue;
        }
        if let Some(next) = skip_rust_literal(body, i) {
            item.push_str(&body[i..next]);
            i = next;
            continue;
        }
        let at_top = paren == 0 && bracket == 0 && brace == 0 && angle == 0;
        match bytes[i] {
            b'}' if at_top => break,
            b',' if at_top => {
                items.push(std::mem::take(&mut item));
                i += 1;
            }
            b'(' => {
                paren += 1;
                item.push('(');
                i += 1;
            }
            b')' => {
                paren = paren.saturating_sub(1);
                item.push(')');
                i += 1;
            }
            b'[' => {
                bracket += 1;
                item.push('[');
                i += 1;
            }
            b']' => {
                bracket = bracket.saturating_sub(1);
                item.push(']');
                i += 1;
            }
            b'{' => {
                brace += 1;
                item.push('{');
                i += 1;
            }
            b'}' => {
                brace = brace.saturating_sub(1);
                item.push('}');
                i += 1;
            }
            b'<' => {
                // Skip shift `<<` and `<=` operators in discriminant expressions.
                if matches!(bytes.get(i + 1), Some(b'<' | b'=')) {
                    item.push('<');
                    item.push(bytes[i + 1] as char);
                    i += 2;
                } else {
                    angle += 1;
                    item.push('<');
                    i += 1;
                }
            }
            b'>' => {
                // Ignore `->` and `=>` arrows and `>=` comparisons when tracking generic `<...>`.
                let arrow = i > 0 && matches!(bytes[i - 1], b'-' | b'=');
                if bytes.get(i + 1) == Some(&b'=') {
                    item.push_str(">=");
                    i += 2;
                } else {
                    if !arrow {
                        angle = angle.saturating_sub(1);
                    }
                    item.push('>');
                    i += 1;
                }
            }
            _ => {
                let ch = body[i..].chars().next().expect("valid UTF-8 char");
                item.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    items.push(item);
    Some(
        items
            .iter()
            .filter_map(|raw| {
                let mut pos = skip_ws_and_comments(raw, 0);
                while let Some(next) = skip_attribute(raw, pos) {
                    pos = skip_ws_and_comments(raw, next);
                }
                let mut item = &raw[pos..];
                if let Some(rest) = item.strip_prefix("pub")
                    && !rest.starts_with(is_word)
                {
                    item = rest.trim_start();
                    if item.starts_with('(') {
                        item = item.split_once(')')?.1.trim_start();
                    }
                }
                Some(word(item)).filter(|name| !name.is_empty()).map(str::to_owned)
            })
            .collect(),
    )
}

/// Scans production Rust source (excluding comments, literals, and `#[cfg(test)] mod ... { ... }`)
/// for control enum declarations whose names end in one of [`CONTROL_ENUM_SUFFIXES`].
fn scan_control_enums(source: &str, file: &str, found: &mut BTreeSet<String>) {
    let prod = strip_test_modules(source);
    let bytes = prod.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(next) = skip_rust_comment(&prod, i).or_else(|| skip_rust_literal(&prod, i)) {
            i = next;
            continue;
        }
        if prod[i..].starts_with("enum")
            && (i == 0 || !is_word_byte(bytes[i - 1]))
            && bytes.get(i + 4).is_none_or(|&b| !is_word_byte(b))
        {
            let name_start = skip_ws_and_comments(&prod, i + 4);
            let name = word(&prod[name_start..]);
            if CONTROL_ENUM_SUFFIXES.iter().any(|kind| name.ends_with(kind)) {
                found.insert(format!("{file}::{name}"));
            }
            i = name_start + name.len();
            continue;
        }
        i += 1;
    }
}

/// Validates top-level structure of `surfaces.json`.
fn validate_manifest_structure(manifest: &Value) -> Vec<String> {
    let mut found = Vec::new();
    let Some(root) = manifest.as_object() else {
        found.push(format!("{MANIFEST} root must be a JSON object"));
        return found;
    };
    for key in MANIFEST_SECTIONS {
        match root.get(key) {
            None => found.push(format!("{MANIFEST} is missing top-level section \"{key}\"")),
            Some(value) if !value.is_object() => {
                found.push(format!("{MANIFEST} section \"{key}\" must be a JSON object"))
            }
            Some(_) => {}
        }
    }
    for key in root.keys() {
        if !MANIFEST_SECTIONS.contains(&key.as_str()) {
            found.push(format!("{MANIFEST} has unknown top-level section \"{key}\""));
        }
    }
    found
}

/// What is wrong with the entries of `surface`, which has the controls `controls`.
fn problems(manifest: &Value, routes: &BTreeSet<String>, surface: &str, controls: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    let mut reachable_counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut user_only_counts: BTreeMap<&str, usize> = BTreeMap::new();

    if let Some(entry) = manifest["reachable"].get(surface) {
        if let Some(map) = entry.as_object() {
            if map.is_empty() {
                found.push(format!("{surface}: \"reachable\" entry is empty"));
            }
            for (route, names) in map {
                if !routes.contains(route) {
                    found.push(format!("{surface}: the Manager has no action {route}"));
                }
                match names.as_str() {
                    Some(text) => {
                        let mut count = 0_usize;
                        for name in text.split_whitespace() {
                            *reachable_counts.entry(name).or_default() += 1;
                            count += 1;
                        }
                        if count == 0 {
                            found.push(format!("{surface}: reachable route {route} lists no controls"));
                        }
                    }
                    None => found.push(format!("{surface}: reachable route {route} must map to a string")),
                }
            }
        } else {
            found.push(format!("{surface}: \"reachable\" entry must be a JSON object"));
        }
    }

    if let Some(entry) = manifest["USER_ONLY_SURFACES"].get(surface) {
        if let Some(map) = entry.as_object() {
            if map.is_empty() {
                found.push(format!("{surface}: \"USER_ONLY_SURFACES\" entry is empty"));
            }
            for (name, reason) in map {
                *user_only_counts.entry(name.as_str()).or_default() += 1;
                if reason.as_str().is_none_or(|reason| reason.trim().is_empty()) {
                    found.push(format!("{surface}::{name}: USER_ONLY_SURFACES has no reason"));
                }
            }
        } else {
            found.push(format!("{surface}: \"USER_ONLY_SURFACES\" entry must be a JSON object"));
        }
    }

    let listed: BTreeSet<&str> = reachable_counts
        .keys()
        .chain(user_only_counts.keys())
        .copied()
        .collect();
    for control in controls {
        if !listed.contains(control.as_str()) {
            found.push(format!(
                "+ {surface}::{control} is out of reach of the Manager. Name its action in \"reachable\", or the reason \
                 to keep it with the user in \"USER_ONLY_SURFACES\""
            ));
        }
    }
    for name in listed {
        let in_reachable = reachable_counts.get(name).copied().unwrap_or(0);
        let in_user_only = user_only_counts.get(name).copied().unwrap_or(0);
        if !controls.iter().any(|control| control == name) {
            found.push(format!("- {surface}::{name} no longer exists"));
        } else if in_reachable > 0 && in_user_only > 0 {
            found.push(format!(
                "{surface}::{name} is listed in both \"reachable\" and \"USER_ONLY_SURFACES\""
            ));
        } else if in_reachable + in_user_only > 1 {
            found.push(format!("{surface}::{name} is listed {} times", in_reachable + in_user_only));
        }
    }
    found
}

fn assert_none(problems: Vec<String>) {
    assert!(problems.is_empty(), "Update {MANIFEST} or bundled-plugins/manager:\n{}", problems.join("\n"));
}

/// The names that the Manager can pass as `field` of its views action, without those that open nothing.
fn view_names(field: &str) -> Vec<&'static str> {
    let (_, schema) = SURFACE.split_once("const viewsAction = defineRpc(").expect("views schema");
    enum_field(ts_statement_slice(schema), field).expect("view names")
}

/// Returns whether `source` contains an exact Rust string literal `"<needle>"` outside comments.
fn contains_rust_string_literal(source: &str, needle: &str) -> bool {
    let bytes = source.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(next) = skip_rust_comment(source, i) {
            i = next;
            continue;
        }
        if let Some(next) = skip_rust_literal(source, i) {
            if bytes[i] == b'"' && next >= i + 2 && &source[i + 1..next - 1] == needle {
                return true;
            }
            i = next;
            continue;
        }
        i += 1;
    }
    false
}

/// Extracts a single method body (`fn <name>(...) { ... }`) from `source`, skipping comments and literals.
fn method_body<'a>(source: &'a str, fn_name: &str) -> Option<&'a str> {
    let bytes = source.as_bytes();
    let needle = format!("fn {fn_name}");
    let mut i = 0;
    while i < bytes.len() {
        if let Some(next) = skip_rust_comment(source, i).or_else(|| skip_rust_literal(source, i)) {
            i = next;
            continue;
        }
        if source[i..].starts_with(&needle)
            && (i == 0 || !is_word_byte(bytes[i - 1]))
            && bytes.get(i + needle.len()).is_none_or(|&b| !is_word_byte(b))
        {
            let mut j = i + needle.len();
            while j < bytes.len() {
                if let Some(next) = skip_rust_comment(source, j).or_else(|| skip_rust_literal(source, j)) {
                    j = next;
                    continue;
                }
                if bytes[j] == b'{' {
                    let start = j;
                    let mut depth = 1_usize;
                    j += 1;
                    while j < bytes.len() && depth > 0 {
                        if let Some(next) =
                            skip_rust_comment(source, j).or_else(|| skip_rust_literal(source, j))
                        {
                            j = next;
                            continue;
                        }
                        match bytes[j] {
                            b'{' => depth += 1,
                            b'}' => depth -= 1,
                            _ => {}
                        }
                        j += 1;
                    }
                    return Some(&source[start..j]);
                } else if bytes[j] == b';' {
                    break;
                }
                j += 1;
            }
        }
        i += 1;
    }
    None
}

#[test]
fn every_control_is_reachable_or_user_only() {
    let (manifest, routes) = (manifest(), routes());
    let mut found = validate_manifest_structure(&manifest);
    assert_none(std::mem::take(&mut found));

    let surfaces: BTreeSet<&String> = ["reachable", "USER_ONLY_SURFACES"]
        .iter()
        .flat_map(|part| manifest[part].as_object().expect("surfaces").keys())
        .collect();
    for required in ["ask::Ask", "client/commands::UiCommand", "ui/command_center::Command", "ui/settings::SettingsAction"] {
        assert!(surfaces.iter().any(|surface| *surface == required), "{required} must be checked");
    }
    for (target, mapping) in manifest["settings"].as_object().expect("settings surfaces") {
        if !target.starts_with("settings.") {
            found.push(format!("{target}: \"settings\" key must start with \"settings.\""));
            continue;
        }
        let parts: Vec<&str> = mapping.as_str().map(|s| s.split_whitespace().collect()).unwrap_or_default();
        if parts.len() != 2 {
            found.push(format!("{target}: \"settings\" entry must be \"<action> <key>\""));
            continue;
        }
        let (action, key) = (parts[0], parts[1]);
        if !routes.contains(action) {
            found.push(format!("{target}: the Manager has no action {action}"));
        }
        if !settings::has_target(target) {
            found.push(format!("{target}: settings target points at nothing"));
        }
        if !super::settings::has_local_key(key) {
            found.push(format!("{target}: {key} is not a Manager setting"));
        }
    }
    for surface in surfaces {
        let Some((file, type_name)) = surface.split_once("::") else {
            found.push(format!("{surface}: expected \"file::Type\" surface key"));
            continue;
        };
        // These three are checked by opening them, below.
        if matches!(
            surface.as_str(),
            "state::ActiveView" | "state/explorer::ExplorerTab" | "ui/settings::SettingsSection"
        ) {
            continue;
        }
        let source = std::fs::read_to_string(source_root().join(format!("{file}.rs"))).unwrap_or_default();
        match members(&strip_test_modules(&source), type_name) {
            Some(controls) => found.extend(problems(&manifest, &routes, surface, &controls)),
            None => found.push(format!("- {surface} no longer exists")),
        }
    }
    assert_none(found);
}

#[test]
fn every_view_and_explorer_tab_opens_from_the_manager() {
    let manifest = manifest();
    let routes = routes();
    let mut found = Vec::new();

    let names = view_names("view");
    let mut opened = Vec::new();
    for name in &names {
        match parse_active_view(name) {
            Some(view) => opened.push(view),
            None => found.push(format!("manager_views_action view \"{name}\" opens nothing")),
        }
    }
    let others: Vec<String> = ActiveView::ALL
        .into_iter()
        .filter(|view| !opened.contains(view))
        .map(|view| format!("{view:?}"))
        .collect();
    found.extend(problems(&manifest, &routes, "state::ActiveView", &others));

    let names = view_names("tab");
    let mut opened_tabs = Vec::new();
    for name in &names {
        match parse_explorer_tab(name) {
            Some(tab) => opened_tabs.push(format!("{tab:?}")),
            None => found.push(format!("manager_views_action tab \"{name}\" opens nothing")),
        }
    }
    assert!(opened_tabs.contains(&format!("{:?}", ExplorerTab::Files)));
    let source = std::fs::read_to_string(source_root().join("state/explorer.rs")).expect("state/explorer.rs");
    let tabs = members(&strip_test_modules(&source), "ExplorerTab").expect("ExplorerTab");
    let others: Vec<String> = tabs.into_iter().filter(|tab| !opened_tabs.contains(tab)).collect();
    found.extend(problems(&manifest, &routes, "state/explorer::ExplorerTab", &others));
    assert_none(found);
}

#[test]
fn every_settings_page_is_in_the_settings_guide() {
    let mut found = Vec::new();
    let sections = ts_string_fields(SETTINGS_GUIDE, "settingsSection");
    let mut guided = Vec::new();
    for name in &sections {
        match settings::named_page(name) {
            Some(label) => guided.push(label),
            None => found.push(format!("settingsSection \"{name}\" in settings-guide.ts opens nothing")),
        }
    }
    let others: Vec<String> = settings::page_labels().filter(|page| !guided.contains(page)).map(str::to_owned).collect();
    found.extend(problems(&manifest(), &routes(), "ui/settings::SettingsSection", &others));
    for target in ts_string_fields(SETTINGS_GUIDE, "pingTarget")
        .into_iter()
        .filter(|target| target.starts_with("settings."))
    {
        if !settings::has_target(target) {
            found.push(format!("pingTarget \"{target}\" of settings-guide.ts points at nothing"));
        }
    }
    assert_none(found);
}

/// A new menu or page has an enum of its own, which needs an entry too.
#[test]
fn every_enum_of_controls_has_an_entry() {
    fn visit(folder: &Path, found: &mut BTreeSet<String>) {
        for entry in std::fs::read_dir(folder).expect("source folder").flatten() {
            let path = entry.path();
            if path.is_dir() {
                if !path.ends_with("tests") {
                    visit(&path, found);
                }
                continue;
            }
            if path.extension().is_none_or(|extension| extension != "rs") {
                continue;
            }
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
            if stem == "tests" || stem.ends_with("_tests") {
                continue;
            }
            let file = path.strip_prefix(source_root()).expect("source path").with_extension("");
            let file = file.to_string_lossy().replace('\\', "/");
            let source = std::fs::read_to_string(&path).expect("source file");
            scan_control_enums(&source, &file, found);
        }
    }
    let mut found = BTreeSet::new();
    visit(&source_root().join("ui"), &mut found);
    assert!(found.contains("ui/tabs::Action"));

    let (manifest, routes) = (manifest(), routes());
    assert_none(validate_manifest_structure(&manifest));
    let pages = manifest["PAGE_CONTROLS"].as_object().expect("PAGE_CONTROLS");
    let mut wrong = Vec::new();
    for name in &found {
        let listed = ["reachable", "USER_ONLY_SURFACES"].iter().any(|part| manifest[part].get(name).is_some());
        if !listed && !pages.contains_key(name) {
            wrong.push(format!("+ {name} is a new set of controls. List them, or say in \"PAGE_CONTROLS\" how the Manager does the same"));
        }
        if listed && pages.contains_key(name) {
            wrong.push(format!("{name} is listed in both \"PAGE_CONTROLS\" and \"reachable\"/\"USER_ONLY_SURFACES\""));
        }
    }
    for (name, reason) in pages {
        if !found.contains(name) {
            wrong.push(format!("- {name} no longer exists"));
        }
        let Some(reason) = reason.as_str().filter(|text| !text.trim().is_empty()) else {
            wrong.push(format!("{name}: PAGE_CONTROLS has no reason"));
            continue;
        };
        for tool in reason.split(|c| !is_word(c)).filter(|word| word.starts_with("manager_")) {
            if !routes.contains(tool) {
                wrong.push(format!("{name}: the Manager has no tool {tool}"));
            }
        }
    }
    assert_none(wrong);
}

/// The window refuses an action that only the plugin knows.
#[test]
fn every_window_action_of_the_plugin_has_a_handler() {
    let surface_rs = strip_test_modules(include_str!("surface.rs"));
    let builtin_rs = strip_test_modules(include_str!("surface/builtin.rs"));
    let plugin_rs = strip_test_modules(include_str!("plugin_actions.rs"));
    let org_rs = strip_test_modules(include_str!("organization.rs"));
    let microvm_rs = strip_test_modules(include_str!("microvm.rs"));
    let resources_rs = strip_test_modules(include_str!("resources.rs"));

    let views_handler = format!(
        "{}\n{}",
        method_body(&surface_rs, "manager_views").expect("manager_views in surface.rs"),
        method_body(&surface_rs, "manager_arena").expect("manager_arena in surface.rs"),
    );
    let layout_handler = format!(
        "{}\n{}\n{}",
        method_body(&surface_rs, "manager_layout").expect("manager_layout in surface.rs"),
        method_body(&surface_rs, "manager_layout_chrome").expect("manager_layout_chrome in surface.rs"),
        org_rs
    );
    let browser_handler = method_body(&surface_rs, "manager_browser").expect("manager_browser in surface.rs");
    let accounts_handler = method_body(&surface_rs, "manager_accounts").expect("manager_accounts in surface.rs");

    let domains: [(&str, &str); 8] = [
        ("builtin_action.", builtin_rs.as_str()),
        ("views_action.", views_handler.as_str()),
        ("layout_action.", layout_handler.as_str()),
        ("browser_action.", browser_handler),
        ("subscriptions_action.", accounts_handler),
        ("plugin_actions.", plugin_rs.as_str()),
        ("microvm_action.", microvm_rs.as_str()),
        ("resource_action.", resources_rs.as_str()),
    ];

    let missing: Vec<String> = routes()
        .into_iter()
        .filter_map(|route| {
            let suffix = route.strip_prefix("manager_")?;
            let (_, handler) = domains.iter().find(|(prefix, _)| suffix.starts_with(prefix))?;
            let (_, action) = route.split_once('.')?;
            (!contains_rust_string_literal(handler, action))
                .then(|| format!("{route} has no handler in src/manager"))
        })
        .collect();
    assert_none(missing);
}

#[test]
fn a_control_without_an_entry_is_reported() {
    let source = "pub(crate) enum Demo {\n    /// Opens, and closes.\n    Open { id: String, at: Option<(u8, u8)> },\n    \
        #[cfg(any(unix, windows))]\n    Secret(HashMap<String, u8>),\n    UnreachableSurface,\n}\nenum Other { One }";
    let controls = members(source, "Demo").unwrap();
    assert_eq!(controls, ["Open", "Secret", "UnreachableSurface"]);
    assert_eq!(members(source, "Other").unwrap(), ["One"]);
    assert_eq!(members(source, "Dem"), None);

    let routes = BTreeSet::from(["manager_views_action.open_view".to_owned()]);
    let mut manifest = serde_json::json!({
        "reachable": {"demo::Demo": {"manager_views_action.open_view": "Open"}},
        "USER_ONLY_SURFACES": {"demo::Demo": {"Secret": "Holds a password."}},
    });
    let found = problems(&manifest, &routes, "demo::Demo", &controls);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("+ demo::Demo::UnreachableSurface is out of reach of the Manager."));
    assert!(problems(&manifest, &routes, "demo::Demo", &controls[..2]).is_empty());

    manifest["USER_ONLY_SURFACES"]["demo::Demo"]["Secret"] = "".into();
    manifest["reachable"]["demo::Demo"]["manager_views_action.gone"] = "Removed".into();
    let found = problems(&manifest, &routes, "demo::Demo", &controls[..2]).join("\n");
    assert!(found.contains("Secret: USER_ONLY_SURFACES has no reason"), "{found}");
    assert!(found.contains("the Manager has no action manager_views_action.gone"), "{found}");
    assert!(found.contains("- demo::Demo::Removed no longer exists"), "{found}");

    let routes = self::routes();
    for route in [
        "manager_set_setting",
        "manager_ui_action.open_view",
        "manager_schedule_action.run_once",
        "manager_inbox_action.mark_read",
        "manager_views_action.open_view",
        "manager_plugin_actions.compile",
        "manager_plugin_summaries.list",
        "manager_plugin_summaries.read",
    ] {
        assert!(routes.contains(route), "{route} was not read from the plugin");
    }
}

#[test]
fn parser_handles_comments_arrows_strings_and_test_modules() {
    let tricky = r#"
// enum Demo { FakeFromLineComment }
/* enum Demo { /* nested */ FakeFromBlockComment } */
struct TupleOnly(u8);
fn unrelated() { let _ = "enum Demo { FakeFromString }"; }

pub enum Demo<'a, T>
where
    T: Clone,
{
    #[doc = "handles a -> b, [brackets], and } braces"]
    #[serde(rename = "a,b")]
    Callback(fn(u8, &'a str) -> Option<Vec<T>>),
    /// Block comment inside body /* , } */
    Shifted = 1 << 2,
    LiteralChar(char),
    Plain,
}

#[cfg(test)]
mod tests;

pub(in crate::ui) enum RealMenu {
    Item,
}

#[cfg(test)]
mod tests {
    enum Page {
        HiddenInTests,
    }
}

#[cfg(all(test, feature = "bench"))]
mod bench_tests {
    enum BenchAction {
        HiddenInBenchTests,
    }
}
"#;
    assert_eq!(members(tricky, "TupleOnly"), None);
    assert_eq!(
        members(tricky, "Demo").unwrap(),
        ["Callback", "Shifted", "LiteralChar", "Plain"]
    );

    // Escaped char literals ('\'' and '\\') and C-strings must not corrupt tokenization.
    let escaped = r##"
fn quotes() {
    let _ = '\'';
    let _ = '\\';
    let _ = c"enum FakeAction { One }";
    let _ = cr#"enum FakeTab { Two }"#;
}
enum RealAction {
    First,
    Second,
}
"##;
    assert_eq!(members(escaped, "RealAction").unwrap(), ["First", "Second"]);
    let mut escaped_enums = BTreeSet::new();
    scan_control_enums(escaped, "ui/escaped", &mut escaped_enums);
    assert_eq!(escaped_enums, BTreeSet::from(["ui/escaped::RealAction".to_owned()]));

    let mut enums = BTreeSet::new();
    // Comments with `) enum FakeAction` and inline #[cfg(test)] / #[cfg(all(test, ...))] mods must be ignored.
    let with_noise = format!("{tricky}\n// ) enum FakeAction\n/* ) enum FakeTab */\n");
    scan_control_enums(&with_noise, "ui/sample", &mut enums);
    assert!(enums.contains("ui/sample::RealMenu"), "{enums:?}");
    assert!(!enums.contains("ui/sample::Page"), "{enums:?}");
    assert!(!enums.contains("ui/sample::BenchAction"), "{enums:?}");
    assert!(!enums.contains("ui/sample::FakeAction"), "{enums:?}");
    assert!(!enums.contains("ui/sample::FakeTab"), "{enums:?}");

    // enum_field ignores comments, strings, suffix collisions, and non-enum fields of the same name.
    let ts = r#"
        // action: z.enum(["from_line_comment"]),
        /* action: z.enum(["from_block_comment"]), */
        const note = 'action: z.enum(["from_string"])';
        subaction: z.enum(["wrong"]),
        action: z.string(),
        action : z
          .enum([
            "first", // comment with ] and "ignored"
            'second',
          ]),
    "#;
    assert_eq!(enum_field(ts, "action"), Some(vec!["first", "second"]));

    // ts_string_fields skips comments and reads both single- and double-quoted values.
    let guide = r#"
        // settingsSection: "commented_out",
        /* settingsSection: "block_commented", */
        { settingsSection: "appearance", pingTarget: 'settings.theme' },
        { settingsSection: 'voice', pingTarget: null },
    "#;
    assert_eq!(ts_string_fields(guide, "settingsSection"), vec!["appearance", "voice"]);
    assert_eq!(ts_string_fields(guide, "pingTarget"), vec!["settings.theme"]);

    // contains_rust_string_literal ignores comments and escaped quotes inside other strings.
    let handler = r#"
        // "commented_action"
        let msg = "cannot run \"escaped_action\"";
        match action { "real_action" => {} _ => {} }
    "#;
    assert!(contains_rust_string_literal(handler, "real_action"));
    assert!(!contains_rust_string_literal(handler, "commented_action"));
    assert!(!contains_rust_string_literal(handler, "escaped_action"));
}

#[test]
fn validation_catches_empty_routes_overlap_and_bad_sections() {
    let routes = BTreeSet::from(["manager_views_action.open_view".to_owned()]);
    let manifest = serde_json::json!({
        "settings": {},
        "reachable": {
            "demo::Demo": {
                "manager_views_action.open_view": "   ",
            }
        },
        "USER_ONLY_SURFACES": {
            "demo::Demo": {
                "Open": "User only.",
            }
        },
        "PAGE_CONTROLS": {},
        "extra": {},
    });
    let structure = validate_manifest_structure(&manifest);
    assert!(
        structure.iter().any(|msg| msg.contains("unknown top-level section \"extra\"")),
        "{structure:?}"
    );

    let found = problems(&manifest, &routes, "demo::Demo", &["Open".to_owned()]);
    assert!(
        found.iter().any(|msg| msg.contains("lists no controls")),
        "{found:?}"
    );

    let empty_surface = serde_json::json!({
        "reachable": {"demo::Demo": {}},
        "USER_ONLY_SURFACES": {"demo::Demo": {}},
    });
    let found = problems(&empty_surface, &routes, "demo::Demo", &[]);
    assert!(
        found.iter().any(|msg| msg.contains("\"reachable\" entry is empty")),
        "{found:?}"
    );
    assert!(
        found.iter().any(|msg| msg.contains("\"USER_ONLY_SURFACES\" entry is empty")),
        "{found:?}"
    );

    let overlap = serde_json::json!({
        "reachable": {"demo::Demo": {"manager_views_action.open_view": "Open"}},
        "USER_ONLY_SURFACES": {"demo::Demo": {"Open": "Duplicate."}},
    });
    let found = problems(&overlap, &routes, "demo::Demo", &["Open".to_owned()]);
    assert!(
        found.iter().any(|msg| msg.contains("both \"reachable\" and \"USER_ONLY_SURFACES\"")),
        "{found:?}"
    );
}
