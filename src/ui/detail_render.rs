//! Rich formatting, syntax highlighting, Markdown rendering, and bounded cross-frame caching
//! for tool-call inputs, outputs, and Block Details content.

use crate::markdown::{CachedMarkdown, MdStyle, line_height};
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::timeline::DetailStyle;
use crate::ui::widgets::{
    Tone, badge, cached_no_wrap_galley, frame_ctx_uid, frame_render_metrics, label_at, muted,
    paint_text_fades, paint_truncated_text, row_galley_top,
};
use egui::{
    Color32, CornerRadius, FontFamily, FontId, Galley, Margin, Pos2, Rangef, Stroke, TextFormat, Ui,
    Vec2, text::LayoutJob,
};
use fastframe_fonts::Weight;
use serde_json::Value;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;
use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};

/// Payloads larger than this skip JSON parsing on the UI thread and fall back to line-capped text.
pub const MAX_JSON_BYTES: usize = 64 * 1024;
/// Maximum lines shown per formatted/raw detail block.
pub const MAX_DETAIL_LINES: usize = 400;

const CACHE_MAX_ENTRIES: usize = 64;
const CACHE_MAX_BYTES: usize = 512 * 1024;

/// Semantic token kinds produced by [`lex_json`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JsonToken {
    Key,
    String,
    Number,
    Bool,
    Null,
    Punct,
    Plain,
}

impl JsonToken {
    pub const ALL: [Self; 7] = [
        Self::Key,
        Self::String,
        Self::Number,
        Self::Bool,
        Self::Null,
        Self::Punct,
        Self::Plain,
    ];
}

/// Token kind and byte range within a JSON string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonSpan {
    pub range: Range<usize>,
    pub token: JsonToken,
}

/// Pretty-printed JSON, truncation flag, and theme-independent token spans.
#[derive(Clone, Debug)]
pub struct ParsedJson {
    pub pretty: Arc<str>,
    pub truncated: bool,
    pub spans: Arc<[JsonSpan]>,
}

/// How a structured field value should be rendered in formatted mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldValueKind {
    Json,
    Markdown,
    Scalar,
    Plain,
}

/// Byte ranges of one parsed `key: value` field inside its source text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldSpan {
    pub key: Range<usize>,
    pub value: Range<usize>,
    pub kind: FieldValueKind,
}

/// High-level format chosen for a tool input or output block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockFormat {
    Raw,
    Json,
    Fields,
    Markdown,
    Plain,
}

impl BlockFormat {
    pub const fn badge(self) -> Option<&'static str> {
        match self {
            Self::Json => Some("JSON"),
            Self::Markdown => Some("Markdown"),
            Self::Raw | Self::Fields | Self::Plain => None,
        }
    }
}

/// Counters for deterministic unit tests of cache hits, misses, and invalidation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub json_parses: u64,
    pub json_parse_hits: u64,
    pub field_parses: u64,
    pub field_parse_hits: u64,
    pub md_parses: u64,
    pub md_hits: u64,
    pub galley_builds: u64,
    pub galley_hits: u64,
}

/// Resolves a [`JsonToken`] to a semantic [`Palette`] color with guaranteed contrast on `bg`
/// (WCAG AA 4.5:1 on standard themes, AAA 7:1 on High Contrast themes).
pub fn json_token_color(token: JsonToken, p: &Palette, bg: Color32) -> Color32 {
    match token {
        JsonToken::Key => p.status_text(p.dot_running, bg),
        JsonToken::String => p.status_text(p.status_success, bg),
        JsonToken::Number => p.status_text(p.status_warning, bg),
        JsonToken::Bool => p.status_text(p.status_merged, bg),
        JsonToken::Null => p.status_text(p.status_danger, bg),
        JsonToken::Punct => p.status_text(p.foreground_extra_muted, bg),
        JsonToken::Plain => p.status_text(p.foreground, bg),
    }
}

/// All palette colors read while shaping a JSON, command, or raw detail galley.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct DetailPaletteKey {
    eink: bool,
    bg: Color32,
    key: Color32,
    string: Color32,
    number: Color32,
    bool_color: Color32,
    null_color: Color32,
    punct: Color32,
    json_plain: Color32,
    plain: Color32,
    accent: Color32,
}

impl DetailPaletteKey {
    fn new(p: &Palette, bg: Color32, plain: Color32) -> Self {
        Self {
            eink: p.eink,
            bg,
            key: json_token_color(JsonToken::Key, p, bg),
            string: json_token_color(JsonToken::String, p, bg),
            number: json_token_color(JsonToken::Number, p, bg),
            bool_color: json_token_color(JsonToken::Bool, p, bg),
            null_color: json_token_color(JsonToken::Null, p, bg),
            punct: json_token_color(JsonToken::Punct, p, bg),
            json_plain: json_token_color(JsonToken::Plain, p, bg),
            plain,
            accent: p.status_text(p.accent_bright, bg),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum GalleyMode {
    Json,
    Raw,
    Command,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct DetailGalleyKey {
    text: Box<str>,
    mode: GalleyMode,
    palette: DetailPaletteKey,
    font_size_bits: u32,
    wrap_width_px: u32,
    ppp_bits: u32,
    atlas_resets: u32,
    ctx_uid: u64,
    max_lines: usize,
}

/// Two-generation bounded map capped by both entry count and estimated byte weight.
struct BoundedMap<K, V> {
    new: HashMap<K, (V, usize)>,
    old: HashMap<K, (V, usize)>,
    bytes: usize,
    max_entries: usize,
    max_bytes: usize,
}

impl<K: Eq + Hash, V: Clone> BoundedMap<K, V> {
    fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            new: HashMap::new(),
            old: HashMap::new(),
            bytes: 0,
            max_entries,
            max_bytes,
        }
    }

    fn get<Q: ?Sized + Hash + Eq>(&mut self, key: &Q) -> Option<V>
    where
        K: std::borrow::Borrow<Q>,
    {
        if let Some((val, _)) = self.new.get(key) {
            return Some(val.clone());
        }
        let (owned_key, (val, weight)) = self.old.remove_entry(key)?;
        let out = val.clone();
        self.insert(owned_key, val, weight);
        Some(out)
    }

    fn insert(&mut self, key: K, value: V, weight: usize) {
        let weight = weight.max(1);
        if weight > self.max_bytes {
            return;
        }
        if self.new.len() >= self.max_entries || self.bytes.saturating_add(weight) > self.max_bytes {
            self.old = std::mem::take(&mut self.new);
            self.bytes = 0;
            // Enforce strict total cap across generations when large values arrive.
            if self.old.len() > self.max_entries {
                self.old.clear();
            }
        }
        self.bytes = self.bytes.saturating_add(weight);
        self.new.insert(key, (value, weight));
    }

    fn len(&self) -> usize {
        self.new.len() + self.old.len()
    }

    fn clear(&mut self) {
        self.new.clear();
        self.old.clear();
        self.bytes = 0;
    }
}

struct DetailCache {
    json_parsed: BoundedMap<(Box<str>, usize), Option<Arc<ParsedJson>>>,
    fields_parsed: BoundedMap<(Box<str>, bool), Option<Arc<[FieldSpan]>>>,
    markdown_docs: BoundedMap<Box<str>, Arc<Mutex<CachedMarkdown>>>,
    galleys: BoundedMap<DetailGalleyKey, (Arc<Galley>, bool)>,
    stats: CacheStats,
}

impl DetailCache {
    fn new() -> Self {
        Self {
            json_parsed: BoundedMap::new(CACHE_MAX_ENTRIES, CACHE_MAX_BYTES),
            fields_parsed: BoundedMap::new(CACHE_MAX_ENTRIES, CACHE_MAX_BYTES / 2),
            markdown_docs: BoundedMap::new(CACHE_MAX_ENTRIES, CACHE_MAX_BYTES),
            galleys: BoundedMap::new(CACHE_MAX_ENTRIES, CACHE_MAX_BYTES),
            stats: CacheStats::default(),
        }
    }

    fn clear(&mut self) {
        self.json_parsed.clear();
        self.fields_parsed.clear();
        self.markdown_docs.clear();
        self.galleys.clear();
        self.stats = CacheStats::default();
    }
}

thread_local! {
    static DETAIL_CACHE: RefCell<DetailCache> = RefCell::new(DetailCache::new());
}

#[cfg(test)]
pub fn cache_stats() -> CacheStats {
    DETAIL_CACHE.with(|c| c.borrow().stats)
}

#[cfg(test)]
pub fn clear_cache() {
    DETAIL_CACHE.with(|c| c.borrow_mut().clear());
}

#[cfg(test)]
pub fn cache_entry_counts() -> (usize, usize, usize, usize) {
    DETAIL_CACHE.with(|c| {
        let c = c.borrow();
        (
            c.json_parsed.len(),
            c.fields_parsed.len(),
            c.markdown_docs.len(),
            c.galleys.len(),
        )
    })
}

/// First `max` lines of `text` and whether lines were omitted.
pub fn first_lines(text: &str, max: usize) -> (&str, bool) {
    if max == 0 {
        return ("", !text.is_empty());
    }
    match text.match_indices('\n').nth(max - 1) {
        Some((at, _)) if at + 1 < text.len() => (&text[..at], true),
        _ => (text.trim_end_matches('\n'), false),
    }
}

/// Quick byte check for whether `text` could be a JSON object or array within [`MAX_JSON_BYTES`].
/// `text` with its tabs as spaces: 4 for each one that indents a line, and up to the next multiple
/// of 8 after other text, which lines up the columns of a command's output as in a terminal.
fn with_tab_stops(text: &str) -> Cow<'_, str> {
    if !text.contains('\t') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 32);
    let mut column = 0;
    let mut is_indent = true;
    for c in text.chars() {
        match c {
            '\n' => (column, is_indent) = (0, true),
            '\t' => {
                let next = if is_indent { column + 4 } else { (column / 8 + 1) * 8 };
                out.extend(std::iter::repeat_n(' ', next - column));
                column = next;
                continue;
            }
            _ => {
                column += 1;
                is_indent &= c == ' ';
            }
        }
        out.push(c);
    }
    Cow::Owned(out)
}

fn looks_like_json_container(trimmed: &str) -> bool {
    if trimmed.len() < 2 || trimmed.len() > MAX_JSON_BYTES {
        return false;
    }
    let bytes = trimmed.as_bytes();
    matches!(
        (bytes[0], bytes[bytes.len() - 1]),
        (b'{', b'}') | (b'[', b']')
    )
}

/// Parses a JSON object or array (within [`MAX_JSON_BYTES`]), pretty-prints it, truncates to
/// `max_lines`, and lexes syntax-highlighting token spans.
pub fn try_parse_and_pretty_json(text: &str, max_lines: usize) -> Option<ParsedJson> {
    let trimmed = text.trim();
    if !looks_like_json_container(trimmed) {
        return None;
    }
    let value: Value = serde_json::from_str(trimmed).ok()?;
    if !matches!(value, Value::Object(_) | Value::Array(_)) {
        return None;
    }
    let pretty_full = serde_json::to_string_pretty(&value).ok()?;
    let (visible, truncated) = first_lines(&pretty_full, max_lines);
    let spans = lex_json(visible);
    Some(ParsedJson {
        pretty: Arc::from(visible),
        truncated,
        spans: Arc::from(spans),
    })
}

/// Cached lookup for [`try_parse_and_pretty_json`]. Caches negative results too so malformed JSON
/// is not re-parsed on subsequent frames.
pub fn cached_parsed_json(text: &str, max_lines: usize) -> Option<Arc<ParsedJson>> {
    let trimmed = text.trim();
    if !looks_like_json_container(trimmed) {
        return None;
    }
    DETAIL_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        let lookup_key = (Box::<str>::from(trimmed), max_lines);
        if let Some(hit) = cache.json_parsed.get(&lookup_key) {
            cache.stats.json_parse_hits += 1;
            return hit;
        }
        cache.stats.json_parses += 1;
        let parsed = try_parse_and_pretty_json(trimmed, max_lines).map(Arc::new);
        let weight = trimmed.len() + parsed.as_ref().map_or(0, |p| p.pretty.len());
        cache.json_parsed.insert(lookup_key, parsed.clone(), weight);
        parsed
    })
}

/// Single-pass byte lexer for JSON text. Distinguishes object keys from string values by peeking
/// past ASCII whitespace after each closing quote for `:`.
pub fn lex_json(text: &str) -> Vec<JsonSpan> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut spans: Vec<JsonSpan> = Vec::new();

    let push_span = |spans: &mut Vec<JsonSpan>, range: Range<usize>, token: JsonToken| {
        if range.is_empty() {
            return;
        }
        if let Some(last) = spans.last_mut()
            && last.token == token
            && last.range.end == range.start
        {
            last.range.end = range.end;
            return;
        }
        spans.push(JsonSpan { range, token });
    };

    while i < len {
        let b = bytes[i];
        match b {
            b' ' | b'\t' | b'\r' | b'\n' => {
                let start = i;
                i += 1;
                while i < len && matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n') {
                    i += 1;
                }
                push_span(&mut spans, start..i, JsonToken::Plain);
            }
            b'{' | b'}' | b'[' | b']' | b':' | b',' => {
                push_span(&mut spans, i..i + 1, JsonToken::Punct);
                i += 1;
            }
            b'"' => {
                let start = i;
                i += 1;
                while i < len {
                    match bytes[i] {
                        b'\\' => {
                            i += 1;
                            if i < len {
                                i += 1;
                            }
                        }
                        b'"' => {
                            i += 1;
                            break;
                        }
                        _ => i += 1,
                    }
                }
                let mut peek = i;
                while peek < len && matches!(bytes[peek], b' ' | b'\t' | b'\r' | b'\n') {
                    peek += 1;
                }
                let token = if peek < len && bytes[peek] == b':' {
                    JsonToken::Key
                } else {
                    JsonToken::String
                };
                push_span(&mut spans, start..i, token);
            }
            b'-' | b'0'..=b'9' => {
                let start = i;
                if bytes[i] == b'-' {
                    i += 1;
                }
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i < len && bytes[i] == b'.' {
                    i += 1;
                    while i < len && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                if i < len && matches!(bytes[i], b'e' | b'E') {
                    i += 1;
                    if i < len && matches!(bytes[i], b'+' | b'-') {
                        i += 1;
                    }
                    while i < len && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                push_span(&mut spans, start..i, JsonToken::Number);
            }
            b't' if bytes[i..].starts_with(b"true")
                && !bytes.get(i + 4).is_some_and(u8::is_ascii_alphanumeric) =>
            {
                push_span(&mut spans, i..i + 4, JsonToken::Bool);
                i += 4;
            }
            b'f' if bytes[i..].starts_with(b"false")
                && !bytes.get(i + 5).is_some_and(u8::is_ascii_alphanumeric) =>
            {
                push_span(&mut spans, i..i + 5, JsonToken::Bool);
                i += 5;
            }
            b'n' if bytes[i..].starts_with(b"null")
                && !bytes.get(i + 4).is_some_and(u8::is_ascii_alphanumeric) =>
            {
                push_span(&mut spans, i..i + 4, JsonToken::Null);
                i += 4;
            }
            _ => {
                let start = i;
                // Advance one full UTF-8 character.
                let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
                i += ch_len;
                push_span(&mut spans, start..i, JsonToken::Plain);
            }
        }
    }

    spans
}

/// Builds a syntax-highlighted [`LayoutJob`] for pretty-printed JSON using [`Palette`] colors.
pub fn build_json_layout_job(
    pretty: &str,
    spans: &[JsonSpan],
    p: &Palette,
    bg: Color32,
    font_size: f32,
    wrap_width: f32,
) -> LayoutJob {
    let base = TextFormat {
        font_id: FontId::new(font_size, FontFamily::Monospace),
        color: json_token_color(JsonToken::Plain, p, bg),
        line_height: Some(line_height(font_size, 1.4)),
        ..Default::default()
    };
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width;
    let mut end = 0;
    for span in spans {
        if span.range.start > end {
            job.append(&pretty[end..span.range.start], 0.0, base.clone());
        }
        let color = json_token_color(span.token, p, bg);
        let font_id = if p.eink && span.token == JsonToken::Key {
            crate::mono_font::face(font_size, true, false)
        } else {
            base.font_id.clone()
        };
        job.append(
            &pretty[span.range.clone()],
            0.0,
            TextFormat { font_id, color, ..base.clone() },
        );
        end = span.range.end;
    }
    if end < pretty.len() {
        job.append(&pretty[end..], 0.0, base);
    }
    job
}

/// Field names whose multi-line text values are natural-language prose/prompts.
pub fn is_prose_field_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "prompt"
            | "initialprompt"
            | "initial_prompt"
            | "systemprompt"
            | "system_prompt"
            | "userprompt"
            | "user_prompt"
            | "message"
            | "description"
            | "text"
            | "content"
            | "body"
            | "summary"
            | "instructions"
            | "reason"
            | "note"
            | "notes"
            | "comment"
            | "plan"
            | "brief"
            | "feedback"
            | "question"
            | "answer"
            | "explanation"
    )
}

/// True if `text` contains recognizable Markdown constructs (bold, italic, inline code, headings,
/// fenced code blocks, lists, links, or blockquotes) while avoiding false positives on globs,
/// paths, UUIDs, and CLI flags.
pub fn looks_like_markdown(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let multi_line = trimmed.contains('\n');
    let mut has_fence = false;

    for line in trimmed.lines() {
        let stripped = line.trim_start_matches(' ');
        let leading_spaces = line.len() - stripped.len();
        if leading_spaces <= 3 && (stripped.starts_with("```") || stripped.starts_with("~~~")) {
            has_fence = true;
            break;
        }
        // ATX headings: `# Title` .. `###### Title`.
        let hashes = stripped.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes)
            && stripped.as_bytes().get(hashes) == Some(&b' ')
            && !stripped[hashes + 1..].trim().is_empty()
        {
            return true;
        }
        if multi_line {
            // Unordered lists (`- item`, `* item`), avoiding `--flag` / `---`.
            if let Some(rest) = stripped.strip_prefix("- ").or_else(|| stripped.strip_prefix("* "))
                && !rest.trim().is_empty()
                && !rest.starts_with('-')
                && !rest.starts_with('*')
            {
                return true;
            }
            // Ordered lists (`1. item`).
            let digits = stripped.bytes().take_while(u8::is_ascii_digit).count();
            if (1..=3).contains(&digits)
                && stripped[digits..].starts_with(". ")
                && !stripped[digits + 2..].trim().is_empty()
            {
                return true;
            }
            // Blockquotes (`> quote`).
            if let Some(rest) = stripped.strip_prefix("> ")
                && !rest.trim().is_empty()
            {
                return true;
            }
        }
        if line_has_inline_markdown(line) {
            return true;
        }
    }
    has_fence
}

fn line_has_inline_markdown(line: &str) -> bool {
    has_bold_span(line)
        || has_inline_code_span(line)
        || has_italic_span(line)
        || has_markdown_link(line)
}

fn has_bold_span(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i + 4 <= bytes.len() {
        if bytes[i] == b'*' && bytes[i + 1] == b'*' {
            let after_open = bytes[i + 2];
            if !after_open.is_ascii_whitespace() && after_open != b'*' && after_open != b'/' {
                let mut j = i + 3;
                while j + 1 < bytes.len() {
                    if bytes[j] == b'*' && bytes[j + 1] == b'*' {
                        let before_close = bytes[j - 1];
                        if !before_close.is_ascii_whitespace()
                            && before_close != b'*'
                            && before_close != b'/'
                        {
                            return true;
                        }
                        break;
                    }
                    j += 1;
                }
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    false
}

fn has_inline_code_span(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i + 1;
            if let Some(rel_end) = bytes[start..].iter().position(|&b| b == b'`') {
                if rel_end > 0 && bytes[start..start + rel_end].iter().any(|b| !b.is_ascii_whitespace()) {
                    return true;
                }
                i = start + rel_end + 1;
                continue;
            }
            return false;
        }
        i += 1;
    }
    false
}

fn has_italic_span(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == b'*' {
            let prev = i.checked_sub(1).map(|p| bytes[p]);
            let next = bytes[i + 1];
            let valid_open = prev.is_none_or(|b| !b.is_ascii_alphanumeric() && b != b'*' && b != b'/')
                && next.is_ascii_alphanumeric();
            if valid_open {
                let mut j = i + 2;
                while j < bytes.len() {
                    if bytes[j] == b'*' {
                        let before = bytes[j - 1];
                        let after = bytes.get(j + 1).copied();
                        if !before.is_ascii_whitespace()
                            && before != b'*'
                            && after.is_none_or(|b| !b.is_ascii_alphanumeric() && b != b'*')
                        {
                            return true;
                        }
                        break;
                    }
                    j += 1;
                }
            }
        }
        i += 1;
    }
    false
}

fn has_markdown_link(line: &str) -> bool {
    let mut rest = line;
    while let Some(open) = rest.find('[') {
        let after_open = &rest[open + 1..];
        let Some(mid) = after_open.find("](") else {
            return false;
        };
        let label = &after_open[..mid];
        let after_mid = &after_open[mid + 2..];
        if let Some(close) = after_mid.find(')') {
            let target = &after_mid[..close];
            if !label.trim().is_empty()
                && !label.contains('[')
                && !target.is_empty()
                && !target.chars().any(char::is_whitespace)
                && (target.starts_with("http://")
                    || target.starts_with("https://")
                    || target.starts_with('/')
                    || target.starts_with("./")
                    || target.starts_with("../")
                    || target.starts_with('#')
                    || target.contains('.'))
            {
                return true;
            }
            rest = &after_mid[close + 1..];
        } else {
            return false;
        }
    }
    false
}

/// Checks if a column-0 line starts a `key:` or `key: value` structured field header.
/// Returns `(key_end_offset_in_line, value_start_offset_in_line)`.
fn parse_field_header(line: &str) -> Option<(usize, usize)> {
    let bytes = line.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    if !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return None;
    }
    let colon = bytes.iter().position(|&b| b == b':')?;
    if colon == 0 || colon > 48 {
        return None;
    }
    if !bytes[1..colon]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'$'))
    {
        return None;
    }
    let after = &bytes[colon + 1..];
    if after.is_empty() {
        Some((colon, colon + 1))
    } else if after[0] == b' ' {
        Some((colon, colon + 2))
    } else {
        None
    }
}

fn is_programmatic_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    if bytes[0].is_ascii_lowercase() || bytes[0] == b'_' {
        return true;
    }
    if key.contains('_') || key.contains('-') || key.contains('$') {
        return true;
    }
    // PascalCase like `CommandLine` / `StartLine` (uppercase after lowercase).
    bytes
        .windows(2)
        .any(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase())
}

fn update_json_depth(line: &str, depth: &mut i32) {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut in_str = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_str => {
                i += 2;
                continue;
            }
            b'"' => in_str = !in_str,
            b'{' | b'[' if !in_str => *depth += 1,
            b'}' | b']' if !in_str => *depth = (*depth - 1).max(0),
            _ => {}
        }
        i += 1;
    }
}

/// Parses structured `key: value` / `key:\nmultiline` tool payloads into field spans.
///
/// Returns `None` if `text` is a standalone JSON container, does not begin with a valid field
/// header, or (when `allow_single_field` is `false`) only has one non-programmatic header such as
/// `Error: ...`.
pub fn parse_structured_fields(text: &str, allow_single_field: bool) -> Option<Vec<FieldSpan>> {
    let trimmed = text.trim();
    if trimmed.is_empty() || looks_like_json_container(trimmed) {
        return None;
    }

    struct RawField {
        key: Range<usize>,
        value_start: usize,
        value_end: usize,
        multiline_prose: bool,
    }

    let mut fields: Vec<RawField> = Vec::new();
    let mut offset = 0usize;
    let mut in_fence: Option<u8> = None;
    let mut json_depth: i32 = 0;
    let mut first_key_upper = false;

    for raw_line in text.split('\n') {
        let line_start = offset;
        let line_no_cr = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let line_end = line_start + line_no_cr.len();
        offset += raw_line.len() + 1;

        if fields.is_empty() {
            if line_no_cr.trim().is_empty() {
                continue;
            }
            let (key_end, val_rel) = parse_field_header(line_no_cr)?;
            let key_str = &line_no_cr[..key_end];
            first_key_upper = key_str.as_bytes()[0].is_ascii_uppercase();
            let inline_val = &line_no_cr[val_rel..];
            let inline_trim = inline_val.trim();
            if inline_trim.starts_with('{') || inline_trim.starts_with('[') {
                update_json_depth(inline_val, &mut json_depth);
            }
            fields.push(RawField {
                key: line_start..line_start + key_end,
                value_start: line_start + val_rel,
                value_end: line_end,
                multiline_prose: val_rel == line_no_cr.len(),
            });
            continue;
        }

        // Never split inside fenced code blocks or unbalanced nested JSON.
        let stripped = line_no_cr.trim_start_matches(' ');
        let leading = line_no_cr.len() - stripped.len();
        if json_depth == 0 && leading <= 3 {
            if let Some(fence_ch) = in_fence {
                if stripped.bytes().take_while(|&b| b == fence_ch).count() >= 3
                    && stripped.trim_start_matches(fence_ch as char).trim().is_empty()
                {
                    in_fence = None;
                }
                fields.last_mut().unwrap().value_end = line_end;
                continue;
            } else if stripped.starts_with("```") {
                in_fence = Some(b'`');
                fields.last_mut().unwrap().value_end = line_end;
                continue;
            } else if stripped.starts_with("~~~") {
                in_fence = Some(b'~');
                fields.last_mut().unwrap().value_end = line_end;
                continue;
            }
        }

        if json_depth > 0 {
            update_json_depth(line_no_cr, &mut json_depth);
            fields.last_mut().unwrap().value_end = line_end;
            continue;
        }

        let in_prose = fields.last().is_some_and(|f| f.multiline_prose);
        if let Some((key_end, val_rel)) = parse_field_header(line_no_cr) {
            let key_str = &line_no_cr[..key_end];
            let inline_val = &line_no_cr[val_rel..];
            let accept = if !in_prose {
                true
            } else if is_programmatic_key(key_str) {
                true
            } else {
                first_key_upper && !inline_val.trim().is_empty()
            };
            if accept {
                let inline_trim = inline_val.trim();
                if inline_trim.starts_with('{') || inline_trim.starts_with('[') {
                    update_json_depth(inline_val, &mut json_depth);
                }
                fields.push(RawField {
                    key: line_start..line_start + key_end,
                    value_start: line_start + val_rel,
                    value_end: line_end,
                    multiline_prose: val_rel == line_no_cr.len(),
                });
                continue;
            }
        }

        let last = fields.last_mut().unwrap();
        if last.value_start > line_start {
            last.value_start = line_start;
        }
        last.value_end = line_end;
        if !last.multiline_prose && !line_no_cr.trim().is_empty() {
            last.multiline_prose = true;
        }
    }

    if fields.is_empty() {
        return None;
    }
    if !allow_single_field
        && fields.len() == 1
        && !is_programmatic_key(&text[fields[0].key.clone()])
    {
        return None;
    }

    let out = fields
        .into_iter()
        .map(|f| {
            // Trim leading/trailing newlines from the value range while keeping exact slices.
            let mut start = f.value_start.min(text.len());
            let mut end = f.value_end.min(text.len()).max(start);
            let slice = &text[start..end];
            let trimmed_start = slice.len() - slice.trim_start_matches(['\n', '\r']).len();
            start += trimmed_start;
            let slice = &text[start..end];
            let trimmed_end = slice.len() - slice.trim_end_matches(['\n', '\r']).len();
            end -= trimmed_end;
            let key_str = &text[f.key.clone()];
            let val_str = &text[start..end];
            let kind = classify_field_value(key_str, val_str);
            FieldSpan {
                key: f.key,
                value: start..end,
                kind,
            }
        })
        .collect();
    Some(out)
}

fn classify_field_value(key: &str, value: &str) -> FieldValueKind {
    let trimmed = value.trim();
    if looks_like_json_container(trimmed)
        && cached_parsed_json(trimmed, MAX_DETAIL_LINES).is_some()
    {
        return FieldValueKind::Json;
    }
    if looks_like_markdown(trimmed) || (is_prose_field_key(key) && trimmed.contains('\n')) {
        return FieldValueKind::Markdown;
    }
    if !trimmed.contains('\n') && trimmed.len() <= 120 {
        return FieldValueKind::Scalar;
    }
    FieldValueKind::Plain
}

fn cached_structured_fields(text: &str, allow_single_field: bool) -> Option<Arc<[FieldSpan]>> {
    let trimmed = text.trim();
    if trimmed.is_empty() || looks_like_json_container(trimmed) {
        return None;
    }
    DETAIL_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        let key = (Box::<str>::from(text), allow_single_field);
        if let Some(hit) = cache.fields_parsed.get(&key) {
            cache.stats.field_parse_hits += 1;
            return hit;
        }
        cache.stats.field_parses += 1;
        drop(cache);
        // Compute outside borrow since classify_field_value may query json_parsed.
        let parsed: Option<Arc<[FieldSpan]>> =
            parse_structured_fields(text, allow_single_field).map(Arc::from);
        let weight = text.len() + parsed.as_ref().map_or(0, |f| f.len() * 32);
        let mut cache = cell.borrow_mut();
        cache.fields_parsed.insert(key, parsed.clone(), weight);
        parsed
    })
}

pub fn cached_markdown_doc(text: &str) -> Arc<Mutex<CachedMarkdown>> {
    DETAIL_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(hit) = cache.markdown_docs.get(text) {
            cache.stats.md_hits += 1;
            return hit;
        }
        cache.stats.md_parses += 1;
        let doc = Arc::new(Mutex::new(CachedMarkdown::from_text(text.to_owned())));
        cache
            .markdown_docs
            .insert(Box::from(text), Arc::clone(&doc), text.len().saturating_mul(2));
        doc
    })
}

pub(crate) fn install_markdown_doc(doc: CachedMarkdown) {
    DETAIL_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.markdown_docs.get(doc.source.as_str()).is_none() {
            let key = Box::from(doc.source.as_str());
            let weight = doc.source.len().saturating_mul(2);
            cache.markdown_docs.insert(key, Arc::new(Mutex::new(doc)), weight);
        }
    });
}

/// Classifies a detail block using the bounded cache so the section header can show a format badge
/// before rendering the body without parsing twice.
pub fn classify_block(
    text: &str,
    allow_markdown: bool,
    allow_single_field: bool,
    raw: bool,
    max_lines: usize,
) -> BlockFormat {
    if raw {
        return BlockFormat::Raw;
    }
    if cached_parsed_json(text, max_lines).is_some() {
        return BlockFormat::Json;
    }
    if cached_structured_fields(text, allow_single_field).is_some() {
        return BlockFormat::Fields;
    }
    if allow_markdown && looks_like_markdown(text) {
        return BlockFormat::Markdown;
    }
    BlockFormat::Plain
}

/// The heading of a section, such as `Input`, with the `format` of its text. `failed` makes it red.
pub fn show_section_header(ui: &mut Ui, p: &Palette, label: &str, format: Option<&str>, failed: bool) {
    let color = if failed { p.status_text(p.status_danger, p.surface1) } else { p.foreground_muted };
    let margin = Margin { left: 12, right: 12, top: 8, bottom: 4 };
    egui::Frame::new().inner_margin(margin).show(ui, |ui| {
        let font = ui_font(Weight::SemiBold, 12.0);
        show_label(ui, p, egui::RichText::new(label).font(font).color(color), format);
    });
}

/// A line with `label` and the `format` of the text below it.
fn show_label(ui: &mut Ui, p: &Palette, label: egui::RichText, format: Option<&str>) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(label);
        if let Some(format) = format {
            badge(ui, p, Tone::Neutral, format);
        }
    });
}

pub(super) fn code_well_frame(p: &Palette) -> egui::Frame {
    let radius = if p.win2k || p.nextstep {
        0
    } else if p.macos9 || p.winxp {
        4
    } else {
        6
    };
    egui::Frame::new()
        .fill(p.surface2)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(radius))
        .inner_margin(Margin::symmetric(10, 8))
}

#[allow(clippy::too_many_arguments)]
fn cached_galley_inner(
    ui: &Ui,
    text: &str,
    p: &Palette,
    bg: Color32,
    plain_color: Color32,
    font_size: f32,
    wrap_width: f32,
    mode: GalleyMode,
    max_lines: usize,
) -> (Arc<Galley>, bool) {
    let (ppp_bits, atlas_resets) = frame_render_metrics(ui.ctx());
    let ctx_uid = frame_ctx_uid();
    let effective_wrap = if wrap_width.is_finite() {
        wrap_width.max(24.0).round()
    } else {
        f32::INFINITY
    };
    let wrap_width_px = if effective_wrap.is_finite() {
        effective_wrap as u32
    } else {
        u32::MAX
    };
    let key = DetailGalleyKey {
        text: Box::from(text),
        mode,
        palette: DetailPaletteKey::new(p, bg, plain_color),
        font_size_bits: font_size.to_bits(),
        wrap_width_px,
        ppp_bits,
        atlas_resets,
        ctx_uid,
        max_lines,
    };

    if let Some(hit) = DETAIL_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(hit) = cache.galleys.get(&key) {
            cache.stats.galley_hits += 1;
            return Some(hit);
        }
        None
    }) {
        return hit;
    }

    let (job, truncated) = match mode {
        GalleyMode::Json => {
            if let Some(parsed) = cached_parsed_json(text, max_lines) {
                let job = build_json_layout_job(
                    &parsed.pretty,
                    &parsed.spans,
                    p,
                    bg,
                    font_size,
                    effective_wrap,
                );
                (job, parsed.truncated)
            } else {
                let (visible, cut) = first_lines(text, max_lines);
                let mut job = LayoutJob::single_section(
                    with_tab_stops(visible).into_owned(),
                    TextFormat {
                        font_id: FontId::new(font_size, FontFamily::Monospace),
                        color: plain_color,
                        line_height: Some(line_height(font_size, 1.4)),
                        ..Default::default()
                    },
                );
                job.wrap.max_width = effective_wrap;
                (job, cut)
            }
        }
        GalleyMode::Raw => {
            let (visible, cut) = first_lines(text, max_lines);
            let mut job = LayoutJob::single_section(
                with_tab_stops(visible).into_owned(),
                TextFormat {
                    font_id: FontId::new(font_size, FontFamily::Monospace),
                    color: plain_color,
                    line_height: Some(line_height(font_size, 1.4)),
                    ..Default::default()
                },
            );
            job.wrap.max_width = effective_wrap;
            (job, cut)
        }
        GalleyMode::Command => {
            let (visible, cut) = first_lines(text, max_lines);
            let mono = FontId::new(font_size, FontFamily::Monospace);
            let lh = Some(line_height(font_size, 1.4));
            let mut job = LayoutJob::default();
            job.wrap.max_width = effective_wrap;
            job.append(
                "$\u{a0}",
                0.0,
                TextFormat {
                    font_id: mono.clone(),
                    color: p.status_text(p.accent_bright, bg),
                    line_height: lh,
                    ..Default::default()
                },
            );
            job.append(
                &with_tab_stops(visible),
                0.0,
                TextFormat {
                    font_id: mono,
                    color: plain_color,
                    line_height: lh,
                    ..Default::default()
                },
            );
            (job, cut)
        }
    };

    let weight = job.text.len().saturating_mul(2);
    let galley = ui.painter().layout_job(job);
    DETAIL_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.stats.galley_builds += 1;
        cache
            .galleys
            .insert(key, (Arc::clone(&galley), truncated), weight);
    });
    (galley, truncated)
}

/// Fetches or builds a cached shaped [`Galley`] for either syntax-highlighted JSON (`raw == false`)
/// or plain raw monospace text (`raw == true`).
#[allow(clippy::too_many_arguments)]
pub fn cached_detail_galley(
    ui: &Ui,
    text: &str,
    p: &Palette,
    bg: Color32,
    plain_color: Color32,
    font_size: f32,
    wrap_width: f32,
    raw: bool,
    max_lines: usize,
) -> (Arc<Galley>, bool) {
    let mode = if raw { GalleyMode::Raw } else { GalleyMode::Json };
    cached_galley_inner(ui, text, p, bg, plain_color, font_size, wrap_width, mode, max_lines)
}

/// Renders a pretty-printed, syntax-highlighted JSON block inside a `surface2` code well.
pub fn show_json_block(ui: &mut Ui, text: &str, style: DetailStyle<'_>, max_lines: usize) -> bool {
    if cached_parsed_json(text, max_lines).is_none() {
        return false;
    }
    egui::Frame::new()
        .inner_margin(Margin {
            left: 12,
            right: 12,
            top: 2,
            bottom: 10,
        })
        .show(ui, |ui| {
            show_json_well_inner(ui, text, style, max_lines);
        });
    true
}

/// Makes a box as wide as the panel, or wider when lines are kept whole.
fn fill_width(ui: &mut Ui, width: f32, wrap: bool) {
    if wrap { ui.set_width(width) } else { ui.set_min_width(width) }
}

fn show_json_well_inner(ui: &mut Ui, text: &str, style: DetailStyle<'_>, max_lines: usize) {
    let p = &style.p.on_card();
    let avail = ui.available_width();
    code_well_frame(p).show(ui, |ui| {
        let inner_w = (avail - 22.0).max(24.0);
        fill_width(ui, inner_w, style.wrap);
        let wrap_w = if style.wrap { inner_w } else { f32::INFINITY };
        let (galley, cut) = cached_detail_galley(
            ui,
            text,
            p,
            p.surface2,
            p.status_text(p.foreground, p.surface2),
            style.code_font_size,
            wrap_w,
            false,
            max_lines,
        );
        let text_width = galley.size().x;
        let at = ui.add(egui::Label::new(galley).selectable(true)).rect;
        if !style.wrap {
            let range = Rangef::new(at.left(), at.left() + text_width);
            paint_text_fades(ui, style.band(ui, at), range, p.surface2);
        }
        if cut {
            ui.add_space(6.0);
            ui.label(muted(p, format!("First {max_lines} lines shown")));
        }
    });
}

/// Renders Markdown using hexu-ui's [`CachedMarkdown`] stored in the bounded cross-frame cache.
pub fn show_markdown_block(ui: &mut Ui, text: &str, style: DetailStyle<'_>) {
    let doc = cached_markdown_doc(text);
    let mut doc = doc.lock().unwrap_or_else(PoisonError::into_inner);
    let md_style = MdStyle {
        font_size: style.font_size,
        code_font_size: style.code_font_size,
        muted: false,
    };
    ui.scope(|ui| doc.render_with_images(ui, &style.p.on_card(), md_style, style.cwd, None, style.images));
}

/// Renders structured `key: value` fields: short values in a column beside their names, JSON and
/// longer text below them.
pub fn show_structured_fields(
    ui: &mut Ui,
    text: &str,
    allow_single_field: bool,
    style: DetailStyle<'_>,
    max_lines: usize,
) -> bool {
    let Some(fields) = cached_structured_fields(text, allow_single_field) else {
        return false;
    };
    let p = style.p;
    egui::Frame::new()
        .inner_margin(Margin {
            left: 12,
            right: 12,
            top: 2,
            bottom: 10,
        })
        .show(ui, |ui| {
            let width = ui.available_width();
            if style.wrap {
                ui.set_width(width);
            }
            let names = fields.iter().filter(|field| field.kind == FieldValueKind::Scalar);
            let names = names.map(|field| {
                let name = &text[field.key.clone()];
                cached_no_wrap_galley(ui.painter(), name, field_font(), Color32::PLACEHOLDER).size().x
            });
            let column = (names.fold(0.0, f32::max).min(width * 0.4) + 16.0).round();
            for (idx, field) in fields.iter().enumerate() {
                let key = &text[field.key.clone()];
                let val = &text[field.value.clone()];
                if field.kind == FieldValueKind::Scalar {
                    show_scalar_field(ui, key, val, column, style);
                    continue;
                }
                if idx > 0 {
                    ui.add_space(4.0);
                }
                let format = (field.kind == FieldValueKind::Json).then_some("JSON");
                show_label(ui, p, muted(p, key), format);
                ui.add_space(4.0);
                match field.kind {
                    FieldValueKind::Json => show_json_well_inner(ui, val, style, max_lines),
                    FieldValueKind::Markdown => show_markdown_block(ui, val, style),
                    _ => show_plain_well_inner(ui, val, p.foreground, style, max_lines),
                }
                if idx + 1 < fields.len() {
                    ui.add_space(8.0);
                }
            }
        });
    true
}

/// The font of the names of fields.
fn field_font() -> FontId {
    ui_font(Weight::Regular, 13.0)
}

fn scalar_value_color(value: &str, p: &Palette, bg: Color32) -> Color32 {
    let trimmed = value.trim();
    if matches!(trimmed, "true" | "false") {
        json_token_color(JsonToken::Bool, p, bg)
    } else if trimmed == "null" {
        json_token_color(JsonToken::Null, p, bg)
    } else if !trimmed.is_empty() && trimmed.parse::<f64>().is_ok_and(f64::is_finite) {
        json_token_color(JsonToken::Number, p, bg)
    } else {
        p.status_text(p.foreground, bg)
    }
}

/// A field with its name at the left and its value from `column` on.
fn show_scalar_field(ui: &mut Ui, key: &str, value: &str, column: f32, style: DetailStyle<'_>) {
    let p = style.p;
    let width = ui.available_width();
    let color = scalar_value_color(value, p, p.surface1);
    let room = if style.wrap { (width - column).max(24.0) } else { f32::INFINITY };
    let size = style.code_font_size;
    let (galley, _) = cached_detail_galley(ui, value, p, p.surface1, color, size, room, true, MAX_DETAIL_LINES);
    let line = galley.rows.first().map_or(0.0, |row| row.height());
    let row = ui_row(24.0).max(line);
    let size = Vec2::new(width.max(column + galley.size().x), row + (galley.size().y - line).max(0.0));
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let center = rect.top() + row * 0.5;
    let room = (column - 12.0).max(1.0);
    paint_truncated_text(ui.painter(), rect.left(), center, room, key, field_font(), p.foreground_muted);
    let top = row_galley_top(ui.painter(), center, &galley);
    let text_width = galley.size().x;
    label_at(ui, Pos2::new(rect.left() + column, top), galley);
    if !style.wrap {
        let range = Rangef::new(rect.left() + column, rect.left() + column + text_width);
        paint_text_fades(ui, style.band(ui, rect), range, Color32::TRANSPARENT);
    }
}

fn show_plain_well_inner(
    ui: &mut Ui,
    text: &str,
    color: Color32,
    style: DetailStyle<'_>,
    max_lines: usize,
) {
    let p = &style.p.on_card();
    let color = p.status_text(color, p.surface2);
    let avail = ui.available_width();
    code_well_frame(p).show(ui, |ui| {
        let inner_w = (avail - 22.0).max(24.0);
        fill_width(ui, inner_w, style.wrap);
        let wrap_w = if style.wrap { inner_w } else { f32::INFINITY };
        let (galley, cut) = cached_detail_galley(
            ui,
            text,
            p,
            p.surface2,
            color,
            style.code_font_size,
            wrap_w,
            true,
            max_lines,
        );
        let text_width = galley.size().x;
        let at = ui.add(egui::Label::new(galley).selectable(true)).rect;
        if !style.wrap {
            let range = Rangef::new(at.left(), at.left() + text_width);
            paint_text_fades(ui, style.band(ui, at), range, p.surface2);
        }
        if cut {
            ui.add_space(6.0);
            ui.label(muted(p, format!("First {max_lines} lines shown")));
        }
    });
}

/// Renders monospace text inside a `surface2` code well (e.g. shell commands, queries, plain output).
pub fn show_code_well(
    ui: &mut Ui,
    text: &str,
    color: Color32,
    style: DetailStyle<'_>,
    max_lines: usize,
) {
    egui::Frame::new()
        .inner_margin(Margin {
            left: 12,
            right: 12,
            top: 2,
            bottom: 10,
        })
        .show(ui, |ui| {
            show_plain_well_inner(ui, text, color, style, max_lines);
        });
}

/// Renders a shell command inside a `surface2` code well with an accent `$` prompt.
pub fn show_command_well(ui: &mut Ui, command: &str, style: DetailStyle<'_>, max_lines: usize) {
    let p = &style.p.on_card();
    egui::Frame::new()
        .inner_margin(Margin {
            left: 12,
            right: 12,
            top: 2,
            bottom: 10,
        })
        .show(ui, |ui| {
            let avail = ui.available_width();
            code_well_frame(p).show(ui, |ui| {
                let inner_w = (avail - 22.0).max(24.0);
                fill_width(ui, inner_w, style.wrap);
                let wrap_w = if style.wrap { inner_w } else { f32::INFINITY };
                let (galley, cut) = cached_galley_inner(
                    ui,
                    command,
                    p,
                    p.surface2,
                    p.status_text(p.foreground, p.surface2),
                    style.code_font_size,
                    wrap_w,
                    GalleyMode::Command,
                    max_lines,
                );
                let text_width = galley.size().x;
                let at = ui.add(egui::Label::new(galley).selectable(true)).rect;
                if !style.wrap {
                    let range = Rangef::new(at.left(), at.left() + text_width);
                    paint_text_fades(ui, style.band(ui, at), range, p.surface2);
                }
                if cut {
                    ui.add_space(6.0);
                    ui.label(muted(p, format!("First {max_lines} lines shown")));
                }
            });
        });
}

/// Renders raw verbatim monospace text without JSON pretty-printing, field parsing, or Markdown.
pub fn show_raw_block(
    ui: &mut Ui,
    text: &str,
    color: Color32,
    style: DetailStyle<'_>,
    max_lines: usize,
) {
    let p = style.p;
    egui::Frame::new()
        .inner_margin(Margin {
            left: 12,
            right: 12,
            top: 2,
            bottom: 10,
        })
        .show(ui, |ui| {
            if style.wrap {
                ui.set_width(ui.available_width());
            }
            let wrap_w = if style.wrap {
                ui.available_width()
            } else {
                f32::INFINITY
            };
            let color = p.status_text(color, p.surface1);
            let (galley, cut) = cached_detail_galley(
                ui,
                text,
                p,
                p.surface1,
                color,
                style.code_font_size,
                wrap_w,
                true,
                max_lines,
            );
            let text_width = galley.size().x;
            let at = ui.add(egui::Label::new(galley).selectable(true)).rect;
            if !style.wrap {
                let range = Rangef::new(at.left(), at.left() + text_width);
                paint_text_fades(ui, style.band(ui, at), range, Color32::TRANSPARENT);
            }
            if cut {
                ui.add_space(6.0);
                ui.label(muted(p, format!("First {max_lines} lines shown")));
            }
        });
}

/// Renders a tool input or output block according to `format`.
pub fn show_formatted_block(
    ui: &mut Ui,
    text: &str,
    format: BlockFormat,
    allow_single_field: bool,
    fallback_color: Color32,
    style: DetailStyle<'_>,
    max_lines: usize,
) {
    match format {
        BlockFormat::Raw => show_raw_block(ui, text, fallback_color, style, max_lines),
        BlockFormat::Json => {
            if !show_json_block(ui, text, style, max_lines) {
                show_code_well(ui, text, fallback_color, style, max_lines);
            }
        }
        BlockFormat::Fields => {
            if !show_structured_fields(ui, text, allow_single_field, style, max_lines) {
                show_code_well(ui, text, fallback_color, style, max_lines);
            }
        }
        BlockFormat::Markdown => {
            egui::Frame::new()
                .inner_margin(Margin {
                    left: 12,
                    right: 12,
                    top: 2,
                    bottom: 10,
                })
                .show(ui, |ui| {
                    if style.wrap {
                        ui.set_width(ui.available_width());
                    }
                    show_markdown_block(ui, text, style);
                });
        }
        BlockFormat::Plain => show_code_well(ui, text, fallback_color, style, max_lines),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ToolCallDetail, ToolInput};
    use crate::theme::{ThemeKind, contrast};
    use crate::ui::timeline::show_known_detail;
    use egui::{Pos2, Rect, Shape};

    #[test]
    fn json_detection_pretty_printing_and_token_spans() {
        let raw = r#"{"success":true,"disposition":"steered","count":-42.5e2,"note":null,"nested":[1,"a\"b",false],"clé":"🚀 café"}"#;
        let parsed = try_parse_and_pretty_json(raw, MAX_DETAIL_LINES).expect("valid json");
        assert!(!parsed.truncated);
        assert!(parsed.pretty.contains('\n'), "should be pretty-printed");

        // Spans must cover every byte cleanly with no gaps or overlaps.
        let mut cursor = 0;
        for span in parsed.spans.iter() {
            assert_eq!(span.range.start, cursor);
            assert!(parsed.pretty.is_char_boundary(span.range.start));
            assert!(parsed.pretty.is_char_boundary(span.range.end));
            cursor = span.range.end;
        }
        assert_eq!(cursor, parsed.pretty.len());

        let token_for = |needle: &str| {
            parsed
                .spans
                .iter()
                .find(|s| &parsed.pretty[s.range.clone()] == needle)
                .map(|s| s.token)
        };
        assert_eq!(token_for("\"success\""), Some(JsonToken::Key));
        assert_eq!(token_for("\"disposition\""), Some(JsonToken::Key));
        assert_eq!(token_for("\"clé\""), Some(JsonToken::Key));
        assert_eq!(token_for("\"steered\""), Some(JsonToken::String));
        assert_eq!(token_for("\"a\\\"b\""), Some(JsonToken::String));
        assert_eq!(token_for("\"🚀 café\""), Some(JsonToken::String));
        assert_eq!(token_for("-4250.0"), Some(JsonToken::Number));
        assert_eq!(token_for("1"), Some(JsonToken::Number));
        assert_eq!(token_for("true"), Some(JsonToken::Bool));
        assert_eq!(token_for("false"), Some(JsonToken::Bool));
        assert_eq!(token_for("null"), Some(JsonToken::Null));
        assert!(parsed.spans.iter().any(|s| s.token == JsonToken::Punct));

        // Direct lexer check for scientific-notation numbers.
        let sci = r#"{"n": -42.5e-2}"#;
        let sci_spans = lex_json(sci);
        assert!(
            sci_spans
                .iter()
                .any(|s| &sci[s.range.clone()] == "-42.5e-2" && s.token == JsonToken::Number)
        );

        // JSON arrays highlight string elements as String, not Key.
        let arr = try_parse_and_pretty_json(r#"["alpha", 2, true, null]"#, MAX_DETAIL_LINES)
            .expect("json array");
        assert!(
            arr.spans
                .iter()
                .any(|s| &arr.pretty[s.range.clone()] == "\"alpha\"" && s.token == JsonToken::String)
        );

        // Standalone primitives and malformed JSON fall back cleanly.
        for non_json in [
            "\"just a string\"",
            "42",
            "true",
            "null",
            "{\"unclosed\": 1",
            "{bad: true}",
            "[1, 2, ]",
            "plain text",
        ] {
            assert!(
                try_parse_and_pretty_json(non_json, MAX_DETAIL_LINES).is_none(),
                "unexpected json match for {non_json:?}"
            );
        }

        // Large payloads above MAX_JSON_BYTES skip JSON parsing completely.
        let huge = format!("{{\"data\":\"{}\"}}", "x".repeat(MAX_JSON_BYTES + 16));
        assert!(try_parse_and_pretty_json(&huge, MAX_DETAIL_LINES).is_none());

        // Line cap truncates and sets `truncated = true`.
        let many = serde_json::to_string(&(0..20).collect::<Vec<_>>()).unwrap();
        let capped = try_parse_and_pretty_json(&many, 5).expect("capped json");
        assert!(capped.truncated);
        assert_eq!(capped.pretty.lines().count(), 5);
    }

    #[test]
    fn json_token_colors_meet_aa_and_are_distinct_in_every_theme() {
        let semantic = [
            JsonToken::Key,
            JsonToken::String,
            JsonToken::Number,
            JsonToken::Bool,
            JsonToken::Null,
            JsonToken::Punct,
        ];
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind).on_card();
            let min = p.least_contrast();
            for bg in [p.surface1, p.surface2] {
                for tok in JsonToken::ALL {
                    let c = json_token_color(tok, &p, bg);
                    let ratio = contrast(c, bg);
                    assert!(ratio >= min, "{kind:?} {tok:?} on {bg:?} contrast={ratio:.2} < {min}");
                }
            }
            let bg = p.surface2;
            let prompt_color = p.status_text(p.accent_bright, bg);
            let prompt_ratio = contrast(prompt_color, bg);
            assert!(
                prompt_ratio >= min,
                "{kind:?} command prompt contrast={prompt_ratio:.2} < {min}"
            );
            let colors: Vec<_> = semantic
                .iter()
                .map(|&tok| (tok, json_token_color(tok, &p, bg)))
                .collect();
            for i in 0..colors.len() {
                for j in (i + 1)..colors.len() {
                    assert_ne!(
                        colors[i].1, colors[j].1,
                        "{kind:?}: {:?} and {:?} share the same color {:?}",
                        colors[i].0, colors[j].0, colors[i].1
                    );
                }
            }
        }
    }

    #[test]
    fn tabs_after_text_reach_the_next_column_of_eight() {
        let lined_up = "[200]   4 ms    /a\n[200]   100 ms  /b\n    fn x()\n";
        assert_eq!(with_tab_stops("[200]\t4 ms\t/a\n[200]\t100 ms\t/b\n\tfn x()\n"), lined_up);
        assert!(matches!(with_tab_stops("no tab"), Cow::Borrowed("no tab")));
        assert_eq!(with_tab_stops("12345678\tx"), "12345678        x");
    }

    #[test]
    fn structured_fields_split_cleanly_and_detect_markdown_vs_scalars() {
        let send_msg = concat!(
            "agentId: 02bf6cbf-e334-49a8-b088-4bc77f818ab8\n",
            "prompt:\n",
            "Upgrade **ANY** panel in `maci0/paseo`:\n",
            "- Pretty JSON\n",
            "- Markdown rendering\n\n",
            "Requirements:\n",
            "- Keep contrast crisp"
        );
        let fields = parse_structured_fields(send_msg, true).expect("structured fields");
        assert_eq!(fields.len(), 2, "must not split Requirements: inside prompt");
        assert_eq!(&send_msg[fields[0].key.clone()], "agentId");
        assert_eq!(
            &send_msg[fields[0].value.clone()],
            "02bf6cbf-e334-49a8-b088-4bc77f818ab8"
        );
        assert_eq!(fields[0].kind, FieldValueKind::Scalar);
        assert_eq!(&send_msg[fields[1].key.clone()], "prompt");
        assert_eq!(fields[1].kind, FieldValueKind::Markdown);
        assert!(send_msg[fields[1].value.clone()].contains("Requirements:"));

        // Nested JSON object + scalar boolean fields.
        let mixed = "agentId: abc-123\noptions: {\n  \"force\": true,\n  \"retries\": 3\n}\nwait: false";
        let fields = parse_structured_fields(mixed, true).expect("mixed fields");
        assert_eq!(fields.len(), 3);
        assert_eq!((&mixed[fields[0].key.clone()], fields[0].kind), ("agentId", FieldValueKind::Scalar));
        assert_eq!((&mixed[fields[1].key.clone()], fields[1].kind), ("options", FieldValueKind::Json));
        assert_eq!((&mixed[fields[2].key.clone()], fields[2].kind), ("wait", FieldValueKind::Scalar));

        // Fenced code blocks containing `key: value` stay inside the field.
        let fenced = "prompt:\nCheck this YAML:\n```yaml\nfoo: bar\n```\nwait: true";
        let fields = parse_structured_fields(fenced, true).expect("fenced fields");
        assert_eq!(fields.len(), 2);
        assert_eq!(&fenced[fields[0].key.clone()], "prompt");
        assert!(fenced[fields[0].value.clone()].contains("foo: bar"));
        assert_eq!(&fenced[fields[1].key.clone()], "wait");

        // Single plain English log line is not split for tool outputs.
        assert!(parse_structured_fields("Error: connection refused", false).is_none());
        // Single programmatic key is still recognized.
        assert!(parse_structured_fields("agentId: abc-123", false).is_some());
    }

    #[test]
    fn markdown_detection_catches_markdown_and_avoids_false_positives() {
        for md in [
            "Check **ANY** files",
            "This is *important* here",
            "Use `maci0/paseo` repo",
            "## Summary",
            "- first\n- second",
            "1. step one\n2. step two",
            "```rust\nfn main() {}\n```",
            "See [docs](https://example.com)",
            "> quoted line\n> second line",
        ] {
            assert!(looks_like_markdown(md), "expected markdown for {md:?}");
        }

        for non_md in [
            "02bf6cbf-e334-49a8-b088-4bc77f818ab8",
            "**/*.rs",
            "*.tsx",
            "src/*/mod.rs",
            "/tmp/project/src/ui/timeline_tasks.rs",
            "--locked",
            "-v",
            "2 * 3 * 4",
            "#include <stdio.h>",
            "true",
            "42",
        ] {
            assert!(!looks_like_markdown(non_md), "unexpected markdown for {non_md:?}");
        }
    }

    #[test]
    fn boxes_reach_the_edge_of_the_panel_when_lines_are_kept_whole() {
        clear_cache();
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let style = DetailStyle { images: None, p: &p, cwd: None, font_size: 14.0, code_font_size: 12.0, wrap: false, raw: false };
        let long = "x".repeat(200);
        for (command, output) in [("ls", "a"), (long.as_str(), "a"), ("ls", long.as_str())] {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 400.0));
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                    show_command_well(ui, command, style, 10);
                    show_code_well(ui, output, p.foreground, style, 10);
                });
            });
            out.textures_delta.clear();
            let boxes = out.shapes.iter().filter_map(|shape| match &shape.shape {
                Shape::Rect(rect) if rect.fill == p.on_card().surface2 => Some(rect.rect),
                _ => None,
            });
            let boxes: Vec<_> = boxes.collect();
            assert_eq!(boxes.len(), 2, "{boxes:?}");
            assert!(boxes.iter().all(|rect| rect.right() >= screen.right() - 13.0), "{boxes:?}");
        }
    }

    #[test]
    fn formatted_vs_raw_rendering_and_cache_hits() {
        clear_cache();
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(460.0, 600.0));
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let detail = ToolCallDetail {
            kind: "mcp".into(),
            input: Some(ToolInput::from(serde_json::json!({
                "agentId": "02bf6cbf-e334-49a8-b088-4bc77f818ab8",
                "prompt": "Check **ANY** files in `maci0/paseo`\n- item one\n- item two"
            }))),
            output: Some(r#"{"success":true,"disposition":"steered","count":3}"#.into()),
            ..Default::default()
        };

        let render = |raw: bool, palette: &Palette, width: f32| {
            let style = DetailStyle {
                images: None,
                p: palette,
                cwd: None,
                font_size: 14.0,
                code_font_size: 12.0,
                wrap: true,
                raw,
            };
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 600.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                assert!(show_known_detail(ui, Some(&detail), None, None, style));
            });
            out.textures_delta.clear();
            out.shapes
        };

        // Frame 1 (Formatted): parses JSON, structured fields, Markdown, and builds JSON galley.
        let formatted_shapes = render(false, &p, screen.width());
        let formatted_galleys: Vec<Arc<Galley>> = formatted_shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some(Arc::clone(&t.galley)),
                _ => None,
            })
            .collect();
        let formatted_texts: Vec<&str> = formatted_galleys.iter().map(|g| g.text()).collect();
        assert!(formatted_texts.contains(&"Input"), "{formatted_texts:?}");
        assert!(formatted_texts.contains(&"Output"), "{formatted_texts:?}");
        assert!(formatted_texts.contains(&"JSON"), "{formatted_texts:?}");
        assert!(
            formatted_texts.iter().any(|t| t.contains("02bf6cbf-e334-49a8-b088-4bc77f818ab8")),
            "{formatted_texts:?}"
        );
        // Markdown stripped `**` and backticks from rendered prompt text.
        assert!(
            formatted_texts.iter().any(|t| t.contains("ANY") && !t.contains("**ANY**")),
            "expected rendered markdown bold without ** delimiters: {formatted_texts:?}"
        );
        // Pretty JSON galley has multi-line text and multiple distinct syntax colors.
        let json_galley = formatted_galleys
            .iter()
            .find(|g| g.text().contains("\"disposition\"") && g.text().contains('\n'))
            .expect("pretty-printed json galley");
        let colors: std::collections::HashSet<Color32> = json_galley
            .job
            .sections
            .iter()
            .map(|s| s.format.color)
            .collect();
        assert!(
            colors.len() >= 4,
            "expected distinct syntax colors for keys/strings/numbers/bools/punct, got {colors:?}"
        );

        let stats_after_first = cache_stats();
        assert_eq!(stats_after_first.json_parses, 1);
        assert_eq!(stats_after_first.field_parses, 1);
        assert_eq!(stats_after_first.md_parses, 1);
        assert_eq!(stats_after_first.galley_builds, 2, "the value of agentId and the JSON");

        // Frame 2 (same Formatted inputs): 100% cache hits, zero re-parsing or re-shaping.
        let _ = render(false, &p, screen.width());
        let stats_after_second = cache_stats();
        assert_eq!(stats_after_second.json_parses, stats_after_first.json_parses);
        assert_eq!(stats_after_second.field_parses, stats_after_first.field_parses);
        assert_eq!(stats_after_second.md_parses, stats_after_first.md_parses);
        assert_eq!(stats_after_second.galley_builds, stats_after_first.galley_builds);
        assert!(stats_after_second.json_parse_hits > stats_after_first.json_parse_hits);
        assert!(stats_after_second.field_parse_hits > stats_after_first.field_parse_hits);
        assert!(stats_after_second.md_hits > stats_after_first.md_hits);
        assert!(stats_after_second.galley_hits > stats_after_first.galley_hits);

        // Frame 3 (Raw mode): renders exact unformatted minified JSON and literal `**ANY**`.
        let raw_shapes = render(true, &p, screen.width());
        let raw_texts: Vec<&str> = raw_shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect();
        assert!(
            raw_texts.contains(&r#"{"success":true,"disposition":"steered","count":3}"#),
            "expected raw minified json: {raw_texts:?}"
        );
        assert!(
            raw_texts.iter().any(|t| t.contains("**ANY**") && t.contains("`maci0/paseo`")),
            "expected literal markdown syntax in raw mode: {raw_texts:?}"
        );
    }

    #[test]
    fn detail_galley_cache_invalidates_on_every_key_input_and_matches_fresh_build() {
        let ctx = egui::Context::default();
        let json_a = r#"{"ok":true,"msg":"hello world from hexu block details"}"#;
        let json_b = r#"{"ok":false,"msg":"different payload"}"#;
        let dark = Palette::for_theme(ThemeKind::PaseoDark);
        let light = Palette::for_theme(ThemeKind::Light);

        let galley_snapshot = |g: &Galley| {
            (
                g.text().to_owned(),
                g.rows.len(),
                g.job
                    .sections
                    .iter()
                    .map(|s| {
                        (
                            s.byte_range.clone(),
                            s.format.color,
                            s.format.font_id.size.to_bits(),
                            s.format.font_id.family.clone(),
                        )
                    })
                    .collect::<Vec<_>>(),
            )
        };

        let fetch = |text: &str, p: &Palette, font_size: f32, width: f32, raw: bool| {
            let mut out_galley = None;
            let mut out = ctx.run_ui(Default::default(), |ui| {
                let (g, _) = cached_detail_galley(
                    ui,
                    text,
                    p,
                    p.surface2,
                    p.foreground,
                    font_size,
                    width,
                    raw,
                    MAX_DETAIL_LINES,
                );
                out_galley = Some(g);
            });
            out.textures_delta.clear();
            out_galley.unwrap()
        };

        clear_cache();
        let base = fetch(json_a, &dark, 12.0, 320.0, false);
        assert_eq!(cache_stats().galley_builds, 1);

        // Repeat with identical inputs hits cache.
        let hit = fetch(json_a, &dark, 12.0, 320.0, false);
        assert!(Arc::ptr_eq(&base, &hit));
        assert_eq!(cache_stats().galley_builds, 1);
        assert_eq!(cache_stats().galley_hits, 1);

        // Change each key input individually: each must miss and match a cold fresh build.
        let variants: &[(&str, &str, &Palette, f32, f32, bool)] = &[
            ("theme", json_a, &light, 12.0, 320.0, false),
            ("font_size", json_a, &dark, 15.0, 320.0, false),
            ("width_narrow", json_a, &dark, 12.0, 120.0, false),
            ("width_nowrap", json_a, &dark, 12.0, f32::INFINITY, false),
            ("raw_mode", json_a, &dark, 12.0, 320.0, true),
            ("content", json_b, &dark, 12.0, 320.0, false),
        ];

        for &(label, text, p, font_size, width, raw) in variants {
            let before_builds = cache_stats().galley_builds;
            let cached_variant = fetch(text, p, font_size, width, raw);
            assert_eq!(
                cache_stats().galley_builds,
                before_builds + 1,
                "{label} change must invalidate cache"
            );
            let cached_snap = galley_snapshot(&cached_variant);

            // Compare against a completely cold build.
            clear_cache();
            let fresh = fetch(text, p, font_size, width, raw);
            assert_eq!(cached_snap, galley_snapshot(&fresh), "{label} differs from fresh build");

            // Restore base entry before testing the next single-input change.
            let _ = fetch(json_a, &dark, 12.0, 320.0, false);
        }

        // Command prompt accent change must also invalidate cached command galleys.
        clear_cache();
        let mut alt_accent = dark;
        alt_accent.accent_bright = Color32::from_rgb(0xFF, 0xA0, 0x40);
        let cmd_prompt_color = |p: &Palette| {
            let mut color = None;
            let mut out = ctx.run_ui(Default::default(), |ui| {
                let (g, _) = cached_galley_inner(
                    ui,
                    "cargo test --locked",
                    p,
                    p.surface2,
                    p.foreground,
                    12.0,
                    320.0,
                    GalleyMode::Command,
                    MAX_DETAIL_LINES,
                );
                color = Some(g.job.sections[0].format.color);
            });
            out.textures_delta.clear();
            color.unwrap()
        };
        let c1 = cmd_prompt_color(&dark);
        assert_eq!(cache_stats().galley_builds, 1);
        let _ = cmd_prompt_color(&dark);
        assert_eq!(cache_stats().galley_hits, 1);
        let c2 = cmd_prompt_color(&alt_accent);
        assert_eq!(cache_stats().galley_builds, 2, "accent change must miss command cache");
        assert_ne!(c1, c2);

        // E-ink bold JSON keys must invalidate the galley cache and use bold monospace.
        clear_cache();
        let light_eink = Palette { eink: true, ..light };
        let g_light = fetch(json_a, &light, 12.0, 320.0, false);
        let before = cache_stats().galley_builds;
        let g_eink = fetch(json_a, &light_eink, 12.0, 320.0, false);
        assert_eq!(cache_stats().galley_builds, before + 1, "eink toggle must miss JSON galley cache");
        let bold_mono = crate::mono_font::face(12.0, true, false);
        let key_font = g_eink
            .job
            .sections
            .iter()
            .find(|s| &g_eink.job.text[s.byte_range.start.0..s.byte_range.end.0] == "\"ok\"")
            .map(|s| s.format.font_id.clone());
        assert_eq!(key_font, Some(bold_mono));
        assert_ne!(galley_snapshot(&g_light), galley_snapshot(&g_eink));

        // Changing `p.foreground` must invalidate JSON galleys even when `plain_color` is fixed.
        clear_cache();
        let mut alt_fg = dark;
        alt_fg.foreground = Color32::from_rgb(0xE8, 0xF0, 0xFF);
        let mut fetch_fixed_plain = |p: &Palette| {
            let mut out_galley = None;
            let mut out = ctx.run_ui(Default::default(), |ui| {
                let (g, _) = cached_detail_galley(
                    ui,
                    json_a,
                    p,
                    p.surface2,
                    dark.foreground,
                    12.0,
                    320.0,
                    false,
                    MAX_DETAIL_LINES,
                );
                out_galley = Some(g);
            });
            out.textures_delta.clear();
            out_galley.unwrap()
        };
        let g_fg1 = fetch_fixed_plain(&dark);
        let builds_before = cache_stats().galley_builds;
        let g_fg2 = fetch_fixed_plain(&alt_fg);
        assert_eq!(
            cache_stats().galley_builds,
            builds_before + 1,
            "palette foreground change must miss JSON galley cache"
        );
        assert_ne!(galley_snapshot(&g_fg1), galley_snapshot(&g_fg2));
    }

    #[test]
    fn scalar_value_color_rejects_non_finite_floats_and_command_expands_tabs() {
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let num = json_token_color(JsonToken::Number, &p, p.surface1);
        let plain = p.status_text(p.foreground, p.surface1);
        assert_eq!(scalar_value_color("-42.5", &p, p.surface1), num);
        assert_eq!(scalar_value_color("NaN", &p, p.surface1), plain);
        assert_eq!(scalar_value_color("inf", &p, p.surface1), plain);
        assert_eq!(scalar_value_color("infinity", &p, p.surface1), plain);

        clear_cache();
        let ctx = egui::Context::default();
        let mut text = String::new();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let (g, _) = cached_galley_inner(
                ui,
                "echo\thello",
                &p,
                p.surface2,
                p.foreground,
                12.0,
                320.0,
                GalleyMode::Command,
                MAX_DETAIL_LINES,
            );
            text = g.text().to_owned();
        });
        out.textures_delta.clear();
        assert!(!text.contains('\t'), "command well should expand tabs: {text:?}");
        assert!(text.contains("echo    hello"), "expected tab-stop alignment: {text:?}");
    }

    #[test]
    fn detail_cache_is_strictly_bounded() {
        clear_cache();
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        for i in 0..200 {
            let json = format!(r#"{{"index":{i},"text":"payload-{i}"}}"#);
            let _ = cached_parsed_json(&json, MAX_DETAIL_LINES);
            let fields = format!("agentId: id-{i}\nprompt: Check **item {i}**");
            let _ = cached_structured_fields(&fields, true);
            let _ = cached_markdown_doc(&format!("## Heading {i}\n- bullet {i}"));
            let mut out = ctx.run_ui(Default::default(), |ui| {
                let _ = cached_detail_galley(
                    ui,
                    &json,
                    &p,
                    p.surface2,
                    p.foreground,
                    12.0,
                    300.0,
                    false,
                    MAX_DETAIL_LINES,
                );
            });
            out.textures_delta.clear();
        }
        let (json_n, fields_n, md_n, galleys_n) = cache_entry_counts();
        let cap = CACHE_MAX_ENTRIES * 2;
        assert!(json_n <= cap, "json cache unbounded: {json_n}");
        assert!(fields_n <= cap, "fields cache unbounded: {fields_n}");
        assert!(md_n <= cap, "markdown cache unbounded: {md_n}");
        assert!(galleys_n <= cap, "galley cache unbounded: {galleys_n}");
    }
}
