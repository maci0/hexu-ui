//! Language-aware dual-stream syntax highlighting and bounded caches for hexu-ui's diff views.
//!
//! Old-side lines (context + removed) and new-side lines (context + added) maintain independent
//! `syntect` parse/highlight states so unclosed tokens on one side never corrupt the other, while
//! multi-line constructs such as HTML `<style>` / `<script>` blocks propagate accurately across
//! hunks.

use crate::diff_cache::{
    DiffLineKind, FNV_OFFSET, WordHighlight, compute_word_diff, fnv_bytes, language_of,
    with_unified_diff,
};
use crate::highlight::{
    DiffColors, LineHighlighter, Span, Tokens, append_diff_line, has_syntax, is_ready,
};
use crate::protocol::{ParsedDiffFile, ToolCallDetail};
use crate::theme::Palette;
use crate::ui::widgets::{frame_ctx_uid, frame_render_metrics};
use egui::{Color32, FontId, Galley, TextFormat, Ui, text::LayoutJob};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use crate::time::{Duration, Instant};

/// Cap wrapped diff line shaping so minified/base64 lines never freeze text layout.
pub const MAX_WRAPPED_DIFF_LINE_BYTES: usize = 4_096;
/// Maximum diff lines per file that will be syntax-highlighted; larger diffs stay plain text.
pub const MAX_HIGHLIGHT_LINES_PER_FILE: usize = 8_000;
/// Maximum total diff bytes per file that will be syntax-highlighted; larger diffs stay plain text.
pub const MAX_HIGHLIGHT_BYTES_PER_FILE: usize = 1 << 20;
/// Maximum lines / bytes scanned ahead of the first hunk for full-snapshot tool diffs.
const MAX_DETAIL_PRECONTEXT_LINES: usize = 2_000;
const MAX_DETAIL_PRECONTEXT_BYTES: usize = 128 * 1024;
/// Extra lines tokenized past the bottom of the viewport so small scrolls hit cache immediately.
const LOOKAHEAD_LINES: usize = 32;
/// Per-frame time budget for advancing incremental diff highlighting on the UI thread,
/// leaving headroom for layout and painting within the 1 ms frame budget.
const HIGHLIGHT_STEP_BUDGET: Duration = Duration::from_micros(600);
/// Upper bounds on cached file syntax entries and total retained spans.
const MAX_CACHED_FILES: usize = 64;
const MAX_CACHED_SPANS: usize = 200_000;
/// Two-generation galley cache rotation threshold (max ~2x entries retained).
const MAX_GALLEY_HALF: usize = 512;
/// Upper bound on cached inline tool-call detail diffs.
const MAX_CACHED_DETAIL_DIFFS: usize = 32;

#[cfg(test)]
thread_local! {
    pub static GALLEY_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub static GALLEY_MISSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub static SYNTAX_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub static SYNTAX_MISSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub static DETAIL_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub static DETAIL_MISSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Resolves the syntax language token for a diff file path, handling both `/` and `\` separators
/// plus common extensionless or suffixed filenames.
pub fn diff_language(path: &str) -> &str {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    if name.eq_ignore_ascii_case("cargo.lock")
        || name.eq_ignore_ascii_case("poetry.lock")
        || name.eq_ignore_ascii_case("uv.lock")
    {
        return "toml";
    }
    if name.eq_ignore_ascii_case("flake.lock") || name.eq_ignore_ascii_case("bun.lock") {
        return "json";
    }
    let lower_starts = |prefix: &str| {
        name.len() >= prefix.len() && name.is_char_boundary(prefix.len()) && name[..prefix.len()].eq_ignore_ascii_case(prefix)
    };
    if lower_starts("dockerfile.")
        || lower_starts("containerfile.")
        || name.eq_ignore_ascii_case("dockerfile")
        || name.eq_ignore_ascii_case("containerfile")
    {
        return "dockerfile";
    }
    if lower_starts("makefile.")
        || lower_starts("justfile.")
        || name.eq_ignore_ascii_case("gnumakefile")
        || name.eq_ignore_ascii_case("justfile")
    {
        return "Makefile";
    }
    if name.eq_ignore_ascii_case("build")
        || name.eq_ignore_ascii_case("build.bazel")
        || name.eq_ignore_ascii_case("workspace")
        || name.eq_ignore_ascii_case("workspace.bazel")
    {
        return "py";
    }
    if name.eq_ignore_ascii_case("cmakelists.txt") {
        return "cmake";
    }
    if name.eq_ignore_ascii_case("gemfile")
        || name.eq_ignore_ascii_case("rakefile")
        || name.eq_ignore_ascii_case("podfile")
        || name.eq_ignore_ascii_case("fastfile")
        || name.eq_ignore_ascii_case("vagrantfile")
    {
        return "rb";
    }
    if matches!(
        name,
        ".eslintrc" | ".prettierrc" | ".babelrc" | ".swcrc"
    ) {
        return "json";
    }
    if matches!(
        name,
        ".bashrc" | ".zshrc" | ".bash_profile" | ".profile" | ".zprofile" | ".zshenv" | ".env"
    ) || name.starts_with(".env.")
    {
        return "sh";
    }
    language_of(name)
}

/// Dual-stream stateful highlighter keeping independent `syntect` states for the old file
/// (context + removed lines) and new file (context + added lines).
#[derive(Clone, Debug)]
pub struct DualStreamHighlighter {
    new_hl: LineHighlighter,
    /// Lazily cloned from `new_hl` on the first non-context line so unchanged prefixes run once.
    old_hl: Option<LineHighlighter>,
}

impl DualStreamHighlighter {
    pub fn new(lang: &str) -> Option<Self> {
        Some(Self {
            new_hl: LineHighlighter::new(lang)?,
            old_hl: None,
        })
    }

    /// Highlights one diff line.
    ///
    /// - `Remove`: advances only `old_hl` so deleted lines never corrupt added or context state.
    /// - `Add`: advances only `new_hl` so added lines never corrupt removed state.
    /// - `Context`: advances both streams and returns `new_hl`'s spans so unclosed constructs in a
    ///   removed hunk do not bleed into subsequent context lines.
    pub fn next_line(&mut self, kind: DiffLineKind, line: &str) -> Vec<Span> {
        match kind {
            DiffLineKind::Context => {
                if let Some(old) = self.old_hl.as_mut() {
                    let _ = old.next_line(line);
                }
                self.new_hl.next_line(line)
            }
            DiffLineKind::Remove => {
                let old = self.old_hl.get_or_insert_with(|| self.new_hl.clone());
                old.next_line(line)
            }
            DiffLineKind::Add => {
                let _ = self.old_hl.get_or_insert_with(|| self.new_hl.clone());
                self.new_hl.next_line(line)
            }
        }
    }

    /// Advances only the old stream (used for omitted lines before a hunk).
    pub fn advance_old(&mut self, line: &str) {
        let old = self.old_hl.get_or_insert_with(|| self.new_hl.clone());
        let _ = old.next_line(line);
    }

    /// Advances only the new stream (used for omitted lines before a hunk).
    pub fn advance_new(&mut self, line: &str) {
        let _ = self.old_hl.get_or_insert_with(|| self.new_hl.clone());
        let _ = self.new_hl.next_line(line);
    }
}

/// Content-and-path key identifying a `ParsedDiffFile`'s syntax tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileDiffSyntaxKey {
    path_hash: u64,
    path_len: usize,
    content_hash: u64,
    total_lines: usize,
    total_bytes: usize,
}

/// Computes a syntax cache key for `file`, returning `None` when the file has no known grammar or
/// exceeds the line/byte caps for synchronous/incremental highlighting.
pub fn file_syntax_key(file: &ParsedDiffFile) -> Option<FileDiffSyntaxKey> {
    let lang = diff_language(&file.path);
    if !has_syntax(lang) {
        return None;
    }
    let total_lines: usize = file.hunks.iter().map(|h| h.lines.len()).sum();
    if total_lines == 0 || total_lines > MAX_HIGHLIGHT_LINES_PER_FILE {
        return None;
    }
    let mut total_bytes = 0usize;
    let mut content_hash = fnv_u64(FNV_OFFSET, file.hunks.len() as u64);
    for hunk in &file.hunks {
        content_hash = fnv_u64(content_hash, hunk.lines.len() as u64);
        for line in &hunk.lines {
            total_bytes = total_bytes.saturating_add(line.content.len());
            if total_bytes > MAX_HIGHLIGHT_BYTES_PER_FILE {
                return None;
            }
            content_hash = fnv_bytes(content_hash, line.kind.as_bytes());
            content_hash = fnv_bytes(content_hash, b"\0");
            content_hash = fnv_bytes(content_hash, line.content.as_bytes());
            content_hash = fnv_bytes(content_hash, b"\n");
        }
    }
    Some(FileDiffSyntaxKey {
        path_hash: fnv_bytes(FNV_OFFSET, file.path.as_bytes()),
        path_len: file.path.len(),
        content_hash,
        total_lines,
        total_bytes,
    })
}

struct FileDiffSyntax {
    hunk_offsets: Vec<usize>,
    tokens: Tokens,
    span_count: usize,
    highlighter: Option<DualStreamHighlighter>,
    next_hunk: usize,
    next_line: usize,
    last_used: u64,
}

impl FileDiffSyntax {
    fn new(file: &ParsedDiffFile, lang: &str, tick: u64) -> Option<Self> {
        let highlighter = DualStreamHighlighter::new(lang)?;
        let mut hunk_offsets = Vec::with_capacity(file.hunks.len());
        let mut offset = 0usize;
        for hunk in &file.hunks {
            hunk_offsets.push(offset);
            offset += hunk.lines.len();
        }
        Some(Self {
            hunk_offsets,
            tokens: Tokens::default(),
            span_count: 0,
            highlighter: Some(highlighter),
            next_hunk: 0,
            next_line: 0,
            last_used: tick,
        })
    }

    fn flat_index(&self, hunk_idx: usize, line_idx: usize) -> Option<usize> {
        let base = *self.hunk_offsets.get(hunk_idx)?;
        Some(base + line_idx)
    }

    /// Advances highlighting up to `target_flat_line` within `budget`. Returns `(needs_more, added_spans)`
    /// where `needs_more` is true only if `visible_flat_line` itself is not highlighted yet.
    fn advance_to(
        &mut self,
        file: &ParsedDiffFile,
        visible_flat_line: usize,
        target_flat_line: usize,
        budget: Duration,
    ) -> (bool, usize) {
        let Some(hl) = self.highlighter.as_mut() else {
            return (false, 0);
        };
        let wanted = target_flat_line.saturating_add(1);
        if self.tokens.len() >= wanted {
            return (false, 0);
        }
        let start = Instant::now();
        let mut added_spans = 0usize;
        while self.next_hunk < file.hunks.len() && self.tokens.len() < wanted {
            let hunk = &file.hunks[self.next_hunk];
            if self.next_line >= hunk.lines.len() {
                self.next_hunk += 1;
                self.next_line = 0;
                continue;
            }
            let line = &hunk.lines[self.next_line];
            let spans = if line.kind == "header" {
                Vec::new()
            } else {
                hl.next_line(DiffLineKind::from_protocol(&line.kind), &line.content)
            };
            added_spans += spans.len();
            self.tokens.push(spans);
            self.next_line += 1;
            if self.next_line >= hunk.lines.len() {
                self.next_hunk += 1;
                self.next_line = 0;
            }
            if start.elapsed() >= budget {
                break;
            }
        }
        self.span_count += added_spans;
        if self.next_hunk >= file.hunks.len() {
            self.highlighter = None;
        }
        let needs_more = self.highlighter.is_some() && self.tokens.len() <= visible_flat_line;
        (needs_more, added_spans)
    }

    fn spans_for(&self, hunk_idx: usize, line_idx: usize) -> &[Span] {
        let Some(flat) = self.flat_index(hunk_idx, line_idx) else {
            return &[];
        };
        if flat < self.tokens.len() {
            self.tokens.line(flat)
        } else {
            &[]
        }
    }
}

#[derive(Default)]
struct DiffSyntaxStore {
    entries: HashMap<FileDiffSyntaxKey, FileDiffSyntax>,
    total_spans: usize,
    tick: u64,
}

impl DiffSyntaxStore {
    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn evict_if_needed(&mut self, keep: FileDiffSyntaxKey) {
        while self.entries.len() > MAX_CACHED_FILES || self.total_spans > MAX_CACHED_SPANS {
            let victim = self
                .entries
                .iter()
                .filter(|&(&k, _)| k != keep)
                .min_by_key(|(_, v)| v.last_used)
                .map(|(&k, _)| k);
            let Some(victim) = victim else {
                break;
            };
            if let Some(removed) = self.entries.remove(&victim) {
                self.total_spans = self.total_spans.saturating_sub(removed.span_count);
            }
        }
    }
}

thread_local! {
    static DIFF_SYNTAX_CACHE: RefCell<DiffSyntaxStore> = RefCell::new(DiffSyntaxStore::default());
}

const PREFETCHED_DIFFS: usize = 8;
static PREFETCHED_SYNTAX: Mutex<VecDeque<(FileDiffSyntaxKey, FileDiffSyntax)>> =
    Mutex::new(VecDeque::new());
static PREFETCHED_DETAILS: Mutex<VecDeque<CachedDetailDiff>> = Mutex::new(VecDeque::new());

fn keep_prefetched<T>(cache: &Mutex<VecDeque<T>>, result: T) {
    let evicted = {
        let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
        let evicted = (cache.len() == PREFETCHED_DIFFS)
            .then(|| cache.pop_front())
            .flatten();
        cache.push_back(result);
        evicted
    };
    drop(evicted);
}

pub(crate) fn prefetch_file_diff(file: &ParsedDiffFile) -> bool {
    if !crate::diff_stream::prefetchable_file(file) {
        return true;
    }
    let file = ParsedDiffFile {
        path: file.path.clone(),
        hunks: file
            .hunks
            .iter()
            .map(|hunk| crate::protocol::DiffHunk {
                lines: hunk.lines.clone(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::prefetch::submit(move || {
        let Some(key) = file_syntax_key(&file) else {
            return;
        };
        if PREFETCHED_SYNTAX
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|(cached, _)| *cached == key)
        {
            return;
        }
        let Some(mut syntax) = FileDiffSyntax::new(&file, diff_language(&file.path), 0) else {
            return;
        };
        syntax.advance_to(&file, 0, key.total_lines - 1, Duration::MAX);
        keep_prefetched(&PREFETCHED_SYNTAX, (key, syntax));
    })
}

fn take_prefetched_file(key: FileDiffSyntaxKey, store: &mut DiffSyntaxStore, tick: u64) {
    let warmed = {
        let mut cache = PREFETCHED_SYNTAX.lock().unwrap_or_else(|e| e.into_inner());
        cache
            .iter()
            .position(|(cached, _)| *cached == key)
            .and_then(|pos| cache.remove(pos))
    };
    if let Some((_, mut warmed)) = warmed {
        warmed.last_used = tick;
        if let Some(previous) = store.entries.insert(key, warmed) {
            store.total_spans -= previous.span_count;
        }
        store.total_spans += store.entries[&key].span_count;
        store.evict_if_needed(key);
    }
}

fn sample_diff_code(file: &ParsedDiffFile) -> String {
    let mut out = String::new();
    let mut lines = 0usize;
    for hunk in &file.hunks {
        for line in &hunk.lines {
            if line.kind == "header" {
                continue;
            }
            if lines >= 64 || out.len() >= 4_096 {
                return out;
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&line.content);
            lines += 1;
        }
    }
    out
}

/// Ensures syntax spans for `file` are computed up to `(max_visible_hunk, max_visible_line)`
/// (plus lookahead), within the per-frame UI budget. Returns `true` when additional lines remain
/// to be highlighted on the next frame (caller should request a repaint).
pub fn ensure_file_diff_highlighted(
    ctx: &egui::Context,
    file: &ParsedDiffFile,
    key: FileDiffSyntaxKey,
    max_visible_hunk: usize,
    max_visible_line: usize,
) -> bool {
    let lang = diff_language(&file.path);
    DIFF_SYNTAX_CACHE.with(|cell| {
        let mut store = cell.borrow_mut();
        let tick = store.next_tick();
        if store.entries.get(&key).is_none_or(|entry| {
            entry.highlighter.is_some()
                && entry
                    .flat_index(max_visible_hunk, max_visible_line)
                    .is_some_and(|visible| entry.tokens.len() <= visible)
        }) {
            take_prefetched_file(key, &mut store, tick);
        }
        if let Some(entry) = store.entries.get_mut(&key) {
            entry.last_used = tick;
            let Some(base) = entry.flat_index(max_visible_hunk, max_visible_line) else {
                return false;
            };
            if entry.highlighter.is_none() || entry.tokens.len() > base {
                #[cfg(test)]
                SYNTAX_HITS.set(SYNTAX_HITS.get() + 1);
                return false;
            }
            let target = base.saturating_add(LOOKAHEAD_LINES);
            let (needs_more, added) = entry.advance_to(file, base, target, HIGHLIGHT_STEP_BUDGET);
            store.total_spans += added;
            if added > 0 {
                store.evict_if_needed(key);
            }
            return needs_more;
        }
        drop(store);

        let sample = sample_diff_code(file);
        if !is_ready(lang, &sample, ctx) {
            return false;
        }

        #[cfg(test)]
        SYNTAX_MISSES.set(SYNTAX_MISSES.get() + 1);

        DIFF_SYNTAX_CACHE.with(|cell| {
            let mut store = cell.borrow_mut();
            let tick = store.next_tick();
            let Some(mut entry) = FileDiffSyntax::new(file, lang, tick) else {
                return false;
            };
            let base = entry.flat_index(max_visible_hunk, max_visible_line).unwrap_or(0);
            let target = base.saturating_add(LOOKAHEAD_LINES);
            let (needs_more, added) = entry.advance_to(file, base, target, HIGHLIGHT_STEP_BUDGET);
            store.total_spans += added;
            store.entries.insert(key, entry);
            store.evict_if_needed(key);
            needs_more
        })
    })
}

/// Borrows the cached syntax spans for `(hunk_idx, line_idx)` without allocation.
pub fn with_file_diff_spans<R>(
    key: Option<FileDiffSyntaxKey>,
    hunk_idx: usize,
    line_idx: usize,
    f: impl FnOnce(&[Span]) -> R,
) -> R {
    let Some(key) = key else {
        return f(&[]);
    };
    DIFF_SYNTAX_CACHE.with(|cell| {
        let store = cell.borrow();
        let spans = store
            .entries
            .get(&key)
            .map_or(&[][..], |entry| entry.spans_for(hunk_idx, line_idx));
        f(spans)
    })
}

// ---------------------------------------------------------------------------
// Bounded Shaped Galley Cache for Diff Lines
// ---------------------------------------------------------------------------

/// Complete cache key covering every input that influences a shaped diff line `Galley`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DiffGalleyKey {
    text_hash: u64,
    text_len: usize,
    spans_hash: u64,
    spans_len: usize,
    word_start: usize,
    word_end: usize,
    kind: u8,
    dark: bool,
    win2k: bool,
    winxp: bool,
    macos9: bool,
    tokyo_night: bool,
    catppuccin: bool,
    gruvbox: bool,
    rose_pine: bool,
    high_contrast: bool,
    nextstep: bool,
    eink: bool,
    surface: [u8; 4],
    foreground: [u8; 4],
    foreground_extra_muted: [u8; 4],
    diff_add_text: [u8; 4],
    diff_del_text: [u8; 4],
    diff_add_bg: [u8; 4],
    diff_del_bg: [u8; 4],
    font_size_bits: u32,
    font_family_hash: u64,
    wrap_width_bits: u32,
    ppp_bits: u32,
    atlas_resets: u32,
    ctx_uid: u64,
}

#[derive(Default)]
struct DiffGalleyStore {
    new: HashMap<DiffGalleyKey, Arc<Galley>>,
    old: HashMap<DiffGalleyKey, Arc<Galley>>,
}

impl DiffGalleyStore {
    fn get(&mut self, key: &DiffGalleyKey) -> Option<Arc<Galley>> {
        if let Some(galley) = self.new.get(key) {
            return Some(Arc::clone(galley));
        }
        let (k, galley) = self.old.remove_entry(key)?;
        self.insert(k, Arc::clone(&galley));
        Some(galley)
    }

    fn insert(&mut self, key: DiffGalleyKey, galley: Arc<Galley>) {
        if self.new.len() >= MAX_GALLEY_HALF {
            self.old = std::mem::take(&mut self.new);
        }
        self.new.insert(key, galley);
    }
}

thread_local! {
    static DIFF_GALLEY_CACHE: RefCell<DiffGalleyStore> = RefCell::new(DiffGalleyStore::default());
}

fn hash_font_family(family: &egui::FontFamily) -> u64 {
    match family {
        egui::FontFamily::Proportional => 1,
        egui::FontFamily::Monospace => 2,
        egui::FontFamily::Name(name) => fnv_bytes(fnv_u64(FNV_OFFSET, 3), name.as_bytes()),
    }
}

fn hash_spans(spans: &[Span]) -> u64 {
    let mut h = fnv_u64(FNV_OFFSET, spans.len() as u64);
    for span in spans {
        h = fnv_u64(h, span.range.start as u64);
        h = fnv_u64(h, span.range.end as u64);
        h = fnv_u64(h, span.token as u64);
    }
    h
}

/// Clamps `content` to `MAX_WRAPPED_DIFF_LINE_BYTES` on a valid UTF-8 boundary.
pub fn clamp_diff_line(content: &str) -> &str {
    if content.len() <= MAX_WRAPPED_DIFF_LINE_BYTES {
        return content;
    }
    let mut end = MAX_WRAPPED_DIFF_LINE_BYTES;
    while end > 0 && !content.is_char_boundary(end) {
        end -= 1;
    }
    &content[..end]
}

fn diff_kind_colors(p: &Palette, kind: DiffLineKind) -> (Color32, Color32) {
    match kind {
        DiffLineKind::Add => (p.diff_add_bg, p.diff_add_text),
        DiffLineKind::Remove => (p.diff_del_bg, p.diff_del_text),
        DiffLineKind::Context => (Color32::TRANSPARENT, Color32::TRANSPARENT),
    }
}

/// What code lies on where no frame has a fill.
fn bare_surface(p: &Palette) -> Color32 {
    crate::ui::glass::code_plate_color(p).unwrap_or(p.surface1)
}

/// Resolves the opaque background surface under the current UI region.
#[inline]
pub fn active_diff_surface(ui: &Ui, p: &Palette) -> Color32 {
    let bg = ui.stack().bg_color();
    if bg.is_opaque() { bg } else { bare_surface(p).blend(bg) }
}

/// Builds a syntax-highlighted + word-diff-composited `Galley` without consulting the cache.
#[allow(clippy::too_many_arguments)]
pub fn build_diff_galley_fresh(
    ui: &Ui,
    p: &Palette,
    surface: Color32,
    kind: DiffLineKind,
    content: &str,
    spans: &[Span],
    word_hl: Option<WordHighlight>,
    font: &FontId,
    wrap_width: f32,
) -> Arc<Galley> {
    let clamped = clamp_diff_line(content);
    let (row_bg, accent) = diff_kind_colors(p, kind);
    let colors = DiffColors::new(p, surface, row_bg, accent);
    let format = TextFormat {
        font_id: font.clone(),
        color: colors.row[0],
        ..Default::default()
    };
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width;
    append_diff_line(
        &mut job,
        clamped,
        spans,
        word_hl.map(|w| w.start..w.end),
        &format,
        &colors,
    );
    ui.painter().layout_job(job)
}

/// Shapes a diff line with language-aware syntax highlighting and optional word-diff highlight,
/// reusing cached galleys across frames whenever every render input matches.
#[allow(clippy::too_many_arguments)]
pub fn cached_diff_galley(
    ui: &Ui,
    p: &Palette,
    surface: Color32,
    kind: DiffLineKind,
    content: &str,
    spans: &[Span],
    word_hl: Option<WordHighlight>,
    font: &FontId,
    wrap_width: f32,
) -> Arc<Galley> {
    let clamped = clamp_diff_line(content);
    let (ppp_bits, atlas_resets) = frame_render_metrics(ui.ctx());
    let ctx_uid = frame_ctx_uid();
    let (word_start, word_end) = word_hl
        .filter(|h| h.start < h.end && h.end <= clamped.len())
        .map_or((0, 0), |h| (h.start, h.end));
    let key = DiffGalleyKey {
        text_hash: fnv_bytes(FNV_OFFSET, clamped.as_bytes()),
        text_len: clamped.len(),
        spans_hash: hash_spans(spans),
        spans_len: spans.len(),
        word_start,
        word_end,
        kind: match kind {
            DiffLineKind::Context => 0,
            DiffLineKind::Add => 1,
            DiffLineKind::Remove => 2,
        },
        dark: p.dark,
        win2k: p.win2k,
        winxp: p.winxp,
        macos9: p.macos9,
        tokyo_night: p.tokyo_night,
        catppuccin: p.catppuccin,
        gruvbox: p.gruvbox,
        rose_pine: p.rose_pine,
        high_contrast: p.high_contrast,
        nextstep: p.nextstep,
        eink: p.eink,
        surface: surface.to_array(),
        foreground: p.foreground.to_array(),
        foreground_extra_muted: p.foreground_extra_muted.to_array(),
        diff_add_text: p.diff_add_text.to_array(),
        diff_del_text: p.diff_del_text.to_array(),
        diff_add_bg: p.diff_add_bg.to_array(),
        diff_del_bg: p.diff_del_bg.to_array(),
        font_size_bits: font.size.to_bits(),
        font_family_hash: hash_font_family(&font.family),
        wrap_width_bits: wrap_width.to_bits(),
        ppp_bits,
        atlas_resets,
        ctx_uid,
    };

    DIFF_GALLEY_CACHE.with(|cell| {
        if let Some(galley) = cell.borrow_mut().get(&key) {
            #[cfg(test)]
            GALLEY_HITS.set(GALLEY_HITS.get() + 1);
            return galley;
        }
        #[cfg(test)]
        GALLEY_MISSES.set(GALLEY_MISSES.get() + 1);
        let galley =
            build_diff_galley_fresh(ui, p, surface, kind, clamped, spans, word_hl, font, wrap_width);
        cell.borrow_mut().insert(key, Arc::clone(&galley));
        galley
    })
}

// ---------------------------------------------------------------------------
// Cached Inline Tool-Call Detail Diff (`ui/timeline.rs`, `ui/timeline_tasks.rs`)
// ---------------------------------------------------------------------------

/// One rendered row of an inline tool-call diff.
#[derive(Clone, Debug)]
pub struct DetailDiffRow {
    pub sign: char,
    pub text: String,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub word_highlight: Option<WordHighlight>,
    pub lang_idx: u16,
    /// True when this row begins a new file section inside a multi-file patch.
    pub file_boundary: bool,
}

/// Prepared, word-diffed, and syntax-highlighted inline tool-call diff.
#[derive(Clone, Debug)]
pub struct PreparedDetailDiff {
    pub rows: Vec<DetailDiffRow>,
    pub hidden: usize,
    pub max_line_number: u32,
    langs: Vec<String>,
    tokens: Tokens,
    highlighted: bool,
    too_large: bool,
}

impl PreparedDetailDiff {
    pub fn spans_for(&self, row_idx: usize) -> &[Span] {
        if row_idx < self.tokens.len() {
            self.tokens.line(row_idx)
        } else {
            &[]
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct DetailDiffKey {
    path_hash: u64,
    path_len: usize,
    mode: u8,
    a_hash: u64,
    a_len: usize,
    b_hash: u64,
    b_len: usize,
    max_lines: usize,
}

struct CachedDetailDiff {
    key: DetailDiffKey,
    diff: PreparedDetailDiff,
}

thread_local! {
    static DETAIL_DIFF_CACHE: RefCell<Vec<CachedDetailDiff>> = const { RefCell::new(Vec::new()) };
}

fn detail_path(detail: &ToolCallDetail) -> Option<&str> {
    detail
        .file_path
        .as_deref()
        .or(detail.path.as_deref())
        .filter(|s| !s.is_empty())
}

/// Parses `@@ -old[,count] +new[,count] @@` returning `(old_start, new_start)`.
pub fn parse_hunk_starts(header: &str) -> (Option<u32>, Option<u32>) {
    let Some(rest) = header.strip_prefix("@@ ") else {
        return (None, None);
    };
    let mut old_start = None;
    let mut new_start = None;
    for part in rest.split_whitespace() {
        if part == "@@" {
            break;
        }
        if let Some(s) = part.strip_prefix('-') {
            let num = s.split(',').next().unwrap_or("");
            old_start = num.parse::<u32>().ok();
        } else if let Some(s) = part.strip_prefix('+') {
            let num = s.split(',').next().unwrap_or("");
            new_start = num.parse::<u32>().ok();
        }
    }
    (old_start, new_start)
}

fn path_from_diff_git(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("diff --git ")?;
    if let Some((_, b)) = rest.rsplit_once(" \"b/") {
        return Some(b.trim().trim_end_matches('"'));
    }
    if let Some((_, b)) = rest.rsplit_once(" b/") {
        return Some(b.trim().trim_matches('"'));
    }
    rest.split_whitespace().last().map(|s| {
        let s = s.trim_matches('"');
        s.strip_prefix("b/")
            .or_else(|| s.strip_prefix("a/"))
            .unwrap_or(s)
    })
}

fn path_from_patch_header(line: &str) -> Option<&str> {
    let rest = line
        .strip_prefix("+++ ")
        .or_else(|| line.strip_prefix("--- "))?
        .split('\t')
        .next()?
        .trim()
        .trim_matches('"');
    if rest.is_empty() || rest == "/dev/null" {
        return None;
    }
    Some(rest.strip_prefix("b/").or_else(|| rest.strip_prefix("a/")).unwrap_or(rest))
}

fn intern_lang(langs: &mut Vec<String>, lang: &str) -> u16 {
    if let Some(idx) = langs.iter().position(|existing| existing == lang) {
        return idx as u16;
    }
    let idx = langs.len().min(u16::MAX as usize);
    if idx == langs.len() {
        langs.push(lang.to_owned());
    }
    idx as u16
}

fn pair_detail_word_diffs(rows: &mut [DetailDiffRow]) {
    let mut i = 0;
    let n = rows.len();
    while i < n {
        if rows[i].sign != '-' {
            i += 1;
            continue;
        }
        let rem_start = i;
        i += 1;
        while i < n && rows[i].sign == '-' && !rows[i].file_boundary {
            i += 1;
        }
        let rem_end = i;
        let add_start = i;
        while i < n && rows[i].sign == '+' && !rows[i].file_boundary {
            i += 1;
        }
        let add_end = i;
        let paired = (rem_end - rem_start).min(add_end - add_start);
        for offset in 0..paired {
            let (old_hl, new_hl) = compute_word_diff(
                &rows[rem_start + offset].text,
                &rows[add_start + offset].text,
            );
            rows[rem_start + offset].word_highlight = old_hl;
            rows[add_start + offset].word_highlight = new_hl;
        }
    }
}

fn build_prepared_detail_diff(detail: &ToolCallDetail, max_lines: usize) -> PreparedDetailDiff {
    let default_lang = detail_path(detail).map(diff_language).unwrap_or("");
    let mut langs = Vec::new();
    let default_lang_idx = intern_lang(&mut langs, default_lang);

    let mut rows: Vec<DetailDiffRow> = Vec::new();
    let mut shown = 0usize;
    let mut max_line_number = 0u32;
    let mut total_bytes = 0usize;

    let mut push_row = |sign: char,
                        text: &str,
                        old_line: Option<u32>,
                        new_line: Option<u32>,
                        lang_idx: u16,
                        file_boundary: bool| {
        shown += 1;
        if shown <= max_lines {
            total_bytes = total_bytes.saturating_add(text.len());
            if let Some(n) = old_line {
                max_line_number = max_line_number.max(n);
            }
            if let Some(n) = new_line {
                max_line_number = max_line_number.max(n);
            }
            rows.push(DetailDiffRow {
                sign,
                text: text.to_owned(),
                old_line,
                new_line,
                word_highlight: None,
                lang_idx,
                file_boundary,
            });
        }
    };

    if let Some(diff) = detail.unified_diff.as_deref().filter(|d| !d.is_empty()) {
        let multi_file = diff.lines().filter(|l| l.starts_with("diff --git ")).count() > 1;
        let mut in_hunk = false;
        let mut cur_lang_idx = default_lang_idx;
        let mut old_cur: Option<u32> = None;
        let mut new_cur: Option<u32> = None;
        let mut next_is_boundary = false;

        for text in diff.lines() {
            if text.starts_with("diff --git ") {
                in_hunk = false;
                old_cur = None;
                new_cur = None;
                next_is_boundary = true;
                if let Some(path) = path_from_diff_git(text) {
                    cur_lang_idx = intern_lang(&mut langs, diff_language(path));
                }
                if multi_file {
                    push_row('@', text, None, None, cur_lang_idx, true);
                    next_is_boundary = false;
                }
                continue;
            }
            if !in_hunk {
                if text.starts_with("+++") {
                    if let Some(path) = path_from_patch_header(text) {
                        cur_lang_idx = intern_lang(&mut langs, diff_language(path));
                    }
                    continue;
                }
                if text.starts_with("---") {
                    if langs.get(cur_lang_idx as usize).is_some_and(String::is_empty)
                        && let Some(path) = path_from_patch_header(text)
                    {
                        cur_lang_idx = intern_lang(&mut langs, diff_language(path));
                    }
                    continue;
                }
                if text.starts_with("index ")
                    || text.starts_with("old mode ")
                    || text.starts_with("new mode ")
                    || text.starts_with("deleted file mode ")
                    || text.starts_with("new file mode ")
                    || text.starts_with("copy from ")
                    || text.starts_with("copy to ")
                    || text.starts_with("rename from ")
                    || text.starts_with("rename to ")
                    || text.starts_with("similarity index ")
                    || text.starts_with("dissimilarity index ")
                {
                    continue;
                }
            }
            if text.starts_with("@@") {
                in_hunk = true;
                let (o, n) = parse_hunk_starts(text);
                old_cur = o;
                new_cur = n;
                push_row('@', text, None, None, cur_lang_idx, next_is_boundary);
                next_is_boundary = false;
                continue;
            }
            if text.starts_with("\\ No newline") {
                push_row('@', text, None, None, cur_lang_idx, false);
                continue;
            }
            match text.chars().next() {
                Some('+') => {
                    let n = new_cur;
                    if let Some(v) = new_cur.as_mut() {
                        *v += 1;
                    }
                    push_row('+', &text[1..], None, n, cur_lang_idx, next_is_boundary);
                    next_is_boundary = false;
                }
                Some('-') => {
                    let o = old_cur;
                    if let Some(v) = old_cur.as_mut() {
                        *v += 1;
                    }
                    push_row('-', &text[1..], o, None, cur_lang_idx, next_is_boundary);
                    next_is_boundary = false;
                }
                Some(' ') => {
                    let (o, n) = (old_cur, new_cur);
                    if let Some(v) = old_cur.as_mut() {
                        *v += 1;
                    }
                    if let Some(v) = new_cur.as_mut() {
                        *v += 1;
                    }
                    push_row(' ', &text[1..], o, n, cur_lang_idx, next_is_boundary);
                    next_is_boundary = false;
                }
                Some('@') => {
                    push_row('@', text, None, None, cur_lang_idx, next_is_boundary);
                    next_is_boundary = false;
                }
                _ => {
                    let (o, n) = (old_cur, new_cur);
                    if let Some(v) = old_cur.as_mut() {
                        *v += 1;
                    }
                    if let Some(v) = new_cur.as_mut() {
                        *v += 1;
                    }
                    push_row(' ', text, o, n, cur_lang_idx, next_is_boundary);
                    next_is_boundary = false;
                }
            }
        }
    } else {
        match (detail.old_string.as_deref(), detail.new_string.as_deref()) {
            (Some(old), Some(new)) if !old.is_empty() && !new.is_empty() => {
                let mut old_cur: Option<u32> = None;
                let mut new_cur: Option<u32> = None;
                with_unified_diff(old, new, |lines| {
                    for diff_line in lines {
                        match diff_line.sign {
                            '@' => {
                                let (o, n) = parse_hunk_starts(&diff_line.text);
                                old_cur = o;
                                new_cur = n;
                                push_row('@', &diff_line.text, None, None, default_lang_idx, false);
                            }
                            '+' => {
                                let n = new_cur;
                                if let Some(v) = new_cur.as_mut() {
                                    *v += 1;
                                }
                                push_row('+', &diff_line.text, None, n, default_lang_idx, false);
                            }
                            '-' => {
                                let o = old_cur;
                                if let Some(v) = old_cur.as_mut() {
                                    *v += 1;
                                }
                                push_row('-', &diff_line.text, o, None, default_lang_idx, false);
                            }
                            _ => {
                                let (o, n) = (old_cur, new_cur);
                                if let Some(v) = old_cur.as_mut() {
                                    *v += 1;
                                }
                                if let Some(v) = new_cur.as_mut() {
                                    *v += 1;
                                }
                                push_row(' ', &diff_line.text, o, n, default_lang_idx, false);
                            }
                        }
                    }
                });
            }
            (old, new) => {
                let mut old_no = 1u32;
                for text in old.into_iter().flat_map(str::lines) {
                    push_row('-', text, Some(old_no), None, default_lang_idx, false);
                    old_no += 1;
                }
                let mut new_no = 1u32;
                for text in new.into_iter().flat_map(str::lines) {
                    push_row('+', text, None, Some(new_no), default_lang_idx, false);
                    new_no += 1;
                }
            }
        }
    }

    pair_detail_word_diffs(&mut rows);

    let too_large = total_bytes > MAX_HIGHLIGHT_BYTES_PER_FILE
        || shown > MAX_HIGHLIGHT_LINES_PER_FILE;
    let has_any_syntax = langs.iter().any(|l| has_syntax(l));

    PreparedDetailDiff {
        rows,
        hidden: shown.saturating_sub(max_lines),
        max_line_number,
        langs,
        tokens: Tokens::default(),
        highlighted: too_large || !has_any_syntax,
        too_large,
    }
}

fn highlight_prepared_detail(diff: &mut PreparedDetailDiff, detail: &ToolCallDetail) {
    if diff.highlighted || diff.too_large {
        return;
    }
    let mut tokens = Tokens::default();

    // When both full old/new snapshots are small, feed omitted prefix lines into each stream so
    // hunks deep inside `<style>` or multi-line blocks preserve accurate syntax context.
    let precontext: Option<(Vec<&str>, Vec<&str>)> = if detail.unified_diff.is_none() {
        match (detail.old_string.as_deref(), detail.new_string.as_deref()) {
            (Some(old), Some(new))
                if !old.is_empty()
                    && !new.is_empty()
                    && old.len().saturating_add(new.len()) <= MAX_DETAIL_PRECONTEXT_BYTES =>
            {
                let old_lines: Vec<&str> = old.lines().collect();
                let new_lines: Vec<&str> = new.lines().collect();
                if old_lines.len() <= MAX_DETAIL_PRECONTEXT_LINES
                    && new_lines.len() <= MAX_DETAIL_PRECONTEXT_LINES
                {
                    Some((old_lines, new_lines))
                } else {
                    None
                }
            }
            _ => None,
        }
    } else {
        None
    };

    let mut old_fed = 0usize;
    let mut new_fed = 0usize;
    let mut active_lang: Option<u16> = None;
    let mut active_hl: Option<DualStreamHighlighter> = None;

    for row in &diff.rows {
        if row.file_boundary || active_lang != Some(row.lang_idx) {
            let lang = diff
                .langs
                .get(row.lang_idx as usize)
                .map_or("", String::as_str);
            active_hl = DualStreamHighlighter::new(lang);
            active_lang = Some(row.lang_idx);
        }
        if row.sign == '@' {
            if let (Some(hl), Some((old_lines, new_lines))) = (active_hl.as_mut(), &precontext) {
                let (o_start, n_start) = parse_hunk_starts(&row.text);
                let o_end = o_start
                    .map(|s| (s.saturating_sub(1) as usize).min(old_lines.len()))
                    .unwrap_or(old_fed);
                let n_end = n_start
                    .map(|s| (s.saturating_sub(1) as usize).min(new_lines.len()))
                    .unwrap_or(new_fed);
                // Advance identical pre-hunk prefix lines once while both streams are still shared.
                while old_fed < o_end
                    && new_fed < n_end
                    && old_fed == new_fed
                    && old_lines[old_fed] == new_lines[new_fed]
                {
                    let _ = hl.next_line(DiffLineKind::Context, old_lines[old_fed]);
                    old_fed += 1;
                    new_fed += 1;
                }
                while old_fed < o_end {
                    hl.advance_old(old_lines[old_fed]);
                    old_fed += 1;
                }
                while new_fed < n_end {
                    hl.advance_new(new_lines[new_fed]);
                    new_fed += 1;
                }
            }
            tokens.push(Vec::new());
            continue;
        }
        let kind = match row.sign {
            '+' => DiffLineKind::Add,
            '-' => DiffLineKind::Remove,
            _ => DiffLineKind::Context,
        };
        if precontext.is_some() {
            match kind {
                DiffLineKind::Context => {
                    old_fed += 1;
                    new_fed += 1;
                }
                DiffLineKind::Remove => old_fed += 1,
                DiffLineKind::Add => new_fed += 1,
            }
        }
        let spans = active_hl
            .as_mut()
            .map_or_else(Vec::new, |hl| hl.next_line(kind, &row.text));
        tokens.push(spans);
    }

    diff.tokens = tokens;
    diff.highlighted = true;
}

fn detail_diff_key(detail: &ToolCallDetail, max_lines: usize) -> DetailDiffKey {
    let path = detail_path(detail).unwrap_or("");
    let path_hash = fnv_bytes(FNV_OFFSET, path.as_bytes());
    let path_len = path.len();
    if let Some(diff) = detail.unified_diff.as_deref().filter(|d| !d.is_empty()) {
        DetailDiffKey {
            path_hash,
            path_len,
            mode: 1,
            a_hash: fnv_bytes(FNV_OFFSET, diff.as_bytes()),
            a_len: diff.len(),
            b_hash: 0,
            b_len: 0,
            max_lines,
        }
    } else {
        let old = detail.old_string.as_deref().unwrap_or("");
        let new = detail.new_string.as_deref().unwrap_or("");
        DetailDiffKey {
            path_hash,
            path_len,
            mode: if detail.unified_diff.is_some() { 3 } else { 2 },
            a_hash: fnv_bytes(FNV_OFFSET, old.as_bytes()),
            a_len: old.len(),
            b_hash: fnv_bytes(FNV_OFFSET, new.as_bytes()),
            b_len: new.len(),
            max_lines,
        }
    }
}

pub(crate) fn detail_prefetch_key(
    detail: &ToolCallDetail,
    max_lines: usize,
) -> Option<DetailDiffKey> {
    let texts = [&detail.unified_diff, &detail.old_string, &detail.new_string];
    let bytes = texts
        .iter()
        .filter_map(|text| text.as_ref())
        .map(String::len)
        .fold(0usize, usize::saturating_add);
    if bytes == 0
        || bytes > crate::diff_stream::PREFETCH_DIFF_BYTES
        || detail_path(detail).is_some_and(|path| path.len() > 4096)
    {
        return None;
    }
    Some(detail_diff_key(detail, max_lines))
}

pub(crate) fn prefetch_detail_diff(detail: &ToolCallDetail, key: DetailDiffKey) -> bool {
    if !crate::diff_stream::prefetchable_diff_lines(
        [&detail.unified_diff, &detail.old_string, &detail.new_string]
            .into_iter()
            .flatten()
            .flat_map(|text| text.lines()),
    ) || DETAIL_DIFF_CACHE.with_borrow(|cache| {
        cache
            .iter()
            .any(|entry| entry.key == key && entry.diff.highlighted)
    }) || PREFETCHED_DETAILS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|entry| entry.key == key)
    {
        return true;
    }
    let detail = ToolCallDetail {
        path: detail_path(detail).map(str::to_owned),
        unified_diff: detail.unified_diff.clone(),
        old_string: detail.old_string.clone(),
        new_string: detail.new_string.clone(),
        ..Default::default()
    };
    crate::prefetch::submit(move || {
        let mut diff = build_prepared_detail_diff(&detail, key.max_lines);
        highlight_prepared_detail(&mut diff, &detail);
        keep_prefetched(&PREFETCHED_DETAILS, CachedDetailDiff { key, diff });
    })
}

/// Borrows the cached, word-diffed, and syntax-highlighted `PreparedDetailDiff` for `detail`.
pub fn with_prepared_detail_diff<R>(
    ctx: &egui::Context,
    detail: &ToolCallDetail,
    max_lines: usize,
    f: impl FnOnce(&PreparedDetailDiff) -> R,
) -> R {
    let key = detail_diff_key(detail, max_lines);
    DETAIL_DIFF_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if !cache.iter().any(|entry| entry.key == key) {
            let warmed = {
                let mut ready = PREFETCHED_DETAILS.lock().unwrap_or_else(|e| e.into_inner());
                ready
                    .iter()
                    .position(|entry| entry.key == key)
                    .and_then(|pos| ready.remove(pos))
            };
            if let Some(warmed) = warmed {
                if cache.len() == MAX_CACHED_DETAIL_DIFFS {
                    cache.pop();
                }
                cache.insert(0, warmed);
            }
        }
        if let Some(pos) = cache.iter().position(|entry| entry.key == key) {
            if pos != 0 {
                let entry = cache.remove(pos);
                cache.insert(0, entry);
            }
            #[cfg(test)]
            DETAIL_HITS.set(DETAIL_HITS.get() + 1);
        } else {
            #[cfg(test)]
            DETAIL_MISSES.set(DETAIL_MISSES.get() + 1);
            let diff = build_prepared_detail_diff(detail, max_lines);
            if cache.len() >= MAX_CACHED_DETAIL_DIFFS {
                cache.pop();
            }
            cache.insert(0, CachedDetailDiff { key, diff });
        }

        if !cache[0].diff.highlighted {
            let mut all_ready = true;
            for (lang_idx, lang) in cache[0].diff.langs.iter().enumerate() {
                if !has_syntax(lang) {
                    continue;
                }
                let mut sample = String::new();
                for row in cache[0]
                    .diff
                    .rows
                    .iter()
                    .filter(|r| r.lang_idx as usize == lang_idx && r.sign != '@')
                    .take(64)
                {
                    if sample.len() >= 4_096 {
                        break;
                    }
                    if !sample.is_empty() {
                        sample.push('\n');
                    }
                    sample.push_str(&row.text);
                }
                if !is_ready(lang, &sample, ctx) {
                    all_ready = false;
                }
            }
            if all_ready {
                highlight_prepared_detail(&mut cache[0].diff, detail);
            }
        }
        f(&cache[0].diff)
    })
}

#[inline]
fn fnv_u64(mut h: u64, v: u64) -> u64 {
    h ^= v;
    h = h.wrapping_mul(0x0100_0000_01b3);
    h
}

#[cfg(test)]
pub fn clear_caches_for_test() {
    DIFF_SYNTAX_CACHE.with(|c| *c.borrow_mut() = DiffSyntaxStore::default());
    DIFF_GALLEY_CACHE.with(|c| *c.borrow_mut() = DiffGalleyStore::default());
    DETAIL_DIFF_CACHE.with(|c| c.borrow_mut().clear());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::highlight::{LINES, MAX_LINE, Token};
    use crate::protocol::{DiffHunk, DiffLine};
    use crate::theme::{ThemeKind, contrast};
    use crate::ui::widgets::reset_atlas_next_pass;

    #[test]
    fn diff_highlight_prefetch_feeds_the_first_draw_without_tokenizing_on_the_ui_thread() {
        clear_caches_for_test();
        let ctx = egui::Context::default();
        let text = "let hover_prefetch = 42;";
        let file = ParsedDiffFile {
            path: "src/hover-prefetch-test.rs".into(),
            hunks: vec![DiffHunk {
                lines: vec![DiffLine {
                    kind: "add".into(),
                    content: text.into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let detail = ToolCallDetail {
            file_path: Some(file.path.clone()),
            unified_diff: Some(format!("@@ -0,0 +1 @@\n+{text}")),
            ..Default::default()
        };
        assert!(prefetch_file_diff(&file));
        assert!(prefetch_detail_diff(
            &detail,
            detail_prefetch_key(&detail, 400).unwrap()
        ));
        let (done, finished) = crossbeam_channel::bounded(0);
        assert!(crate::prefetch::submit(move || done.send(()).unwrap()));
        finished.recv().unwrap();

        let expected = DualStreamHighlighter::new("rs")
            .unwrap()
            .next_line(DiffLineKind::Add, text);
        assert!(!expected.is_empty());
        LINES.set(0);
        SYNTAX_HITS.set(0);
        DETAIL_HITS.set(0);
        let key = file_syntax_key(&file).unwrap();
        assert!(!ensure_file_diff_highlighted(&ctx, &file, key, 0, 0));
        with_file_diff_spans(Some(key), 0, 0, |spans| assert_eq!(spans, expected));
        with_prepared_detail_diff(&ctx, &detail, 400, |diff| {
            let line = diff.rows.iter().position(|row| row.text == text).unwrap();
            assert_eq!(diff.spans_for(line), expected);
        });
        assert_eq!(LINES.get(), 0);
        assert_eq!(SYNTAX_HITS.get(), 1);
        assert_eq!(DETAIL_HITS.get(), 1);
    }

    fn warm(lang: &str, sample: &str, ctx: &egui::Context) {
        let start = Instant::now();
        while !is_ready(lang, sample, ctx) {
            assert!(start.elapsed().as_secs() < 30, "grammar {lang} timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn token_for(line: &str, spans: &[Span], needle: &str) -> Token {
        let at = line.find(needle).unwrap_or_else(|| panic!("missing {needle:?} in {line:?}"));
        let end = at + needle.len();
        spans
            .iter()
            .find(|s| s.range.start <= at && s.range.end >= end)
            .map_or(Token::Plain, |s| s.token)
    }

    fn galley_snapshot(galley: &Galley) -> Vec<(String, Color32, Color32, egui::CornerRadius)> {
        galley
            .job
            .sections
            .iter()
            .map(|s| {
                (
                    galley.job.text[s.byte_range.start.0..s.byte_range.end.0].to_owned(),
                    s.format.color,
                    s.format.background,
                    s.format.background_corner_radius,
                )
            })
            .collect()
    }

    #[test]
    fn html_with_style_highlights_css_on_added_removed_and_context_lines() {
        let mut hl = DualStreamHighlighter::new("html").expect("html grammar");
        let lines = [
            (DiffLineKind::Context, "<!DOCTYPE html>"),
            (DiffLineKind::Context, "<html lang=\"en\">"),
            (DiffLineKind::Context, "<head>"),
            (
                DiffLineKind::Remove,
                "  <title>zfsdedup - OpenZFS Offline Dedup Visualizer &amp; Benchmarks</title>",
            ),
            (
                DiffLineKind::Add,
                "  <meta name=\"description\" content=\"Interactive monograph\" />",
            ),
            (DiffLineKind::Context, "  <style>"),
            (DiffLineKind::Add, "    @font-face {"),
            (DiffLineKind::Add, "      font-family: \"Newsreader\";"),
            (DiffLineKind::Add, "      font-weight: 400 600;"),
            (DiffLineKind::Add, "    }"),
            (DiffLineKind::Context, "    :root {"),
            (DiffLineKind::Remove, "      --bg: #0d1117;"),
            (DiffLineKind::Add, "      --bg: #0a0d12;"),
            (DiffLineKind::Context, "    }"),
            (DiffLineKind::Context, "  </style>"),
        ];

        let results: Vec<Vec<Span>> = lines
            .iter()
            .map(|&(kind, text)| hl.next_line(kind, text))
            .collect();

        // HTML tags and attributes on context, removed, and added lines.
        assert_eq!(token_for(lines[1].1, &results[1], "html"), Token::Tag);
        assert_eq!(token_for(lines[1].1, &results[1], "lang"), Token::Constant);
        assert_eq!(token_for(lines[1].1, &results[1], "\"en\""), Token::Text);
        assert_eq!(token_for(lines[3].1, &results[3], "title"), Token::Tag);
        assert_eq!(token_for(lines[4].1, &results[4], "meta"), Token::Tag);
        assert_eq!(token_for(lines[4].1, &results[4], "description"), Token::Text);
        assert_eq!(token_for(lines[5].1, &results[5], "style"), Token::Tag);

        // Embedded CSS inside `<style>` on added, context, and removed lines.
        assert_ne!(token_for(lines[6].1, &results[6], "font-face"), Token::Plain);
        assert_eq!(token_for(lines[7].1, &results[7], "font-family"), Token::Constant);
        assert_eq!(token_for(lines[7].1, &results[7], "\"Newsreader\""), Token::Text);
        assert_eq!(token_for(lines[8].1, &results[8], "400"), Token::Constant);
        assert_eq!(token_for(lines[10].1, &results[10], "root"), Token::Constant);
        assert_eq!(token_for(lines[11].1, &results[11], "#0d1117"), Token::Constant);
        assert_eq!(token_for(lines[12].1, &results[12], "#0a0d12"), Token::Constant);
        assert_eq!(token_for(lines[14].1, &results[14], "style"), Token::Tag);
    }

    #[test]
    fn unclosed_comment_on_removed_or_added_side_never_corrupts_opposite_side() {
        // Case 1: unclosed `/*` in a removed line must NOT turn added or context lines into comments.
        let mut hl = DualStreamHighlighter::new("rs").expect("rust grammar");
        let _ = hl.next_line(DiffLineKind::Context, "fn demo() {");
        let rem_open = hl.next_line(DiffLineKind::Remove, "    /* unclosed old comment");
        let rem_body = hl.next_line(DiffLineKind::Remove, "    let stale = 1;");
        let added = hl.next_line(DiffLineKind::Add, "    let fresh = 42;");
        let ctx_after = hl.next_line(DiffLineKind::Context, "    let kept = 7;");

        assert_eq!(token_for("    /* unclosed old comment", &rem_open, "unclosed"), Token::Comment);
        assert_eq!(token_for("    let stale = 1;", &rem_body, "let"), Token::Comment);
        assert_eq!(token_for("    let fresh = 42;", &added, "let"), Token::Keyword);
        assert_eq!(token_for("    let fresh = 42;", &added, "42"), Token::Constant);
        assert_eq!(token_for("    let kept = 7;", &ctx_after, "let"), Token::Keyword);
        assert_eq!(token_for("    let kept = 7;", &ctx_after, "7"), Token::Constant);

        // Case 2: unclosed `/*` in an added line must NOT turn subsequent removed lines into comments.
        let mut hl2 = DualStreamHighlighter::new("rs").expect("rust grammar");
        let _ = hl2.next_line(DiffLineKind::Context, "fn demo() {");
        let _ = hl2.next_line(DiffLineKind::Add, "    /* unclosed new comment");
        let rem_after = hl2.next_line(DiffLineKind::Remove, "    let old_val = 99;");
        assert_eq!(token_for("    let old_val = 99;", &rem_after, "let"), Token::Keyword);
        assert_eq!(token_for("    let old_val = 99;", &rem_after, "99"), Token::Constant);
    }

    #[test]
    fn word_diff_spans_composite_cleanly_over_syntax_tokens() {
        let p = Palette::for_theme(ThemeKind::Light);
        let line = "let total = old_count + 10;";
        let mut hl = LineHighlighter::new("rs").expect("rust grammar");
        let spans = hl.next_line(line);
        // Word diff covers `old_count + 10` (spans plain identifier + operator + constant).
        let start = line.find("old_count").unwrap();
        let end = start + "old_count + 10".len();
        let colors = DiffColors::new(&p, p.surface1, p.diff_del_bg, p.diff_del_text);
        let mut job = LayoutJob::default();
        append_diff_line(&mut job, line, &spans, Some(start..end), &TextFormat::default(), &colors);

        assert_eq!(job.text, line);
        let mut highlighted_sections = 0usize;
        let mut saw_distinct_word_colors = std::collections::HashSet::new();
        for section in &job.sections {
            let r_start = section.byte_range.start.0;
            let r_end = section.byte_range.end.0;
            if r_start >= start && r_end <= end {
                highlighted_sections += 1;
                assert_eq!(section.format.background, colors.word_bg);
                saw_distinct_word_colors.insert(section.format.color);
                if r_start == start {
                    assert_eq!(section.format.background_corner_radius.nw, 3);
                    assert_eq!(section.format.background_corner_radius.sw, 3);
                } else {
                    assert_eq!(section.format.background_corner_radius.nw, 0);
                }
                if r_end == end {
                    assert_eq!(section.format.background_corner_radius.ne, 3);
                    assert_eq!(section.format.background_corner_radius.se, 3);
                } else {
                    assert_eq!(section.format.background_corner_radius.ne, 0);
                }
            } else {
                assert_eq!(section.format.background, Color32::TRANSPARENT);
            }
        }
        assert!(highlighted_sections >= 2, "expected multiple syntax tokens inside word-diff");
        assert!(
            saw_distinct_word_colors.len() >= 2,
            "expected distinct syntax colours inside word-diff span"
        );
    }

    #[test]
    fn code_is_readable_on_its_plate_over_every_part_of_the_glass_backdrop() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::splat(20.0));
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            let Some(g) = p.glass else { continue };
            for diff_kind in [DiffLineKind::Context, DiffLineKind::Add, DiffLineKind::Remove] {
                let (row_bg, accent) = diff_kind_colors(&p, diff_kind);
                let colors = DiffColors::new(&p, bare_surface(&p), row_bg, accent);
                for at in (0..=400).map(|i| egui::Pos2::new((i % 20) as f32, (i / 20) as f32)) {
                    let under = crate::ui::glass::card_color(screen, at, &p, g).blend(row_bg);
                    for token in Token::ALL {
                        let ratio = contrast(colors.row[token as usize], under);
                        assert!(ratio >= 4.5, "{kind:?} {diff_kind:?} {token:?} at {at:?} on {under:?}: {ratio:.2}");
                        if diff_kind == DiffLineKind::Context {
                            let ratio = contrast(token.color(&p), under);
                            assert!(ratio >= 4.5, "{kind:?} preview {token:?} at {at:?} on {under:?}: {ratio:.2}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn diff_token_colors_meet_wcag_aa_contrast_across_all_themes_and_surfaces() {
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            let min = p.least_contrast();
            for surface in [p.surface0, p.surface1, p.on_card().surface2, p.surface_sidebar] {
                for diff_kind in [DiffLineKind::Context, DiffLineKind::Add, DiffLineKind::Remove] {
                    let (row_bg, accent) = diff_kind_colors(&p, diff_kind);
                    let colors = DiffColors::new(&p, surface, row_bg, accent);
                    let row_surface = if row_bg == Color32::TRANSPARENT {
                        surface
                    } else {
                        surface.blend(row_bg)
                    };
                    let word_surface = if colors.word_bg == Color32::TRANSPARENT {
                        row_surface
                    } else {
                        row_surface.blend(colors.word_bg)
                    };
                    for token in Token::ALL {
                        let r_row = contrast(colors.row[token as usize], row_surface);
                        let r_word = contrast(colors.word[token as usize], word_surface);
                        assert!(
                            r_row >= min,
                            "{kind:?} {diff_kind:?} row {token:?}: contrast {r_row:.2} < {min}"
                        );
                        assert!(
                            r_word >= min,
                            "{kind:?} {diff_kind:?} word {token:?}: contrast {r_word:.2} < {min}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn syntax_cache_follows_visible_rows_reuses_hits_and_invalidates_on_path_or_content() {
        clear_caches_for_test();
        let ctx = egui::Context::default();
        warm("rs", "fn main() {}", &ctx);
        warm("html", "<html></html>", &ctx);

        let lines: Vec<DiffLine> = (0..400)
            .map(|i| DiffLine {
                kind: if i % 2 == 0 { "add".into() } else { "context".into() },
                content: format!("let value_{i} = {i};"),
                old_line_number: (i % 2 == 1).then_some(i as u32 + 1),
                new_line_number: Some(i as u32 + 1),
            })
            .collect();
        let file = ParsedDiffFile {
            path: "src/big.rs".into(),
            hunks: vec![DiffHunk {
                header: Some("@@ -1,200 +1,400 @@".into()),
                old_start: Some(1),
                new_start: Some(1),
                lines,
            }],
            ..Default::default()
        };

        let key = file_syntax_key(&file).expect("key");
        LINES.set(0);
        SYNTAX_HITS.set(0);
        SYNTAX_MISSES.set(0);

        // Only lines 0..=10 are visible: advance until visible rows finish, never tokenizing all 400.
        while ensure_file_diff_highlighted(&ctx, &file, key, 0, 10) {}
        let first_pass_lines = LINES.get();
        assert!(
            first_pass_lines > 10 && first_pass_lines < 120,
            "expected visible-row + lookahead tokenization, got {first_pass_lines} of 400"
        );
        assert_eq!(SYNTAX_MISSES.get(), 1);
        with_file_diff_spans(Some(key), 0, 0, |spans| {
            assert_eq!(token_for("let value_0 = 0;", spans, "let"), Token::Keyword);
        });
        with_file_diff_spans(Some(key), 0, 10, |spans| {
            assert_eq!(token_for("let value_10 = 10;", spans, "let"), Token::Keyword);
        });

        // Steady frame at the same viewport must be a 100% cache hit with zero syntect work.
        LINES.set(0);
        SYNTAX_HITS.set(0);
        let needs_more = ensure_file_diff_highlighted(&ctx, &file, key, 0, 10);
        assert!(!needs_more);
        assert_eq!(LINES.get(), 0, "steady frame must not re-run syntect");
        assert_eq!(SYNTAX_HITS.get(), 1);

        // Content change produces a new key and re-tokenizes.
        let mut modified = file.clone();
        modified.hunks[0].lines[0].content = "pub const X: usize = 9;".into();
        let mod_key = file_syntax_key(&modified).expect("mod key");
        assert_ne!(key, mod_key);
        while ensure_file_diff_highlighted(&ctx, &modified, mod_key, 0, 5) {}
        with_file_diff_spans(Some(mod_key), 0, 0, |spans| {
            assert_eq!(token_for("pub const X: usize = 9;", spans, "const"), Token::Keyword);
        });

        // Path/language change (`src/big.rs` -> `src/big.html`) produces a new key.
        let mut renamed = file.clone();
        renamed.path = "src/big.html".into();
        let renamed_key = file_syntax_key(&renamed).expect("renamed key");
        assert_ne!(key, renamed_key);
    }

    #[test]
    fn galley_cache_hits_on_steady_frame_and_matches_fresh_on_every_key_change() {
        clear_caches_for_test();
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        crate::mono_font::add_to(&mut fonts, crate::mono_font::INCLUDED);
        ctx.set_fonts(fonts);
        let base_p = Palette::for_theme(ThemeKind::PaseoDark);
        let line = "pub fn count(n: usize) -> usize { n + 1 }";
        let mut hl = LineHighlighter::new("rs").expect("rust");
        let spans_rs = hl.next_line(line);
        let mut hl_py = LineHighlighter::new("py").expect("py");
        let spans_py = hl_py.next_line(line);
        let font = FontId::monospace(12.0);
        let word = Some(WordHighlight { start: 34, end: 39 });

        let mut g1_opt = None;
        let mut g2_opt = None;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            GALLEY_HITS.set(0);
            GALLEY_MISSES.set(0);
            let g1 = cached_diff_galley(
                ui,
                &base_p,
                base_p.surface1,
                DiffLineKind::Add,
                line,
                &spans_rs,
                word,
                &font,
                240.0,
            );
            let g2 = cached_diff_galley(
                ui,
                &base_p,
                base_p.surface1,
                DiffLineKind::Add,
                line,
                &spans_rs,
                word,
                &font,
                240.0,
            );
            assert_eq!(GALLEY_MISSES.get(), 1);
            assert_eq!(GALLEY_HITS.get(), 1);
            assert!(Arc::ptr_eq(&g1, &g2), "steady frame must reuse exact Arc<Galley>");
            g1_opt = Some(g1);
            g2_opt = Some(g2);

            // Mutate every single key input one at a time and confirm miss + exact match to fresh.
            let check = |label: &str,
                         p: &Palette,
                         surface: Color32,
                         kind: DiffLineKind,
                         text: &str,
                         spans: &[Span],
                         word_hl: Option<WordHighlight>,
                         font: &FontId,
                         wrap_w: f32| {
                let before_misses = GALLEY_MISSES.get();
                let cached =
                    cached_diff_galley(ui, p, surface, kind, text, spans, word_hl, font, wrap_w);
                assert_eq!(
                    GALLEY_MISSES.get(),
                    before_misses + 1,
                    "{label}: expected cache miss"
                );
                let fresh =
                    build_diff_galley_fresh(ui, p, surface, kind, text, spans, word_hl, font, wrap_w);
                assert_eq!(
                    galley_snapshot(&cached),
                    galley_snapshot(&fresh),
                    "{label}: cached galley differs from fresh build"
                );
            };

            check("text", &base_p, base_p.surface1, DiffLineKind::Add, "pub fn other() {}", &spans_rs, word, &font, 240.0);
            check("spans", &base_p, base_p.surface1, DiffLineKind::Add, line, &spans_py, word, &font, 240.0);
            check("word_hl", &base_p, base_p.surface1, DiffLineKind::Add, line, &spans_rs, None, &font, 240.0);
            check("kind", &base_p, base_p.surface1, DiffLineKind::Remove, line, &spans_rs, word, &font, 240.0);
            let light = Palette::for_theme(ThemeKind::Light);
            check("light_theme", &light, light.surface1, DiffLineKind::Add, line, &spans_rs, word, &font, 240.0);
            let win2k = Palette::for_theme(ThemeKind::Windows2000);
            check("win2k_theme", &win2k, win2k.surface1, DiffLineKind::Add, line, &spans_rs, word, &font, 240.0);
            let winxp = Palette::for_theme(ThemeKind::WinXp);
            check("winxp_theme", &winxp, winxp.surface1, DiffLineKind::Add, line, &spans_rs, word, &font, 240.0);
            let vista = Palette::for_theme(ThemeKind::VistaAero);
            // A plugin can have the same surfaces and text without the colours of code.
            let catppuccin = Palette { catppuccin: true, ..base_p };
            check("catppuccin_code", &catppuccin, base_p.surface1, DiffLineKind::Add, line, &spans_rs, word, &font, 240.0);
            // A plugin can have the same surfaces and text without the colors of code.
            let gruvbox = Palette { gruvbox: true, ..base_p };
            check("gruvbox_code", &gruvbox, base_p.surface1, DiffLineKind::Add, line, &spans_rs, word, &font, 240.0);
            check("vista_theme", &vista, vista.surface1, DiffLineKind::Add, line, &spans_rs, word, &font, 240.0);
            let tokyo_night = Palette { tokyo_night: true, ..base_p };
            check("tokyo_night", &tokyo_night, base_p.surface1, DiffLineKind::Add, line, &spans_rs, word, &font, 240.0);
            let weighted = Palette { eink: true, ..base_p };
            check("weights", &weighted, base_p.surface1, DiffLineKind::Add, line, &spans_rs, word, &font, 240.0);
            check("surface", &base_p, base_p.surface0, DiffLineKind::Add, line, &spans_rs, word, &font, 240.0);
            check("font_size", &base_p, base_p.surface1, DiffLineKind::Add, line, &spans_rs, word, &FontId::monospace(14.0), 240.0);
            let bold_mono = crate::mono_font::face(12.0, true, false);
            check("font_family", &base_p, base_p.surface1, DiffLineKind::Add, line, &spans_rs, word, &bold_mono, 240.0);
            check("wrap_width", &base_p, base_p.surface1, DiffLineKind::Add, line, &spans_rs, word, &font, 120.0);
        });
        out.textures_delta.clear();

        // Scale (`pixels_per_point`) change must invalidate.
        ctx.set_pixels_per_point(2.0);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let before = GALLEY_MISSES.get();
            let cached = cached_diff_galley(
                ui,
                &base_p,
                base_p.surface1,
                DiffLineKind::Add,
                line,
                &spans_rs,
                word,
                &font,
                240.0,
            );
            assert_eq!(GALLEY_MISSES.get(), before + 1, "pixels_per_point change must miss");
            let fresh = build_diff_galley_fresh(
                ui,
                &base_p,
                base_p.surface1,
                DiffLineKind::Add,
                line,
                &spans_rs,
                word,
                &font,
                240.0,
            );
            assert_eq!(galley_snapshot(&cached), galley_snapshot(&fresh));
        });
        out.textures_delta.clear();

        // Glyph atlas reset must invalidate.
        reset_atlas_next_pass(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let before = GALLEY_MISSES.get();
            let cached = cached_diff_galley(
                ui,
                &base_p,
                base_p.surface1,
                DiffLineKind::Add,
                line,
                &spans_rs,
                word,
                &font,
                240.0,
            );
            assert_eq!(GALLEY_MISSES.get(), before + 1, "atlas reset must miss");
            let fresh = build_diff_galley_fresh(
                ui,
                &base_p,
                base_p.surface1,
                DiffLineKind::Add,
                line,
                &spans_rs,
                word,
                &font,
                240.0,
            );
            assert_eq!(galley_snapshot(&cached), galley_snapshot(&fresh));
        });
        out.textures_delta.clear();
    }

    #[test]
    fn detail_diff_preserves_pre_hunk_style_context_and_hits_cache() {
        clear_caches_for_test();
        let ctx = egui::Context::default();
        warm("html", "<html><style>:root{}</style></html>", &ctx);

        let old = [
            "<!DOCTYPE html>",
            "<html>",
            "<head>",
            "  <style>",
            "    body { margin: 0; }",
            "    main { padding: 1rem; }",
            "    h1 { font-size: 2rem; }",
            "    p { line-height: 1.5; }",
            "    :root {",
            "      --bg: #0d1117;",
            "    }",
            "  </style>",
            "</head>",
            "</html>",
        ]
        .join("\n");
        let new = old.replace("--bg: #0d1117;", "--bg: #0a0d12;");
        let detail = ToolCallDetail {
            file_path: Some("docs/index.html".into()),
            old_string: Some(old),
            new_string: Some(new),
            ..Default::default()
        };

        DETAIL_HITS.set(0);
        DETAIL_MISSES.set(0);
        LINES.set(0);
        with_prepared_detail_diff(&ctx, &detail, 400, |prep| {
            let rem_idx = prep.rows.iter().position(|r| r.sign == '-').expect("removed row");
            let add_idx = prep.rows.iter().position(|r| r.sign == '+').expect("added row");
            // Even though `<style>` is before the hunk, CSS token `#0d1117` / `#0a0d12` is highlighted.
            assert_eq!(
                token_for(&prep.rows[rem_idx].text, prep.spans_for(rem_idx), "#0d1117"),
                Token::Constant
            );
            assert_eq!(
                token_for(&prep.rows[add_idx].text, prep.spans_for(add_idx), "#0a0d12"),
                Token::Constant
            );
            assert!(prep.rows[rem_idx].word_highlight.is_some());
            assert!(prep.rows[add_idx].word_highlight.is_some());
        });
        assert_eq!(DETAIL_MISSES.get(), 1);

        // Second frame must hit cache with zero syntect calls.
        LINES.set(0);
        with_prepared_detail_diff(&ctx, &detail, 400, |_| {});
        assert_eq!(DETAIL_HITS.get(), 1);
        assert_eq!(LINES.get(), 0);
    }

    #[test]
    fn huge_lines_and_huge_diffs_fall_back_gracefully_to_plain_text() {
        // Huge single minified line (> MAX_LINE) skips syntect cleanly.
        let mut hl = DualStreamHighlighter::new("js").expect("js grammar");
        let minified = format!("const a = \"{}\";", "x".repeat(MAX_LINE + 500));
        LINES.set(0);
        assert!(hl.next_line(DiffLineKind::Add, &minified).is_empty());
        assert_eq!(LINES.get(), 0);

        // UTF-8 clamp near MAX_WRAPPED_DIFF_LINE_BYTES never panics on multi-byte characters.
        let unicode_long = "é".repeat(MAX_WRAPPED_DIFF_LINE_BYTES);
        let clamped = clamp_diff_line(&unicode_long);
        assert!(clamped.len() <= MAX_WRAPPED_DIFF_LINE_BYTES);
        assert!(unicode_long.is_char_boundary(clamped.len()));

        // Huge file exceeding MAX_HIGHLIGHT_LINES_PER_FILE returns None without tokenizing.
        let too_many_lines = ParsedDiffFile {
            path: "generated.rs".into(),
            hunks: vec![DiffHunk {
                lines: vec![
                    DiffLine {
                        kind: "add".into(),
                        content: "let x = 1;".into(),
                        ..Default::default()
                    };
                    MAX_HIGHLIGHT_LINES_PER_FILE + 1
                ],
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(file_syntax_key(&too_many_lines).is_none());

        // Huge file exceeding MAX_HIGHLIGHT_BYTES_PER_FILE returns None without tokenizing.
        let big_chunk = "a".repeat(2_048);
        let too_many_bytes = ParsedDiffFile {
            path: "bundle.js".into(),
            hunks: vec![DiffHunk {
                lines: vec![
                    DiffLine {
                        kind: "add".into(),
                        content: big_chunk,
                        ..Default::default()
                    };
                    (MAX_HIGHLIGHT_BYTES_PER_FILE / 2_048) + 2
                ],
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(file_syntax_key(&too_many_bytes).is_none());
    }

    #[test]
    fn diff_language_recognizes_common_config_and_build_files() {
        assert_eq!(diff_language("deploy/dockerfile.prod"), "dockerfile");
        assert_eq!(diff_language("Containerfile"), "dockerfile");
        assert_eq!(diff_language("Containerfile.dev"), "dockerfile");
        assert_eq!(diff_language("Justfile"), "Makefile");
        assert_eq!(diff_language("Justfile.ci"), "Makefile");
        assert_eq!(diff_language("BUILD"), "py");
        assert_eq!(diff_language("pkg/BUILD.bazel"), "py");
        assert_eq!(diff_language("WORKSPACE"), "py");
        assert_eq!(diff_language("CMakeLists.txt"), "cmake");
        assert_eq!(diff_language("Gemfile"), "rb");
        assert_eq!(diff_language("flake.lock"), "json");
        assert_eq!(diff_language("bun.lock"), "json");
        assert_eq!(diff_language("poetry.lock"), "toml");
        assert_eq!(diff_language("uv.lock"), "toml");
        assert_eq!(diff_language(".prettierrc"), "json");
        assert_eq!(diff_language(".env"), "sh");
        assert_eq!(diff_language(".env.local"), "sh");
    }

    #[test]
    fn quoted_git_diff_paths_resolve_language() {
        assert_eq!(
            path_from_diff_git(r#"diff --git "a/dir/my file.rs" "b/dir/my file.rs""#),
            Some("dir/my file.rs")
        );
        assert_eq!(
            path_from_patch_header("+++ \"b/dir/my file.rs\"\t2026-01-01"),
            Some("dir/my file.rs")
        );
        assert_eq!(
            diff_language(path_from_diff_git(r#"diff --git "a/my file.rs" "b/my file.rs""#).unwrap()),
            "rs"
        );
    }

    #[test]
    fn detail_diff_skips_git_extended_headers_and_handles_boundary_removals() {
        let patch = "\
diff --git a/old.rs b/new.rs
similarity index 90%
rename from old.rs
rename to new.rs
new file mode 100644
index 1111111..2222222 100644
--- a/old.rs
+++ b/new.rs
@@ -1,2 +1,2 @@
-let a = 1;
+let a = 2;
";
        let detail = ToolCallDetail {
            unified_diff: Some(patch.into()),
            ..Default::default()
        };
        let prep = build_prepared_detail_diff(&detail, 100);
        assert!(prep.rows.iter().all(|r| !r.text.starts_with("similarity index")));
        assert!(prep.rows.iter().all(|r| !r.text.starts_with("rename ")));
        assert!(prep.rows.iter().all(|r| !r.text.starts_with("new file mode")));

        // A `-` row with `file_boundary = true` must not loop infinitely in `pair_detail_word_diffs`.
        let mut rows = vec![
            DetailDiffRow {
                sign: '-',
                text: "let old_val = 1;".into(),
                old_line: Some(1),
                new_line: None,
                word_highlight: None,
                lang_idx: 0,
                file_boundary: true,
            },
            DetailDiffRow {
                sign: '+',
                text: "let new_val = 1;".into(),
                old_line: None,
                new_line: Some(1),
                word_highlight: None,
                lang_idx: 0,
                file_boundary: false,
            },
        ];
        pair_detail_word_diffs(&mut rows);
        assert!(rows[0].word_highlight.is_some());
        assert!(rows[1].word_highlight.is_some());
    }

    #[test]
    fn diff_caches_stay_strictly_bounded_under_churn() {
        clear_caches_for_test();
        let ctx = egui::Context::default();
        warm("rs", "fn main() {}", &ctx);
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let font = FontId::monospace(12.0);

        for i in 0..(MAX_CACHED_FILES + 24) {
            let file = ParsedDiffFile {
                path: format!("src/file_{i}.rs"),
                hunks: vec![DiffHunk {
                    lines: vec![DiffLine {
                        kind: "add".into(),
                        content: format!("let v_{i} = {i};"),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            };
            let key = file_syntax_key(&file).expect("key");
            while ensure_file_diff_highlighted(&ctx, &file, key, 0, 0) {}
        }
        DIFF_SYNTAX_CACHE.with(|c| {
            let store = c.borrow();
            assert!(store.entries.len() <= MAX_CACHED_FILES);
            assert!(store.total_spans <= MAX_CACHED_SPANS);
        });

        for i in 0..(MAX_CACHED_DETAIL_DIFFS + 16) {
            let detail = ToolCallDetail {
                file_path: Some(format!("src/d_{i}.rs")),
                unified_diff: Some(format!("@@ -1 +1 @@\n-let a = {i};\n+let b = {i};")),
                ..Default::default()
            };
            with_prepared_detail_diff(&ctx, &detail, 100, |_| {});
        }
        DETAIL_DIFF_CACHE.with(|c| {
            assert!(c.borrow().len() <= MAX_CACHED_DETAIL_DIFFS);
        });

        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            for i in 0..(MAX_GALLEY_HALF * 3) {
                let line = format!("let x_{i} = {i};");
                let _ = cached_diff_galley(
                    ui,
                    &p,
                    p.surface1,
                    DiffLineKind::Add,
                    &line,
                    &[],
                    None,
                    &font,
                    240.0,
                );
            }
        });
        out.textures_delta.clear();
        DIFF_GALLEY_CACHE.with(|c| {
            let store = c.borrow();
            assert!(store.new.len() + store.old.len() <= MAX_GALLEY_HALF * 2);
        });
    }
}
