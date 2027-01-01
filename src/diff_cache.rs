use crate::highlight::{LineHighlighter, Span};
use crate::protocol::line_diff::{LineOp, diff_line_ops};
#[cfg(test)]
use crate::protocol::line_diff::unified_diff_stats;
use crate::protocol::{DiffLine, FileEntry, ParsedDiffFile};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use crate::time::{Duration, Instant};

/// Display mode for diff lines (Unified vs side-by-side Split).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DiffViewMode {
    #[default]
    Unified,
    Split,
}

/// Top-level layout of the Changes tab: collapsible directory tree or scrolling multi-file diff.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChangesLayout {
    #[default]
    Tree,
    Diff,
}

/// Status filter chip for the Changes tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DiffStatusFilter {
    #[default]
    All,
    Modified,
    Added,
    Deleted,
    Unreviewed,
}

impl DiffStatusFilter {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Modified,
        Self::Added,
        Self::Deleted,
        Self::Unreviewed,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Modified => "M",
            Self::Added => "A",
            Self::Deleted => "D",
            Self::Unreviewed => "Unread",
        }
    }

    pub const fn matches(self, badge: FileStatusBadge, reviewed: bool) -> bool {
        match self {
            Self::All => true,
            Self::Modified => matches!(badge, FileStatusBadge::Modified | FileStatusBadge::Renamed),
            Self::Added => matches!(badge, FileStatusBadge::Added | FileStatusBadge::Untracked),
            Self::Deleted => matches!(badge, FileStatusBadge::Deleted),
            Self::Unreviewed => !reviewed,
        }
    }
}

/// Computes GitHub-style 5-block diffstat counts `(added_blocks, deleted_blocks, neutral_blocks)`.
pub fn diffstat_blocks(additions: u32, deletions: u32) -> (u8, u8, u8) {
    const SLOTS: u32 = 5;
    let total = additions.saturating_add(deletions);
    if total == 0 {
        return (0, 0, SLOTS as u8);
    }
    let filled = if total < SLOTS { total } else { SLOTS };
    let mut add = ((u64::from(additions) * u64::from(filled) + u64::from(total) / 2)
        / u64::from(total)) as u32;
    let mut del = filled.saturating_sub(add);
    if additions > 0 && add == 0 && filled > 0 {
        add = 1;
        del = filled.saturating_sub(1);
    }
    if deletions > 0 && del == 0 && filled > 1 {
        del = 1;
        add = filled.saturating_sub(1);
    }
    let neutral = SLOTS.saturating_sub(add + del);
    (add as u8, del as u8, neutral as u8)
}

/// Compact mark kind stored per bucket in the diff minimap rail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DiffMinimapMark {
    Empty = 0,
    Add = 1,
    Remove = 2,
    Mixed = 3,
    Header = 4,
}

/// Compact diff line count, like the server's (`0`, `141`, `1k`, `67.3k`, `1.2m`).
pub fn format_diff_count(value: u32) -> String {
    if value < 1_000 {
        return value.to_string();
    }
    if value < 1_000_000 {
        let tenths = (u64::from(value) * 10 + 500) / 1_000;
        if tenths < 10_000 {
            return if tenths.is_multiple_of(10) {
                format!("{}k", tenths / 10)
            } else {
                format!("{}.{}k", tenths / 10, tenths % 10)
            };
        }
    }
    let tenths = (u64::from(value) * 10 + 500_000) / 1_000_000;
    if tenths.is_multiple_of(10) {
        format!("{}m", tenths / 10)
    } else {
        format!("{}.{}m", tenths / 10, tenths % 10)
    }
}

/// Semantic kind of a diff line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffLineKind {
    Add,
    Remove,
    Context,
}

impl DiffLineKind {
    #[inline]
    pub fn from_protocol(kind: &str) -> Self {
        match kind {
            "add" | "addition" => Self::Add,
            "remove" | "delete" | "deletion" => Self::Remove,
            _ => Self::Context,
        }
    }
}

/// Compact file status badge (`M`, `A`, `D`, `R`, `?`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileStatusBadge {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
}

impl FileStatusBadge {
    pub fn from_file(file: &ParsedDiffFile) -> Self {
        if let Some(ref st) = file.status {
            match st.to_ascii_lowercase().as_str() {
                "added" | "add" | "a" | "new" => return Self::Added,
                "deleted" | "delete" | "removed" | "d" => return Self::Deleted,
                "renamed" | "rename" | "r" => return Self::Renamed,
                "untracked" | "?" | "??" => return Self::Untracked,
                "modified" | "mod" | "m" => return Self::Modified,
                _ => {}
            }
        }
        if file.is_new {
            return Self::Added;
        }
        if file.is_deleted {
            return Self::Deleted;
        }
        Self::Modified
    }
}

/// Byte range (`start..end`, guaranteed valid UTF-8 char boundaries) of the changed token span.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WordHighlight {
    pub start: usize,
    pub end: usize,
}

/// Zero-allocation index into `files[file_idx].hunks[hunk_idx].lines[line_idx]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffLineRef {
    pub file_idx: u32,
    pub hunk_idx: u32,
    pub line_idx: u32,
}

/// One side of a side-by-side (`SplitLine`) diff row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitCell {
    pub kind: DiffLineKind,
    pub line_num: Option<u32>,
    pub line_ref: DiffLineRef,
}

/// Pre-flattened row for `ScrollArea::show_viewport` virtualization (zero per-line heap allocs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlatDiffRow {
    FileHeader {
        file_idx: usize,
        status: FileStatusBadge,
        additions: u32,
        deletions: u32,
        collapsed: bool,
        /// Why the file has no lines to show.
        hidden: Option<&'static str>,
    },
    HunkHeader {
        file_idx: u32,
        hunk_idx: u32,
        /// `Some(line_idx)` when the header came from the hunk's first `"header"` line.
        header_line: Option<u32>,
    },
    UnifiedLine {
        kind: DiffLineKind,
        old_line: Option<u32>,
        new_line: Option<u32>,
        line_ref: DiffLineRef,
        /// Paired opposite-side line index within the same hunk for lazy word-diff highlighting.
        pair_line: Option<u32>,
    },
    SplitLine {
        left: Option<SplitCell>,
        right: Option<SplitCell>,
    },
}

/// Monospace columns `text` takes. egui draws a tab as four spaces.
#[inline]
pub fn display_columns(text: &str) -> usize {
    let bytes = text.as_bytes();
    if bytes.is_ascii() {
        let tabs = bytes.iter().filter(|&&b| b == b'\t').count();
        bytes.len() + tabs * 3
    } else {
        text.chars().map(|c| if c == '\t' { 4 } else { 1 }).sum()
    }
}

/// Compact bitset tracking which diff files are collapsed (supports arbitrary file counts).
#[derive(Clone, Debug, Default)]
pub struct CollapsedBitset {
    words: Vec<u64>,
}

impl CollapsedBitset {
    #[inline]
    pub fn is_collapsed(&self, idx: usize) -> bool {
        let word = idx / 64;
        let bit = idx % 64;
        self.words
            .get(word)
            .is_some_and(|w| (w & (1u64 << bit)) != 0)
    }

    pub fn toggle(&mut self, idx: usize) {
        let word = idx / 64;
        let bit = idx % 64;
        if word >= self.words.len() {
            self.words.resize(word + 1, 0);
        }
        self.words[word] ^= 1u64 << bit;
    }

    pub fn collapse_all(&mut self, count: usize) {
        let needed = count.div_ceil(64);
        self.words.clear();
        self.words.resize(needed, u64::MAX);
        let rem = count % 64;
        if rem != 0
            && let Some(last) = self.words.last_mut()
        {
            *last = (1u64 << rem) - 1;
        }
    }

    pub fn expand_all(&mut self) {
        self.words.clear();
    }

    pub fn all_collapsed(&self, count: usize) -> bool {
        if count == 0 {
            return false;
        }
        (0..count).all(|i| self.is_collapsed(i))
    }

    #[inline]
    pub fn fingerprint_hash(&self) -> u64 {
        let mut h = FNV_OFFSET;
        for &w in &self.words {
            if w != 0 {
                h = fnv_u64(h, w);
            } else {
                h = fnv_u64(h, 0x9E37_79B9_7F4A_7C15);
            }
        }
        h
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DiffFingerprint {
    file_count: usize,
    total_additions: u32,
    total_deletions: u32,
    path_hash: u64,
    mode: DiffViewMode,
    collapsed_hash: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DiffVersionKey {
    version: u64,
    mode: DiffViewMode,
    collapsed_hash: u64,
    single_path_hash: u64,
    file_count: usize,
}

/// Virtualized diff cache. Re-flattens only when fingerprint or version changes; steady-state
/// frames perform zero allocations and zero diff computation.
#[derive(Clone, Debug, Default)]
pub struct DiffCache {
    fingerprint: Option<DiffFingerprint>,
    version_key: Option<DiffVersionKey>,
    rows: Vec<FlatDiffRow>,
    wrapped_offsets: Option<([u32; 4], Vec<f32>)>,
    minimap_cache: Option<([u32; 4], usize, Vec<DiffMinimapMark>)>,
    file_headers: Vec<usize>,
    file_syntax_keys: Vec<Option<Option<crate::diff_highlight::FileDiffSyntaxKey>>>,
    max_line_number: usize,
    total_additions: u32,
    total_deletions: u32,
}

impl DiffCache {
    pub fn ensure_fresh(
        &mut self,
        files: &[ParsedDiffFile],
        mode: DiffViewMode,
        collapsed: &CollapsedBitset,
    ) {
        self.ensure_fresh_inner(files, 0, mode, collapsed, true);
    }

    /// O(1) steady-state freshness check keyed on `ExplorerState::diff_version`.
    pub fn ensure_fresh_versioned(
        &mut self,
        files: &[ParsedDiffFile],
        version: u64,
        mode: DiffViewMode,
        collapsed: &CollapsedBitset,
    ) {
        self.ensure_fresh_inner(files, version, mode, collapsed, true);
    }

    /// Populates the cache for a single file without its repeating `FileHeader` row.
    pub fn ensure_fresh_single(&mut self, file: &ParsedDiffFile, mode: DiffViewMode) {
        self.ensure_fresh_inner(
            std::slice::from_ref(file),
            0,
            mode,
            &CollapsedBitset::default(),
            false,
        );
    }

    /// O(1) steady-state single-file check keyed on `ExplorerState::diff_version`.
    pub fn ensure_fresh_single_versioned(
        &mut self,
        file: &ParsedDiffFile,
        version: u64,
        mode: DiffViewMode,
    ) {
        self.ensure_fresh_inner(
            std::slice::from_ref(file),
            version,
            mode,
            &CollapsedBitset::default(),
            false,
        );
    }

    fn ensure_fresh_inner(
        &mut self,
        files: &[ParsedDiffFile],
        version: u64,
        mode: DiffViewMode,
        collapsed: &CollapsedBitset,
        include_headers: bool,
    ) {
        let collapsed_hash = collapsed.fingerprint_hash();
        if version != 0 {
            let single_path_hash = if include_headers {
                0
            } else {
                files
                    .first()
                    .map_or(0, |f| fnv_bytes(FNV_OFFSET, f.path.as_bytes()))
            };
            let vkey = DiffVersionKey {
                version,
                mode,
                collapsed_hash,
                single_path_hash,
                file_count: files.len(),
            };
            if self.version_key == Some(vkey) {
                return;
            }
            self.version_key = Some(vkey);
            self.fingerprint = None;
        } else {
            self.version_key = None;
            let mut total_add: u32 = 0;
            let mut total_del: u32 = 0;
            let mut path_hash = FNV_OFFSET;
            if !include_headers {
                path_hash = fnv_u64(path_hash, 0x51A6_1E00);
            }
            for f in files {
                total_add = total_add.saturating_add(f.additions);
                total_del = total_del.saturating_add(f.deletions);
                path_hash = fnv_bytes(path_hash, f.path.as_bytes());
                if let Some(st) = f.status.as_deref() {
                    path_hash = fnv_bytes(path_hash, st.as_bytes());
                } else {
                    path_hash = fnv_u64(path_hash, 0);
                }
                path_hash = fnv_u64(path_hash, f.hunks.len() as u64);
                let total_lines: usize = f.hunks.iter().map(|h| h.lines.len()).sum();
                path_hash = fnv_u64(path_hash, total_lines as u64);
            }
            let fp = DiffFingerprint {
                file_count: files.len(),
                total_additions: total_add,
                total_deletions: total_del,
                path_hash,
                mode,
                collapsed_hash,
            };
            if self.fingerprint == Some(fp) {
                return;
            }
            self.fingerprint = Some(fp);
        }

        let mut total_add: u32 = 0;
        let mut total_del: u32 = 0;
        let mut est_rows: usize = 0;
        for (file_idx, file) in files.iter().enumerate() {
            total_add = total_add.saturating_add(file.additions);
            total_del = total_del.saturating_add(file.deletions);
            if include_headers {
                est_rows += 1;
            }
            let is_collapsed = include_headers && collapsed.is_collapsed(file_idx);
            let is_hidden = matches!(file.status.as_deref(), Some("binary" | "too_large"))
                || file.is_binary
                || file.is_loading();
            if !is_collapsed && !is_hidden {
                for hunk in &file.hunks {
                    est_rows += 1 + hunk.lines.len();
                }
            }
        }

        self.total_additions = total_add;
        self.total_deletions = total_del;
        self.rows.clear();
        self.wrapped_offsets = None;
        self.minimap_cache = None;
        self.file_headers.clear();
        self.file_syntax_keys.clear();
        self.rows.reserve(est_rows.saturating_sub(self.rows.capacity()));

        let mut max_line_number = 0u32;

        for (file_idx, file) in files.iter().enumerate() {
            let is_collapsed = include_headers && collapsed.is_collapsed(file_idx);
            let hidden = match file.status.as_deref() {
                Some("binary") => Some("binary"),
                _ if file.is_binary => Some("binary"),
                Some("too_large") => Some("too large"),
                _ if file.is_loading() => Some("loading"),
                _ => None,
            };
            if include_headers {
                self.file_headers.push(self.rows.len());
                self.rows.push(FlatDiffRow::FileHeader {
                    file_idx,
                    status: FileStatusBadge::from_file(file),
                    additions: file.additions,
                    deletions: file.deletions,
                    collapsed: is_collapsed,
                    hidden,
                });
            }
            if is_collapsed || hidden.is_some() {
                continue;
            }
            let file_u32 = file_idx as u32;
            for (hunk_idx, hunk) in file.hunks.iter().enumerate() {
                let hunk_u32 = hunk_idx as u32;
                // The daemon sends an unnumbered header first.
                let (header_line, line_offset, lines) = match hunk.lines.split_first() {
                    Some((first, rest)) if first.kind == "header" => {
                        let header = (!first.content.is_empty()).then_some(Some(0u32));
                        (header, 1u32, rest)
                    }
                    _ => {
                        let header = hunk
                            .header
                            .as_deref()
                            .filter(|h| !h.is_empty())
                            .map(|_| None);
                        (header, 0u32, hunk.lines.as_slice())
                    }
                };
                if let Some(header_line) = header_line {
                    self.rows.push(FlatDiffRow::HunkHeader {
                        file_idx: file_u32,
                        hunk_idx: hunk_u32,
                        header_line,
                    });
                }
                flatten_hunk_lines(
                    file_u32,
                    hunk_u32,
                    line_offset,
                    lines,
                    hunk.old_start,
                    hunk.new_start,
                    mode,
                    &mut self.rows,
                    &mut max_line_number,
                );
            }
        }
        self.max_line_number = max_line_number as usize;
    }

    /// Resolves the line text for a `DiffLineRef` without cloning.
    #[inline]
    pub fn line_text<'a>(files: &'a [ParsedDiffFile], r: DiffLineRef) -> &'a str {
        files
            .get(r.file_idx as usize)
            .and_then(|f| f.hunks.get(r.hunk_idx as usize))
            .and_then(|h| h.lines.get(r.line_idx as usize))
            .map_or("", |l| l.content.as_str())
    }

    /// Resolves the hunk header text without cloning.
    #[inline]
    pub fn hunk_header<'a>(
        files: &'a [ParsedDiffFile],
        file_idx: u32,
        hunk_idx: u32,
        header_line: Option<u32>,
    ) -> &'a str {
        let Some(hunk) = files
            .get(file_idx as usize)
            .and_then(|f| f.hunks.get(hunk_idx as usize))
        else {
            return "";
        };
        if let Some(line_idx) = header_line {
            hunk.lines
                .get(line_idx as usize)
                .map_or("", |l| l.content.as_str())
        } else {
            hunk.header.as_deref().unwrap_or("")
        }
    }

    /// Computes word-level diff highlight lazily for a visible unified row.
    #[inline]
    pub fn unified_highlight(
        files: &[ParsedDiffFile],
        kind: DiffLineKind,
        line_ref: DiffLineRef,
        pair_line: Option<u32>,
    ) -> Option<WordHighlight> {
        let pair_idx = pair_line?;
        let hunk = files
            .get(line_ref.file_idx as usize)?
            .hunks
            .get(line_ref.hunk_idx as usize)?;
        let line = hunk.lines.get(line_ref.line_idx as usize)?;
        let pair = hunk.lines.get(pair_idx as usize)?;
        match kind {
            DiffLineKind::Remove => compute_word_diff(&line.content, &pair.content).0,
            DiffLineKind::Add => compute_word_diff(&pair.content, &line.content).1,
            DiffLineKind::Context => None,
        }
    }

    pub fn wrapped_offsets(
        &mut self,
        layout_key: [u32; 4],
        mut row_height: impl FnMut(&FlatDiffRow) -> f32,
    ) -> (&[FlatDiffRow], &[f32], &[usize]) {
        let (key, offsets) = self.wrapped_offsets.get_or_insert_with(Default::default);
        if *key != layout_key || offsets.is_empty() {
            *key = layout_key;
            offsets.clear();
            offsets.reserve(self.rows.len() + 1);
            offsets.push(0.0);
            let mut top = 0.0;
            for row in &self.rows {
                top += row_height(row);
                offsets.push(top);
            }
            self.minimap_cache = None;
        }
        (&self.rows, offsets, &self.file_headers)
    }

    /// Lazily resolves and caches the syntax cache key for `files[file_idx]`.
    pub fn syntax_key(
        &mut self,
        files: &[ParsedDiffFile],
        file_idx: usize,
    ) -> Option<crate::diff_highlight::FileDiffSyntaxKey> {
        if file_idx >= files.len() {
            return None;
        }
        if self.file_syntax_keys.len() < files.len() {
            self.file_syntax_keys.resize(files.len(), None);
        }
        if let Some(cached) = self.file_syntax_keys[file_idx] {
            return cached;
        }
        let computed = crate::diff_highlight::file_syntax_key(&files[file_idx]);
        self.file_syntax_keys[file_idx] = Some(computed);
        computed
    }

    pub const fn max_line_number(&self) -> usize {
        self.max_line_number
    }

    /// Cached minimap buckets for the current `wrapped_offsets`.
    pub fn cached_minimap_marks(
        &mut self,
        layout_key: [u32; 4],
        buckets: usize,
    ) -> &[DiffMinimapMark] {
        let hit = self
            .minimap_cache
            .as_ref()
            .is_some_and(|(k, b, _)| *k == layout_key && *b == buckets);
        if !hit {
            let marks = match &self.wrapped_offsets {
                Some((k, offsets)) if *k == layout_key => {
                    Self::minimap_marks(&self.rows, offsets, buckets)
                }
                _ => Vec::new(),
            };
            self.minimap_cache = Some((layout_key, buckets, marks));
        }
        self.minimap_cache
            .as_ref()
            .map_or(&[], |(_, _, marks)| marks.as_slice())
    }

    /// Quantizes row change kinds into `buckets` vertical slots proportional to wrapped offsets.
    pub fn minimap_marks(rows: &[FlatDiffRow], offsets: &[f32], buckets: usize) -> Vec<DiffMinimapMark> {
        if buckets == 0 || rows.is_empty() || offsets.len() <= rows.len() {
            return Vec::new();
        }
        let total = offsets[rows.len()];
        if total <= 0.0 {
            return vec![DiffMinimapMark::Empty; buckets];
        }
        let mut out = vec![DiffMinimapMark::Empty; buckets];
        let bucket = |y: f32| f64::from(y) * buckets as f64 / f64::from(total);
        for (i, row) in rows.iter().enumerate() {
            let mark = match row {
                FlatDiffRow::FileHeader { .. } => DiffMinimapMark::Header,
                FlatDiffRow::UnifiedLine { kind: DiffLineKind::Add, .. } => DiffMinimapMark::Add,
                FlatDiffRow::UnifiedLine { kind: DiffLineKind::Remove, .. } => {
                    DiffMinimapMark::Remove
                }
                FlatDiffRow::SplitLine { left, right } => {
                    let has_del = left.is_some_and(|c| c.kind == DiffLineKind::Remove);
                    let has_add = right.is_some_and(|c| c.kind == DiffLineKind::Add);
                    match (has_add, has_del) {
                        (true, true) => DiffMinimapMark::Mixed,
                        (true, false) => DiffMinimapMark::Add,
                        (false, true) => DiffMinimapMark::Remove,
                        (false, false) => continue,
                    }
                }
                FlatDiffRow::HunkHeader { .. }
                | FlatDiffRow::UnifiedLine {
                    kind: DiffLineKind::Context,
                    ..
                } => continue,
            };
            // A row ending exactly at a bucket boundary leaves the next bucket untouched.
            let start = bucket(offsets[i]) as usize;
            let end = bucket(offsets[i + 1]).ceil() as usize;
            for slot in &mut out[start..end] {
                *slot = match (*slot, mark) {
                    (DiffMinimapMark::Empty, m) => m,
                    (DiffMinimapMark::Header, _) | (_, DiffMinimapMark::Header) => {
                        DiffMinimapMark::Header
                    }
                    (DiffMinimapMark::Add, DiffMinimapMark::Remove)
                    | (DiffMinimapMark::Remove, DiffMinimapMark::Add)
                    | (DiffMinimapMark::Mixed, _)
                    | (_, DiffMinimapMark::Mixed) => DiffMinimapMark::Mixed,
                    (existing, _) => existing,
                };
            }
        }
        out
    }

    #[inline]
    pub fn rows(&self) -> &[FlatDiffRow] {
        &self.rows
    }

    #[inline]
    pub fn total_additions(&self) -> u32 {
        self.total_additions
    }

    #[inline]
    pub fn total_deletions(&self) -> u32 {
        self.total_deletions
    }
}

/// Flattens a hunk's lines into `UnifiedLine` or `SplitLine` rows in O(N) with zero per-line heap
/// allocations, recording paired line indices for lazy word-diff highlighting and tracking
/// the largest line number.
#[allow(clippy::too_many_arguments)]
fn flatten_hunk_lines(
    file_idx: u32,
    hunk_idx: u32,
    line_offset: u32,
    lines: &[DiffLine],
    old_start: Option<u32>,
    new_start: Option<u32>,
    mode: DiffViewMode,
    out: &mut Vec<FlatDiffRow>,
    max_line_number: &mut u32,
) {
    let mut old_cur = old_start.unwrap_or(1);
    let mut new_cur = new_start.unwrap_or(1);
    let mut i = 0;
    let n = lines.len();
    while i < n {
        let kind = DiffLineKind::from_protocol(&lines[i].kind);
        if kind == DiffLineKind::Context {
            let l = &lines[i];
            let old_no = l.old_line_number.or(Some(old_cur));
            let new_no = l.new_line_number.or(Some(new_cur));
            if let Some(no) = old_no {
                old_cur = no + 1;
                *max_line_number = (*max_line_number).max(no);
            }
            if let Some(no) = new_no {
                new_cur = no + 1;
                *max_line_number = (*max_line_number).max(no);
            }
            let line_ref = DiffLineRef {
                file_idx,
                hunk_idx,
                line_idx: line_offset + i as u32,
            };
            match mode {
                DiffViewMode::Unified => out.push(FlatDiffRow::UnifiedLine {
                    kind: DiffLineKind::Context,
                    old_line: old_no,
                    new_line: new_no,
                    line_ref,
                    pair_line: None,
                }),
                DiffViewMode::Split => out.push(FlatDiffRow::SplitLine {
                    left: Some(SplitCell {
                        kind: DiffLineKind::Context,
                        line_num: old_no,
                        line_ref,
                    }),
                    right: Some(SplitCell {
                        kind: DiffLineKind::Context,
                        line_num: new_no,
                        line_ref,
                    }),
                }),
            }
            i += 1;
            continue;
        }

        // Collect contiguous Remove lines immediately followed by Add lines.
        let rem_start = i;
        while i < n && DiffLineKind::from_protocol(&lines[i].kind) == DiffLineKind::Remove {
            i += 1;
        }
        let rem_end = i;
        let add_start = i;
        while i < n && DiffLineKind::from_protocol(&lines[i].kind) == DiffLineKind::Add {
            i += 1;
        }
        let add_end = i;

        let rems = &lines[rem_start..rem_end];
        let adds = &lines[add_start..add_end];
        let paired = rems.len().min(adds.len());

        match mode {
            DiffViewMode::Unified => {
                for (idx, l) in rems.iter().enumerate() {
                    let no = l.old_line_number.or(Some(old_cur));
                    if let Some(v) = no {
                        old_cur = v + 1;
                        *max_line_number = (*max_line_number).max(v);
                    }
                    let pair_line = (idx < paired).then_some(line_offset + (add_start + idx) as u32);
                    out.push(FlatDiffRow::UnifiedLine {
                        kind: DiffLineKind::Remove,
                        old_line: no,
                        new_line: None,
                        line_ref: DiffLineRef {
                            file_idx,
                            hunk_idx,
                            line_idx: line_offset + (rem_start + idx) as u32,
                        },
                        pair_line,
                    });
                }
                for (idx, l) in adds.iter().enumerate() {
                    let no = l.new_line_number.or(Some(new_cur));
                    if let Some(v) = no {
                        new_cur = v + 1;
                        *max_line_number = (*max_line_number).max(v);
                    }
                    let pair_line = (idx < paired).then_some(line_offset + (rem_start + idx) as u32);
                    out.push(FlatDiffRow::UnifiedLine {
                        kind: DiffLineKind::Add,
                        old_line: None,
                        new_line: no,
                        line_ref: DiffLineRef {
                            file_idx,
                            hunk_idx,
                            line_idx: line_offset + (add_start + idx) as u32,
                        },
                        pair_line,
                    });
                }
            }
            DiffViewMode::Split => {
                let rows_count = rems.len().max(adds.len());
                for idx in 0..rows_count {
                    let left = rems.get(idx).map(|l| {
                        let no = l.old_line_number.or(Some(old_cur));
                        if let Some(v) = no {
                            old_cur = v + 1;
                            *max_line_number = (*max_line_number).max(v);
                        }
                        SplitCell {
                            kind: DiffLineKind::Remove,
                            line_num: no,
                            line_ref: DiffLineRef {
                                file_idx,
                                hunk_idx,
                                line_idx: line_offset + (rem_start + idx) as u32,
                            },
                        }
                    });
                    let right = adds.get(idx).map(|l| {
                        let no = l.new_line_number.or(Some(new_cur));
                        if let Some(v) = no {
                            new_cur = v + 1;
                            *max_line_number = (*max_line_number).max(v);
                        }
                        SplitCell {
                            kind: DiffLineKind::Add,
                            line_num: no,
                            line_ref: DiffLineRef {
                                file_idx,
                                hunk_idx,
                                line_idx: line_offset + (add_start + idx) as u32,
                            },
                        }
                    });
                    out.push(FlatDiffRow::SplitLine { left, right });
                }
            }
        }
    }
}

/// Longer lines, such as minified code, get no word highlights, to keep rendering fast.
const MAX_WORD_DIFF_BYTES: usize = 4_096;

/// Fast O(N) linear common-prefix / common-suffix word-level diff highlighter.
/// Returns byte ranges `(old_highlight, new_highlight)` snapped to UTF-8 and word boundaries.
pub fn compute_word_diff(old: &str, new: &str) -> (Option<WordHighlight>, Option<WordHighlight>) {
    if old.is_empty()
        || new.is_empty()
        || old == new
        || old.len() > MAX_WORD_DIFF_BYTES
        || new.len() > MAX_WORD_DIFF_BYTES
    {
        return (None, None);
    }

    let ob = old.as_bytes();
    let nb = new.as_bytes();
    let min_len = ob.len().min(nb.len());

    // 1. Common byte prefix
    let mut prefix = 0;
    while prefix < min_len && ob[prefix] == nb[prefix] {
        prefix += 1;
    }
    prefix = floor_char_boundary(old, prefix);
    prefix = floor_char_boundary(new, prefix);

    // Snap prefix back to start of current identifier/word so partial edits highlight whole tokens.
    let mut word_prefix = prefix;
    while word_prefix > 0 && is_word_byte(ob[word_prefix - 1]) {
        word_prefix -= 1;
    }
    // Keep a shared prefix of 4 bytes or more that snapping back would discard entirely.
    if word_prefix < prefix && (word_prefix > 0 || prefix < 4) {
        prefix = word_prefix;
    }

    // 2. Common byte suffix in the remaining slices
    let old_rem = &ob[prefix..];
    let new_rem = &nb[prefix..];
    let max_suf = old_rem.len().min(new_rem.len());
    let mut suffix = 0;
    while suffix < max_suf
        && old_rem[old_rem.len() - 1 - suffix] == new_rem[new_rem.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let mut old_end = ob.len() - suffix;
    let mut new_end = nb.len() - suffix;
    old_end = ceil_char_boundary(old, old_end);
    new_end = ceil_char_boundary(new, new_end);

    // Snap suffix forward to the end of the current word, so that whole tokens are highlighted.
    while old_end < ob.len() && is_word_byte(ob[old_end]) {
        old_end += 1;
    }
    while new_end < nb.len() && is_word_byte(nb[new_end]) {
        new_end += 1;
    }

    // Lines that share neither prefix nor suffix get no word highlight: the whole line differs.
    let shared_prefix = prefix > 0;
    let shared_suffix = old_end < ob.len() && new_end < nb.len();
    if !shared_prefix && !shared_suffix {
        return (None, None);
    }

    let old_hl = (prefix < old_end && old_end <= old.len())
        .then_some(WordHighlight {
            start: prefix,
            end: old_end,
        });
    let new_hl = (prefix < new_end && new_end <= new.len())
        .then_some(WordHighlight {
            start: prefix,
            end: new_end,
        });
    (old_hl, new_hl)
}

#[inline]
fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[inline]
fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

#[inline]
fn ceil_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

// ---------------------------------------------------------------------------
// File Preview Cache
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PreviewFingerprint {
    path_hash: u64,
    content_len: usize,
    sample_hash: u64,
}

#[derive(Clone, Debug)]
pub struct PreviewLine {
    pub text: String,
    pub spans: Vec<Span>,
}

/// Pre-split code preview for `ScrollArea::show_rows`. Its colours arrive over several frames.
#[derive(Clone, Debug, Default)]
pub struct FilePreviewCache {
    fingerprint: Option<PreviewFingerprint>,
    lines: Vec<PreviewLine>,
    max_columns: usize,
    /// Present until every line has its colours.
    highlighter: Option<LineHighlighter>,
    highlighted: usize,
}

/// File extension (extensionless names like `Makefile` act as their own language).
pub fn language_of(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit('.').next().unwrap_or(name)
}

impl FilePreviewCache {
    pub fn ensure_fresh(&mut self, path: &str, content: &str) {
        let fp = PreviewFingerprint {
            path_hash: fnv_bytes(FNV_OFFSET, path.as_bytes()),
            content_len: content.len(),
            sample_hash: sample_content_hash(content.as_bytes()),
        };
        if self.fingerprint == Some(fp) {
            return;
        }
        self.fingerprint = Some(fp);
        let content = content.strip_suffix('\n').unwrap_or(content);
        self.lines = content
            .split('\n')
            .map(|line| PreviewLine {
                text: line.strip_suffix('\r').unwrap_or(line).to_owned(),
                spans: Vec::new(),
            })
            .collect();
        self.max_columns = self
            .lines
            .iter()
            .map(|line| display_columns(&line.text))
            .max()
            .unwrap_or(0);
        self.highlighter = LineHighlighter::new(language_of(path));
        self.highlighted = 0;
    }

    pub const fn needs_colours(&self) -> bool {
        self.highlighter.is_some()
    }

    /// Colours further lines for about `budget`. Returns whether some are left.
    pub const fn highlighted_count(&self) -> usize {
        self.highlighted
    }

    pub fn highlight_more(&mut self, budget: Duration) -> bool {
        self.highlight_up_to(self.lines.len(), budget)
    }

    /// Highlights uncoloured lines up to `target_lines` within `budget`. Returns `true` while
    /// more lines remain to be highlighted on a later frame.
    pub fn highlight_up_to(&mut self, target_lines: usize, budget: Duration) -> bool {
        let Some(highlighter) = &mut self.highlighter else {
            return false;
        };
        let end = target_lines.min(self.lines.len());
        if self.highlighted < end {
            let start = Instant::now();
            for line in &mut self.lines[self.highlighted..end] {
                line.spans = highlighter.next_line(&line.text);
                self.highlighted += 1;
                if start.elapsed() >= budget {
                    break;
                }
            }
        }
        if self.highlighted == self.lines.len() {
            self.highlighter = None;
        }
        self.highlighter.is_some()
    }

    /// Characters in the longest line, for sizing sideways scrolling.
    pub const fn max_columns(&self) -> usize {
        self.max_columns
    }

    #[inline]
    pub fn lines(&self) -> &[PreviewLine] {
        &self.lines
    }
}

// ---------------------------------------------------------------------------
// File Browser Sort & Fuzzy Filter Cache
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileFilterFingerprint {
    cwd_hash: u64,
    path_hash: u64,
    files_len: usize,
    names_hash: u64,
    query_hash: u64,
    query_len: usize,
}

/// Caches sorted (directories-first) & fuzzy-filtered indices into `ExplorerState::files`.
#[derive(Clone, Debug, Default)]
pub struct FileFilterCache {
    fingerprint: Option<FileFilterFingerprint>,
    indices: Vec<usize>,
}

impl FileFilterCache {
    pub fn ensure_fresh(&mut self, cwd: &str, path: &str, files: &[FileEntry], query: &str) {
        let mut names_hash = FNV_OFFSET;
        for entry in files {
            names_hash = fnv_bytes(names_hash, entry.name.as_bytes());
            names_hash = fnv_bytes(names_hash, b"\0");
            names_hash = fnv_bytes(names_hash, entry.kind.as_bytes());
            if let Some(size) = entry.size {
                names_hash = fnv_bytes(names_hash, &size.to_le_bytes());
            }
        }
        let trimmed = query.trim();
        let fp = FileFilterFingerprint {
            cwd_hash: fnv_bytes(FNV_OFFSET, cwd.as_bytes()),
            path_hash: fnv_bytes(FNV_OFFSET, path.as_bytes()),
            files_len: files.len(),
            names_hash,
            query_hash: fnv_bytes(FNV_OFFSET, trimmed.as_bytes()),
            query_len: trimmed.len(),
        };
        if self.fingerprint == Some(fp) {
            return;
        }
        self.fingerprint = Some(fp);
        self.indices.clear();

        if trimmed.is_empty() {
            self.indices.extend(0..files.len());
            self.indices.sort_by(|&a, &b| {
                let ea = &files[a];
                let eb = &files[b];
                let da = ea.kind == "directory";
                let db = eb.kind == "directory";
                db.cmp(&da).then_with(|| cmp_ascii_ignore_case(&ea.name, &eb.name))
            });
        } else {
            let needle: Vec<u8> = trimmed.bytes().map(|b| b.to_ascii_lowercase()).collect();
            let mut scored: Vec<(usize, i32)> = files
                .iter()
                .enumerate()
                .filter_map(|(idx, entry)| {
                    fuzzy_score(&entry.name, &needle).map(|score| (idx, score))
                })
                .collect();
            scored.sort_by(|&(ia, sa), &(ib, sb)| {
                let da = files[ia].kind == "directory";
                let db = files[ib].kind == "directory";
                sb.cmp(&sa)
                    .then_with(|| db.cmp(&da))
                    .then_with(|| cmp_ascii_ignore_case(&files[ia].name, &files[ib].name))
            });
            self.indices.extend(scored.into_iter().map(|(idx, _)| idx));
        }
    }

    #[inline]
    pub fn indices(&self) -> &[usize] {
        &self.indices
    }
}

/// Fast ASCII-case-insensitive fuzzy subsequence matcher returning a relevance score.
fn fuzzy_score(haystack: &str, needle_lower: &[u8]) -> Option<i32> {
    if needle_lower.is_empty() {
        return Some(0);
    }
    let hb = haystack.as_bytes();
    let mut ni = 0;
    let mut score: i32 = 0;
    let mut consecutive: i32 = 0;
    for (hi, &b) in hb.iter().enumerate() {
        if b.to_ascii_lowercase() == needle_lower[ni] {
            score += 10 + consecutive * 6;
            if hi == 0 || matches!(hb[hi - 1], b'/' | b'_' | b'-' | b'.' | b' ') {
                score += 12;
            }
            consecutive += 1;
            ni += 1;
            if ni == needle_lower.len() {
                // Prefer shorter filenames on tie
                score -= hb.len() as i32;
                return Some(score);
            }
        } else {
            consecutive = 0;
        }
    }
    None
}

fn cmp_ascii_ignore_case(a: &str, b: &str) -> std::cmp::Ordering {
    for (ba, bb) in a.bytes().zip(b.bytes()) {
        let ord = ba.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

/// Compact byte size (`420 B`, `3.2 KB`, `1.4 MB`).
pub fn format_file_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

// ---------------------------------------------------------------------------
// Virtualized Explorer Files Tree Cache
// ---------------------------------------------------------------------------

const MAX_FILE_TREE_DEPTH: u16 = 64;

/// Flattened visible row for the Explorer Files tree view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileTreeRow {
    Dir {
        /// Normalized relative path from workspace root (e.g. `"src/ui"`).
        path: String,
        /// Basename shown on the row (e.g. `"ui"`).
        name: String,
        /// Parent normalized path (`""` for top-level entries).
        parent: String,
        depth: u16,
        expanded: bool,
        loading: bool,
        ignored: bool,
    },
    File {
        /// Normalized relative path from workspace root (e.g. `"src/ui/explorer.rs"`).
        path: String,
        /// Basename shown on the row (e.g. `"explorer.rs"`).
        name: String,
        /// Parent normalized path (`""` for top-level entries).
        parent: String,
        depth: u16,
        size: Option<u64>,
        ignored: bool,
    },
    Loading {
        dir_path: String,
        depth: u16,
    },
    Error {
        dir_path: String,
        message: String,
        depth: u16,
    },
}

impl FileTreeRow {
    pub const fn depth(&self) -> u16 {
        match self {
            Self::Dir { depth, .. }
            | Self::File { depth, .. }
            | Self::Loading { depth, .. }
            | Self::Error { depth, .. } => *depth,
        }
    }

    /// Selectable path for keyboard navigation (`Dir` and `File` rows).
    pub fn selectable_path(&self) -> Option<&str> {
        match self {
            Self::Dir { path, .. } | Self::File { path, .. } => Some(path.as_str()),
            Self::Loading { .. } | Self::Error { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileTreeCacheKey {
    cwd_hash: u64,
    cwd_len: usize,
    store_version: u64,
    ignored_version: u64,
    fallback_ptr: usize,
    fallback_len: usize,
    fallback_hash: u64,
    query_hash: u64,
    query_len: usize,
}

/// Cached flattened row list for the Explorer Files tree, rebuilt only when revision or query changes.
#[derive(Clone, Debug, Default)]
pub struct FileTreeCache {
    key: Option<FileTreeCacheKey>,
    rows: Vec<FileTreeRow>,
    has_any_dirs: bool,
    rebuild_count: u64,
}

impl FileTreeCache {
    pub fn ensure_fresh(
        &mut self,
        cwd: &str,
        store: &crate::state::FileTreeStore,
        ignored: &crate::state::GitIgnoreCache,
        fallback_root: &[FileEntry],
        query: &str,
    ) {
        let has_store_root = store.dirs.contains_key("");
        let (fallback_ptr, fallback_len, fallback_hash) = if has_store_root || fallback_root.is_empty() {
            (0, 0, 0)
        } else {
            let mut h = FNV_OFFSET;
            for entry in fallback_root {
                h = fnv_bytes(h, entry.name.as_bytes());
                h = fnv_bytes(h, b"\0");
                h = fnv_bytes(h, entry.path.as_bytes());
                h = fnv_bytes(h, b"\0");
                h = fnv_bytes(h, entry.kind.as_bytes());
                if let Some(size) = entry.size {
                    h = fnv_u64(h, size);
                }
            }
            (fallback_root.as_ptr() as usize, fallback_root.len(), h)
        };
        let trimmed = query.trim();
        let key = FileTreeCacheKey {
            cwd_hash: fnv_bytes(FNV_OFFSET, cwd.as_bytes()),
            cwd_len: cwd.len(),
            store_version: store.version,
            ignored_version: ignored.version,
            fallback_ptr,
            fallback_len,
            fallback_hash,
            query_hash: fnv_bytes(FNV_OFFSET, trimmed.as_bytes()),
            query_len: trimmed.len(),
        };
        if self.key == Some(key) {
            return;
        }
        self.key = Some(key);
        self.rebuild_count = self.rebuild_count.wrapping_add(1);
        self.rows.clear();
        self.has_any_dirs = false;

        let owned_fallback;
        let root_entries: &[FileEntry] = if let Some(root) = store.dirs.get("") {
            &root.entries
        } else if !fallback_root.is_empty() {
            let mut sorted: Vec<FileEntry> = fallback_root
                .iter()
                .cloned()
                .map(|mut e| {
                    e.path = crate::state::normalize_explorer_entry_path("", &e.path, &e.name);
                    e
                })
                .collect();
            sorted.sort_by(|a, b| {
                let da = a.kind == "directory";
                let db = b.kind == "directory";
                db.cmp(&da).then_with(|| cmp_ascii_ignore_case(&a.name, &b.name))
            });
            owned_fallback = sorted;
            &owned_fallback
        } else {
            return;
        };

        if trimmed.is_empty() {
            Self::collect_unfiltered(
                root_entries,
                "",
                0,
                false,
                store,
                ignored,
                &mut self.has_any_dirs,
                &mut self.rows,
            );
        } else {
            let needle: Vec<u8> = trimmed.bytes().map(|b| b.to_ascii_lowercase()).collect();
            Self::collect_filtered(
                root_entries,
                "",
                0,
                false,
                store,
                ignored,
                &needle,
                &mut self.has_any_dirs,
                &mut self.rows,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_unfiltered(
        entries: &[FileEntry],
        parent: &str,
        depth: u16,
        parent_ignored: bool,
        store: &crate::state::FileTreeStore,
        ignored_cache: &crate::state::GitIgnoreCache,
        has_any_dirs: &mut bool,
        rows: &mut Vec<FileTreeRow>,
    ) {
        for entry in entries {
            let ignored = parent_ignored || ignored_cache.is_direct_ignored(parent, &entry.path);
            if entry.kind == "directory" {
                *has_any_dirs = true;
                let expanded = store.expanded.contains(&entry.path);
                let loading = store.loading.contains(&entry.path);
                rows.push(FileTreeRow::Dir {
                    path: entry.path.clone(),
                    name: entry.name.clone(),
                    parent: parent.to_owned(),
                    depth,
                    expanded,
                    loading,
                    ignored,
                });
                if expanded && depth + 1 < MAX_FILE_TREE_DEPTH {
                    if let Some(child_dir) = store.dirs.get(&entry.path) {
                        if let Some(err) = &child_dir.error
                            && child_dir.entries.is_empty()
                        {
                            rows.push(FileTreeRow::Error {
                                dir_path: entry.path.clone(),
                                message: err.clone(),
                                depth: depth + 1,
                            });
                        } else {
                            Self::collect_unfiltered(
                                &child_dir.entries,
                                &entry.path,
                                depth + 1,
                                ignored,
                                store,
                                ignored_cache,
                                has_any_dirs,
                                rows,
                            );
                        }
                    } else if loading {
                        rows.push(FileTreeRow::Loading {
                            dir_path: entry.path.clone(),
                            depth: depth + 1,
                        });
                    }
                }
            } else {
                rows.push(FileTreeRow::File {
                    path: entry.path.clone(),
                    name: entry.name.clone(),
                    parent: parent.to_owned(),
                    depth,
                    size: entry.size,
                    ignored,
                });
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_filtered(
        entries: &[FileEntry],
        parent: &str,
        depth: u16,
        parent_ignored: bool,
        store: &crate::state::FileTreeStore,
        ignored_cache: &crate::state::GitIgnoreCache,
        needle: &[u8],
        has_any_dirs: &mut bool,
        rows: &mut Vec<FileTreeRow>,
    ) -> bool {
        let mut any_match = false;
        for entry in entries {
            let ignored = parent_ignored || ignored_cache.is_direct_ignored(parent, &entry.path);
            if entry.kind == "directory" {
                *has_any_dirs = true;
                let self_matches = fuzzy_score(&entry.path, needle).is_some();
                let loading = store.loading.contains(&entry.path);
                let dir_idx = rows.len();
                rows.push(FileTreeRow::Dir {
                    path: entry.path.clone(),
                    name: entry.name.clone(),
                    parent: parent.to_owned(),
                    depth,
                    expanded: false,
                    loading,
                    ignored,
                });
                let child_matched = if depth + 1 < MAX_FILE_TREE_DEPTH
                    && let Some(child_dir) = store.dirs.get(&entry.path)
                {
                    Self::collect_filtered(
                        &child_dir.entries,
                        &entry.path,
                        depth + 1,
                        ignored,
                        store,
                        ignored_cache,
                        needle,
                        has_any_dirs,
                        rows,
                    )
                } else {
                    false
                };
                if child_matched {
                    if let Some(FileTreeRow::Dir { expanded, .. }) = rows.get_mut(dir_idx) {
                        *expanded = true;
                    }
                    any_match = true;
                } else if self_matches {
                    let user_expanded = store.expanded.contains(&entry.path);
                    if user_expanded {
                        if let Some(FileTreeRow::Dir { expanded, .. }) = rows.get_mut(dir_idx) {
                            *expanded = true;
                        }
                        if depth + 1 < MAX_FILE_TREE_DEPTH {
                            if let Some(child_dir) = store.dirs.get(&entry.path) {
                                if let Some(err) = &child_dir.error
                                    && child_dir.entries.is_empty()
                                {
                                    rows.push(FileTreeRow::Error {
                                        dir_path: entry.path.clone(),
                                        message: err.clone(),
                                        depth: depth + 1,
                                    });
                                }
                            } else if loading {
                                rows.push(FileTreeRow::Loading {
                                    dir_path: entry.path.clone(),
                                    depth: depth + 1,
                                });
                            }
                        }
                    }
                    any_match = true;
                } else {
                    rows.truncate(dir_idx);
                }
            } else if fuzzy_score(&entry.path, needle).is_some() {
                rows.push(FileTreeRow::File {
                    path: entry.path.clone(),
                    name: entry.name.clone(),
                    parent: parent.to_owned(),
                    depth,
                    size: entry.size,
                    ignored,
                });
                any_match = true;
            }
        }
        any_match
    }

    #[inline]
    pub fn rows(&self) -> &[FileTreeRow] {
        &self.rows
    }

    #[inline]
    pub const fn has_any_dirs(&self) -> bool {
        self.has_any_dirs
    }

    #[inline]
    pub const fn rebuild_count(&self) -> u64 {
        self.rebuild_count
    }
}

// ---------------------------------------------------------------------------
// Compressed Changes Directory Tree Cache
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffTreeRow {
    Folder {
        /// Full uncompressed path of the deepest directory this row represents.
        dir_path: String,
        /// Compressed display label, e.g. `.github/workflows`.
        display_name: String,
        depth: u16,
        additions: u32,
        deletions: u32,
        collapsed: bool,
    },
    File {
        file_idx: usize,
        path: String,
        name: String,
        status: FileStatusBadge,
        additions: u32,
        deletions: u32,
        depth: u16,
    },
}

impl DiffTreeRow {
    /// How many folders of the tree the row is in.
    pub const fn depth(&self) -> u16 {
        match self {
            Self::Folder { depth, .. } | Self::File { depth, .. } => *depth,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DiffTreeFingerprint {
    file_count: usize,
    total_additions: u32,
    total_deletions: u32,
    files_hash: u64,
    collapsed_hash: u64,
}

enum TreeNode {
    Dir {
        dir_path: String,
        name: String,
        children: Vec<TreeNode>,
        dir_index: HashMap<String, usize>,
        additions: u32,
        deletions: u32,
    },
    File {
        file_idx: usize,
        path: String,
        name: String,
        status: FileStatusBadge,
        additions: u32,
        deletions: u32,
    },
}

impl TreeNode {
    fn is_dir(&self) -> bool {
        matches!(self, Self::Dir { .. })
    }

    fn name(&self) -> &str {
        match self {
            Self::Dir { name, .. } | Self::File { name, .. } => name,
        }
    }

    fn sort_and_sum(&mut self) -> (u32, u32) {
        match self {
            Self::File {
                additions,
                deletions,
                ..
            } => (*additions, *deletions),
            Self::Dir {
                children,
                additions,
                deletions,
                ..
            } => {
                children.sort_by(|a, b| b.is_dir().cmp(&a.is_dir()).then_with(|| a.name().cmp(b.name())));
                let (mut add, mut del) = (0u32, 0u32);
                for child in children.iter_mut() {
                    let (ca, cd) = child.sort_and_sum();
                    add = add.saturating_add(ca);
                    del = del.saturating_add(cd);
                }
                *additions = add;
                *deletions = del;
                (add, del)
            }
        }
    }

    /// Collapses runs of single-child directories into one node (e.g. `.github/workflows`),
    /// keeping the deepest directory's full path as `dir_path`.
    fn compress_chains(self, is_root: bool) -> Self {
        match self {
            Self::File { .. } => self,
            Self::Dir {
                mut dir_path,
                mut name,
                mut children,
                mut additions,
                mut deletions,
                ..
            } => {
                if !is_root {
                    while children.len() == 1 && children[0].is_dir() {
                        let only = children.pop().unwrap();
                        if let Self::Dir {
                            dir_path: child_path,
                            name: child_name,
                            children: grand_children,
                            additions: ca,
                            deletions: cd,
                            ..
                        } = only
                        {
                            if name.is_empty() {
                                name = child_name;
                            } else {
                                name.push('/');
                                name.push_str(&child_name);
                            }
                            dir_path = child_path;
                            children = grand_children;
                            additions = ca;
                            deletions = cd;
                        }
                    }
                }
                let children = children
                    .into_iter()
                    .map(|child| child.compress_chains(false))
                    .collect();
                Self::Dir {
                    dir_path,
                    name,
                    children,
                    dir_index: HashMap::new(),
                    additions,
                    deletions,
                }
            }
        }
    }
}

fn insert_tree_file(
    children: &mut Vec<TreeNode>,
    dir_index: &mut HashMap<String, usize>,
    prefix: &str,
    rest: &str,
    file_idx: usize,
    file: &ParsedDiffFile,
) {
    if let Some((segment, tail)) = rest.split_once('/') {
        let idx = if let Some(&existing) = dir_index.get(segment) {
            existing
        } else {
            let dir_path = if prefix.is_empty() {
                segment.to_owned()
            } else {
                let mut path = String::with_capacity(prefix.len() + 1 + segment.len());
                path.push_str(prefix);
                path.push('/');
                path.push_str(segment);
                path
            };
            let idx = children.len();
            dir_index.insert(segment.to_owned(), idx);
            children.push(TreeNode::Dir {
                dir_path,
                name: segment.to_owned(),
                children: Vec::new(),
                dir_index: HashMap::new(),
                additions: 0,
                deletions: 0,
            });
            idx
        };
        if let TreeNode::Dir {
            children: sub,
            dir_index: sub_index,
            dir_path: full,
            ..
        } = &mut children[idx]
        {
            insert_tree_file(sub, sub_index, full, tail, file_idx, file);
        }
    } else {
        children.push(TreeNode::File {
            file_idx,
            path: file.path.clone(),
            name: rest.to_owned(),
            status: FileStatusBadge::from_file(file),
            additions: file.additions,
            deletions: file.deletions,
        });
    }
}

fn collect_tree_rows(
    node: &TreeNode,
    depth: u16,
    collapsed_folders: &BTreeSet<String>,
    all_folders: &mut Vec<String>,
    rows: &mut Vec<DiffTreeRow>,
) {
    let TreeNode::Dir { children, .. } = node else {
        return;
    };
    for child in children {
        match child {
            TreeNode::Dir {
                dir_path,
                name,
                additions,
                deletions,
                ..
            } => {
                let collapsed = collapsed_folders.contains(dir_path);
                all_folders.push(dir_path.clone());
                rows.push(DiffTreeRow::Folder {
                    dir_path: dir_path.clone(),
                    display_name: name.clone(),
                    depth,
                    additions: *additions,
                    deletions: *deletions,
                    collapsed,
                });
                if !collapsed {
                    collect_tree_rows(child, depth + 1, collapsed_folders, all_folders, rows);
                } else {
                    collect_folder_paths(child, all_folders);
                }
            }
            TreeNode::File {
                file_idx,
                path,
                name,
                status,
                additions,
                deletions,
            } => {
                rows.push(DiffTreeRow::File {
                    file_idx: *file_idx,
                    path: path.clone(),
                    name: name.clone(),
                    status: *status,
                    additions: *additions,
                    deletions: *deletions,
                    depth,
                });
            }
        }
    }
}

fn collect_folder_paths(node: &TreeNode, out: &mut Vec<String>) {
    let TreeNode::Dir { children, .. } = node else {
        return;
    };
    for child in children {
        if let TreeNode::Dir { dir_path, .. } = child {
            out.push(dir_path.clone());
            collect_folder_paths(child, out);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DiffTreeVersionKey {
    version: u64,
    collapsed_version: u64,
    reviewed_version: u64,
    file_count: usize,
    status_filter: DiffStatusFilter,
    query_hash: u64,
    query_len: usize,
}

/// Virtualized directory-tree cache for changed files.
#[derive(Clone, Debug, Default)]
pub struct DiffTreeCache {
    fingerprint: Option<DiffTreeFingerprint>,
    version_key: Option<DiffTreeVersionKey>,
    rows: Vec<DiffTreeRow>,
    folder_paths: Vec<String>,
    matched_files: usize,
    total_additions: u32,
    total_deletions: u32,
}

impl DiffTreeCache {
    pub fn ensure_fresh(
        &mut self,
        files: &[ParsedDiffFile],
        collapsed_folders: &BTreeSet<String>,
    ) {
        self.ensure_fresh_inner(
            files,
            0,
            collapsed_folders,
            0,
            "",
            DiffStatusFilter::All,
            &BTreeSet::new(),
            0,
        );
    }

    /// O(1) steady-state check keyed on `ExplorerState::diff_version` and `collapsed_version`.
    pub fn ensure_fresh_versioned(
        &mut self,
        files: &[ParsedDiffFile],
        version: u64,
        collapsed_folders: &BTreeSet<String>,
        collapsed_version: u64,
    ) {
        self.ensure_fresh_inner(
            files,
            version,
            collapsed_folders,
            collapsed_version,
            "",
            DiffStatusFilter::All,
            &BTreeSet::new(),
            0,
        );
    }

    /// O(1) steady-state filtered tree build supporting fuzzy path query, status chip, and
    /// unreviewed filtering.
    #[allow(clippy::too_many_arguments)]
    pub fn ensure_fresh_filtered(
        &mut self,
        files: &[ParsedDiffFile],
        version: u64,
        collapsed_folders: &BTreeSet<String>,
        collapsed_version: u64,
        query: &str,
        status_filter: DiffStatusFilter,
        reviewed: &BTreeSet<String>,
        reviewed_version: u64,
    ) {
        self.ensure_fresh_inner(
            files,
            version,
            collapsed_folders,
            collapsed_version,
            query,
            status_filter,
            reviewed,
            reviewed_version,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn ensure_fresh_inner(
        &mut self,
        files: &[ParsedDiffFile],
        version: u64,
        collapsed_folders: &BTreeSet<String>,
        collapsed_version: u64,
        query: &str,
        status_filter: DiffStatusFilter,
        reviewed: &BTreeSet<String>,
        reviewed_version: u64,
    ) {
        let trimmed = query.trim();
        let query_hash = fnv_bytes(FNV_OFFSET, trimmed.as_bytes());
        let review_key = if status_filter == DiffStatusFilter::Unreviewed {
            reviewed_version
        } else {
            0
        };
        if version != 0 {
            let vkey = DiffTreeVersionKey {
                version,
                collapsed_version,
                reviewed_version: review_key,
                file_count: files.len(),
                status_filter,
                query_hash,
                query_len: trimmed.len(),
            };
            if self.version_key == Some(vkey) {
                return;
            }
            self.version_key = Some(vkey);
            self.fingerprint = None;
        } else {
            self.version_key = None;
            let mut total_add: u32 = 0;
            let mut total_del: u32 = 0;
            let mut files_hash = fnv_u64(FNV_OFFSET, status_filter as u64);
            files_hash = fnv_u64(files_hash, query_hash);
            files_hash = fnv_u64(files_hash, review_key);
            for f in files {
                total_add = total_add.saturating_add(f.additions);
                total_del = total_del.saturating_add(f.deletions);
                files_hash = fnv_bytes(files_hash, f.path.as_bytes());
                files_hash = fnv_u64(files_hash, u64::from(f.additions));
                files_hash = fnv_u64(files_hash, u64::from(f.deletions));
                files_hash = fnv_u64(files_hash, FileStatusBadge::from_file(f) as u64);
            }
            let mut collapsed_hash = FNV_OFFSET;
            for dir in collapsed_folders {
                collapsed_hash = fnv_bytes(collapsed_hash, dir.as_bytes());
                collapsed_hash = fnv_u64(collapsed_hash, 0xff);
            }
            let fp = DiffTreeFingerprint {
                file_count: files.len(),
                total_additions: total_add,
                total_deletions: total_del,
                files_hash,
                collapsed_hash,
            };
            if self.fingerprint == Some(fp) {
                return;
            }
            self.fingerprint = Some(fp);
        }

        let needle: Vec<u8> = trimmed.bytes().map(|b| b.to_ascii_lowercase()).collect();
        let filtering = !needle.is_empty() || status_filter != DiffStatusFilter::All;

        let mut total_add: u32 = 0;
        let mut total_del: u32 = 0;
        let mut matched = 0usize;
        let mut root_children = Vec::new();
        let mut root_index = HashMap::new();
        for (idx, file) in files.iter().enumerate() {
            total_add = total_add.saturating_add(file.additions);
            total_del = total_del.saturating_add(file.deletions);
            if filtering {
                let badge = FileStatusBadge::from_file(file);
                let is_reviewed = reviewed.contains(&file.path);
                if !status_filter.matches(badge, is_reviewed) {
                    continue;
                }
                if !needle.is_empty() && fuzzy_score(&file.path, &needle).is_none() {
                    continue;
                }
            }
            matched += 1;
            let trimmed_path = file.path.trim_start_matches('/');
            insert_tree_file(&mut root_children, &mut root_index, "", trimmed_path, idx, file);
        }
        self.total_additions = total_add;
        self.total_deletions = total_del;
        self.matched_files = matched;
        self.rows.clear();
        self.folder_paths.clear();

        let mut root = TreeNode::Dir {
            dir_path: String::new(),
            name: String::new(),
            children: root_children,
            dir_index: root_index,
            additions: 0,
            deletions: 0,
        };
        root.sort_and_sum();
        let root = root.compress_chains(true);
        // When filtering, expand folders so every matched file is immediately visible.
        let empty_collapsed = BTreeSet::new();
        let effective_collapsed = if filtering {
            &empty_collapsed
        } else {
            collapsed_folders
        };
        collect_tree_rows(
            &root,
            0,
            effective_collapsed,
            &mut self.folder_paths,
            &mut self.rows,
        );
    }

    #[inline]
    pub const fn matched_files(&self) -> usize {
        self.matched_files
    }

    #[inline]
    pub fn rows(&self) -> &[DiffTreeRow] {
        &self.rows
    }

    #[inline]
    pub fn folder_paths(&self) -> &[String] {
        &self.folder_paths
    }

    #[inline]
    pub fn total_additions(&self) -> u32 {
        self.total_additions
    }

    #[inline]
    pub fn total_deletions(&self) -> u32 {
        self.total_deletions
    }

    pub fn all_folders_collapsed(&self, collapsed: &BTreeSet<String>) -> bool {
        !self.folder_paths.is_empty() && self.folder_paths.iter().all(|p| collapsed.contains(p))
    }

    /// `dir_path` and all nested folders in current tree.
    pub fn subtree_folders<'a>(&'a self, dir_path: &'a str) -> impl Iterator<Item = &'a str> {
        self.folder_paths.iter().map(String::as_str).filter(move |p| {
            *p == dir_path
                || p.strip_prefix(dir_path)
                    .is_some_and(|rest| rest.starts_with('/'))
        })
    }
}

// ---------------------------------------------------------------------------
// Explorer UI state per ID
// ---------------------------------------------------------------------------

/// Grouping mode for the Explorer Processes tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ProcessGroupMode {
    #[default]
    ByAgent,
    Tree,
}

impl ProcessGroupMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::ByAgent => "By agent",
            Self::Tree => "Tree",
        }
    }
}

/// Quick filter chips for the Explorer Processes tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ProcessQuickFilter {
    #[default]
    All,
    Active,
    Ports,
}

impl ProcessQuickFilter {
    pub const ALL: [Self; 3] = [Self::All, Self::Active, Self::Ports];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Active => "Active",
            Self::Ports => "Ports",
        }
    }
}

/// Sort order for the Explorer Processes tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ProcessSort {
    #[default]
    Cpu,
    Ram,
    Name,
    Ports,
}

impl ProcessSort {
    pub const ALL: [Self; 4] = [Self::Cpu, Self::Ram, Self::Name, Self::Ports];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Ram => "RAM",
            Self::Name => "Name",
            Self::Ports => "Ports",
        }
    }
}

/// Default expand/collapse policy for the Explorer Processes tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ProcessFoldMode {
    #[default]
    Smart,
    AllExpanded,
    AllCollapsed,
}

/// Target currently waiting for second-step termination confirmation in the Explorer Processes tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProcessConfirmTarget {
    Process { pid: u32, started: u64 },
    Group { key: String },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TasksFilter {
    #[default]
    All,
    Open,
    Done,
}

#[derive(Default)]
pub struct ExplorerViewState {
    pub changes_layout: ChangesLayout,
    pub diff_mode: DiffViewMode,
    pub collapsed: CollapsedBitset,
    pub collapsed_folders: BTreeSet<String>,
    pub collapsed_folders_version: u64,
    /// File path currently opened for diff inspection from the Changes tree.
    pub selected_diff_file: Option<String>,
    /// Files to fold once the changes have loaded.
    pub folded_later: BTreeSet<String>,
    /// Live path filter for the Changes tree.
    pub changes_filter: String,
    /// Whether the Changes tree filter bar is toggled open.
    pub changes_filter_open: bool,
    /// Focus Changes filter input next frame (e.g. on `/`).
    pub focus_changes_filter: bool,
    /// Active status filter chip in the Changes tree.
    pub changes_status_filter: DiffStatusFilter,
    /// Paths marked as reviewed during this session; auto-cleared if a file's diff stats change.
    pub reviewed_files: BTreeSet<String>,
    pub reviewed_version: u64,
    /// Pending vertical scroll jump target (px) for the active diff view (e.g. minimap click).
    pub pending_diff_scroll_y: Option<f32>,
    pub diff_cache: DiffCache,
    pub single_diff_cache: DiffCache,
    pub tree_cache: DiffTreeCache,
    pub file_filter: String,
    pub file_filter_cache: FileFilterCache,
    pub file_tree_cache: FileTreeCache,
    /// Currently selected file or directory path in the Files tree view.
    pub selected_file_path: Option<String>,
    /// Scrolls the selected row into view on the next frame (set by keyboard navigation).
    pub reveal_selected_file: bool,
    /// Workspace directory last rendered in the Files tree (clears stale selection on switch).
    pub last_file_tree_cwd: String,
    pub preview_cache: FilePreviewCache,
    pub process_filter: String,
    pub process_group_mode: ProcessGroupMode,
    pub process_quick_filter: ProcessQuickFilter,
    pub process_sort: ProcessSort,
    pub process_fold_mode: ProcessFoldMode,
    /// Keys whose expanded/collapsed state is flipped from the current `process_fold_mode` default.
    pub process_toggled: BTreeSet<String>,
    pub process_toggled_version: u64,
    pub process_inspected: Option<String>,
    pub process_confirming: Option<ProcessConfirmTarget>,
    /// Active status filter for the Explorer Tasks tab.
    pub tasks_filter: TasksFilter,
    /// Expanded task row key in the Explorer Tasks tab.
    pub tasks_inspected: Option<String>,
}

impl ExplorerViewState {
    pub fn toggle_process_row(&mut self, key: String) {
        if !self.process_toggled.remove(&key) {
            self.process_toggled.insert(key);
        }
        self.process_toggled_version = self.process_toggled_version.wrapping_add(1);
    }

    pub fn set_process_fold_mode(&mut self, mode: ProcessFoldMode) {
        self.process_fold_mode = mode;
        if !self.process_toggled.is_empty() {
            self.process_toggled.clear();
            self.process_toggled_version = self.process_toggled_version.wrapping_add(1);
        }
    }
    /// Toggles `path` in `reviewed_files`, returning whether it is now reviewed.
    pub fn toggle_reviewed(&mut self, path: &str) -> bool {
        let now_reviewed = if self.reviewed_files.remove(path) {
            false
        } else {
            self.reviewed_files.insert(path.to_owned());
            true
        };
        self.reviewed_version = self.reviewed_version.wrapping_add(1);
        now_reviewed
    }

    /// Folded files among `files` and those still to fold.
    pub fn folded_paths(&self, files: &[ParsedDiffFile]) -> BTreeSet<String> {
        let folded = files
            .iter()
            .enumerate()
            .filter(|(i, _)| self.collapsed.is_collapsed(*i))
            .map(|(_, file)| file.path.clone());
        self.folded_later.iter().cloned().chain(folded).collect()
    }

    /// Keeps files folded when `new` takes the place of `old`, and automatically un-reviews any
    /// file whose line counts changed since it was reviewed.
    pub fn replace_files(&mut self, old: &[ParsedDiffFile], new: &[ParsedDiffFile]) {
        let folded = self.folded_paths(old);
        self.folded_later.clear();
        self.collapsed.expand_all();
        let old_stats: HashMap<&str, (u32, u32)> = old
            .iter()
            .map(|f| (f.path.as_str(), (f.additions, f.deletions)))
            .collect();
        let mut new_paths = HashMap::with_capacity(new.len());
        for (i, file) in new.iter().enumerate() {
            if folded.contains(&file.path) {
                self.collapsed.toggle(i);
            }
            new_paths.insert(file.path.as_str(), (file.additions, file.deletions));
        }
        let before_reviewed = self.reviewed_files.len();
        self.reviewed_files.retain(|path| {
            let Some(&new_stat) = new_paths.get(path.as_str()) else {
                return false;
            };
            old_stats
                .get(path.as_str())
                .is_none_or(|&old_stat| old_stat == new_stat)
        });
        if self.reviewed_files.len() != before_reviewed {
            self.reviewed_version = self.reviewed_version.wrapping_add(1);
        }
        if let Some(selected) = &self.selected_diff_file
            && !new.iter().any(|f| &f.path == selected)
        {
            self.selected_diff_file = None;
        }
    }
}

thread_local! {
    static EXPLORER_STATES: RefCell<HashMap<egui::Id, ExplorerViewState>> =
        RefCell::new(HashMap::new());
}

/// Borrows the persistent `ExplorerViewState` keyed by `id` without cloning cached buffers.
pub fn with_explorer_state<R>(id: egui::Id, f: impl FnOnce(&mut ExplorerViewState) -> R) -> R {
    EXPLORER_STATES.with(|map| {
        let mut map = map.borrow_mut();
        let entry = map.entry(id).or_default();
        f(entry)
    })
}

// ---------------------------------------------------------------------------
// Unified line diff (`diff -u`, 3 lines of context) for before/after text
// ---------------------------------------------------------------------------

const UNIFIED_CONTEXT_LINES: usize = 3;
const MAX_CACHED_UNIFIED_DIFFS: usize = 32;

/// One row of a computed unified diff (`@` hunk header, ` ` context, `-` removal, `+` addition).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnifiedDiffLine {
    pub sign: char,
    pub text: String,
}

fn format_hunk_range(start: usize, count: usize) -> String {
    if count == 1 {
        start.to_string()
    } else {
        format!("{start},{count}")
    }
}

/// Computes `diff -u` style hunks (3 lines of context) between `old` and `new`.
pub fn unified_diff_lines(old: &str, new: &str) -> Vec<UnifiedDiffLine> {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let ops = diff_line_ops(&old_lines, &new_lines);

    // Collect contiguous non-Equal spans, then merge spans separated by <= 2 * context Equal lines.
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < ops.len() {
        if matches!(ops[i], LineOp::Equal(_, _)) {
            i += 1;
            continue;
        }
        let start = i;
        while i < ops.len() && !matches!(ops[i], LineOp::Equal(_, _)) {
            i += 1;
        }
        if let Some(last) = spans.last_mut()
            && start - last.1 <= 2 * UNIFIED_CONTEXT_LINES
        {
            last.1 = i;
        } else {
            spans.push((start, i));
        }
    }

    if spans.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut op_idx = 0;
    let mut old_pos = 0usize;
    let mut new_pos = 0usize;

    for (change_start, change_end) in spans {
        let hunk_start = change_start.saturating_sub(UNIFIED_CONTEXT_LINES);
        let hunk_end = (change_end + UNIFIED_CONTEXT_LINES).min(ops.len());
        while op_idx < hunk_start {
            match ops[op_idx] {
                LineOp::Equal(_, _) => {
                    old_pos += 1;
                    new_pos += 1;
                }
                LineOp::Delete(_) => old_pos += 1,
                LineOp::Insert(_) => new_pos += 1,
            }
            op_idx += 1;
        }

        let (hunk_old_base, hunk_new_base) = (old_pos, new_pos);
        let mut old_count = 0usize;
        let mut new_count = 0usize;
        for &op in &ops[hunk_start..hunk_end] {
            match op {
                LineOp::Equal(_, _) => {
                    old_count += 1;
                    new_count += 1;
                }
                LineOp::Delete(_) => old_count += 1,
                LineOp::Insert(_) => new_count += 1,
            }
        }
        let old_start = if old_count == 0 {
            hunk_old_base
        } else {
            hunk_old_base + 1
        };
        let new_start = if new_count == 0 {
            hunk_new_base
        } else {
            hunk_new_base + 1
        };
        out.push(UnifiedDiffLine {
            sign: '@',
            text: format!(
                "@@ -{} +{} @@",
                format_hunk_range(old_start, old_count),
                format_hunk_range(new_start, new_count)
            ),
        });

        for &op in &ops[hunk_start..hunk_end] {
            match op {
                LineOp::Equal(oi, _) => {
                    out.push(UnifiedDiffLine {
                        sign: ' ',
                        text: old_lines[oi].to_owned(),
                    });
                    old_pos += 1;
                    new_pos += 1;
                }
                LineOp::Delete(oi) => {
                    out.push(UnifiedDiffLine {
                        sign: '-',
                        text: old_lines[oi].to_owned(),
                    });
                    old_pos += 1;
                }
                LineOp::Insert(ni) => {
                    out.push(UnifiedDiffLine {
                        sign: '+',
                        text: new_lines[ni].to_owned(),
                    });
                    new_pos += 1;
                }
            }
        }
        op_idx = hunk_end;
    }

    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct UnifiedDiffKey {
    old_hash: u64,
    old_len: usize,
    new_hash: u64,
    new_len: usize,
}

struct CachedUnifiedDiff {
    key: UnifiedDiffKey,
    lines: Vec<UnifiedDiffLine>,
}

fn hash_text(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

thread_local! {
    static UNIFIED_DIFF_CACHE: RefCell<Vec<CachedUnifiedDiff>> = const { RefCell::new(Vec::new()) };
}

/// Borrows the cached unified diff between `old` and `new` without recomputing on steady frames.
pub fn with_unified_diff<R>(old: &str, new: &str, f: impl FnOnce(&[UnifiedDiffLine]) -> R) -> R {
    let key = UnifiedDiffKey {
        old_hash: hash_text(old),
        old_len: old.len(),
        new_hash: hash_text(new),
        new_len: new.len(),
    };
    UNIFIED_DIFF_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(pos) = cache.iter().position(|entry| entry.key == key) {
            if pos != 0 {
                let entry = cache.remove(pos);
                cache.insert(0, entry);
            }
            return f(&cache[0].lines);
        }
        let lines = unified_diff_lines(old, new);
        if cache.len() >= MAX_CACHED_UNIFIED_DIFFS {
            cache.pop();
        }
        cache.insert(0, CachedUnifiedDiff { key, lines });
        f(&cache[0].lines)
    })
}

// ---------------------------------------------------------------------------
// Lightweight FNV-1a helpers
// ---------------------------------------------------------------------------

pub const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

#[inline]
pub fn fnv_bytes(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

#[inline]
fn fnv_u64(mut h: u64, v: u64) -> u64 {
    h ^= v;
    h = h.wrapping_mul(FNV_PRIME);
    h
}

fn sample_content_hash(bytes: &[u8]) -> u64 {
    let mut h = fnv_u64(FNV_OFFSET, bytes.len() as u64);
    let head = bytes.len().min(64);
    h = fnv_bytes(h, &bytes[..head]);
    if bytes.len() > 64 {
        let tail_start = bytes.len().saturating_sub(64);
        h = fnv_bytes(h, &bytes[tail_start..]);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, lines: &[(&str, &str)]) -> ParsedDiffFile {
        serde_json::from_value(serde_json::json!({
            "path": path,
            "hunks": [{
                "oldStart": 98,
                "newStart": 98,
                "header": "@@",
                "lines": lines
                    .iter()
                    .map(|(kind, content)| serde_json::json!({"type": kind, "content": content}))
                    .collect::<Vec<_>>(),
            }],
        }))
        .expect("diff file")
    }

    #[test]
    fn diff_rows_know_their_offsets_and_extent() {
        let files = [
            file("a", &[("context", "x"), ("add", "\tlonger"), ("add", "y")]),
            file("b", &[("remove", "z")]),
        ];
        let mut cache = DiffCache::default();
        for (mode, rows) in [(DiffViewMode::Unified, 8), (DiffViewMode::Split, 8)] {
            cache.ensure_fresh(&files, mode, &CollapsedBitset::default());
            assert_eq!(cache.rows().len(), rows);
            assert_eq!(cache.max_line_number(), 100);
            let (_, offsets, _) = cache.wrapped_offsets([1; 4], |row| match row {
                FlatDiffRow::FileHeader { .. } => 30.0,
                FlatDiffRow::HunkHeader { .. } => 20.0,
                _ => 40.0,
            });
            assert_eq!(
                offsets,
                &[0.0, 30.0, 50.0, 90.0, 130.0, 170.0, 200.0, 220.0, 260.0]
            );
            cache.wrapped_offsets([1; 4], |_| panic!("unchanged layout was measured again"));
            let (_, offsets, _) = cache.wrapped_offsets([2; 4], |_| 20.0);
            assert_eq!(offsets.last(), Some(&160.0));
        }
    }

    #[test]
    fn a_file_without_lines_stops_loading() {
        let mut file = ParsedDiffFile {
            path: "mode.sh".into(),
            status: Some(ParsedDiffFile::LOADING.into()),
            ..Default::default()
        };
        let mut cache = DiffCache::default();
        let mut hidden = |file: &ParsedDiffFile| {
            let files = std::slice::from_ref(file);
            cache.ensure_fresh(files, DiffViewMode::Unified, &CollapsedBitset::default());
            match cache.rows() {
                [FlatDiffRow::FileHeader { hidden, .. }] => *hidden,
                rows => panic!("{rows:?}"),
            }
        };
        assert_eq!(hidden(&file), Some("loading"));
        file.status = None;
        assert_eq!(hidden(&file), None);
    }

    #[test]
    fn folded_files_stay_folded_when_the_list_changes() {
        let (a, b, c) = (file("a", &[]), file("b", &[]), file("c", &[]));
        let mut view = ExplorerViewState::default();
        view.folded_later.insert("c".to_owned());
        let first = [b.clone(), c.clone()];
        view.replace_files(&[], &first);
        assert_eq!(view.folded_paths(&first), BTreeSet::from(["c".to_owned()]));
        view.replace_files(&first, &[a, b, c]);
        assert!(!view.collapsed.is_collapsed(1));
        assert!(view.collapsed.is_collapsed(2));
    }

    #[test]
    fn a_final_newline_does_not_add_a_line() {
        let mut cache = FilePreviewCache::default();
        cache.ensure_fresh("a.txt", "one\n\tthree\n");
        assert_eq!(cache.lines().len(), 2);
        assert_eq!(cache.max_columns(), 9);
    }

    #[test]
    fn a_preview_gets_its_colours_in_steps() {
        let mut cache = FilePreviewCache::default();
        cache.ensure_fresh("src/a.rs", "let a = 1;\nlet b = 2;\n");
        assert!(cache.lines().iter().all(|line| line.spans.is_empty()));
        assert!(cache.highlight_more(Duration::ZERO));
        assert!(!cache.lines()[0].spans.is_empty());
        assert!(cache.lines()[1].spans.is_empty());
        assert!(!cache.highlight_more(Duration::ZERO));
        assert!(!cache.lines()[1].spans.is_empty());

        cache.ensure_fresh("notes", "plain");
        assert!(!cache.highlight_more(Duration::ZERO));
    }

    #[test]
    fn diff_tree_compresses_single_child_folders_and_sums_stats() {
        let make = |path: &str, add: u32, del: u32, is_new: bool| ParsedDiffFile {
            path: path.into(),
            additions: add,
            deletions: del,
            is_new,
            ..Default::default()
        };
        let files = [
            make(".github/workflows/release.yml", 141, 26, false),
            make("native/porffor/node-parity/bytes.mjs", 121, 0, true),
            make("native/porffor/pty-smoke.mjs", 7, 4, false),
            make("native/pty/pty.c", 387, 0, false),
            make("README.md", 10, 2, false),
        ];
        let mut tree = DiffTreeCache::default();
        let mut collapsed = BTreeSet::new();
        tree.ensure_fresh(&files, &collapsed);

        let summary: Vec<_> = tree
            .rows()
            .iter()
            .map(|row| match row {
                DiffTreeRow::Folder {
                    dir_path,
                    display_name,
                    depth,
                    additions,
                    deletions,
                    ..
                } => format!("D{depth}:{display_name}({dir_path})+{additions}-{deletions}"),
                DiffTreeRow::File {
                    name,
                    depth,
                    additions,
                    deletions,
                    ..
                } => format!("F{depth}:{name}+{additions}-{deletions}"),
            })
            .collect();
        assert_eq!(
            summary,
            [
                "D0:.github/workflows(.github/workflows)+141-26",
                "F1:release.yml+141-26",
                "D0:native(native)+515-4",
                "D1:porffor(native/porffor)+128-4",
                "D2:node-parity(native/porffor/node-parity)+121-0",
                "F3:bytes.mjs+121-0",
                "F2:pty-smoke.mjs+7-4",
                "D1:pty(native/pty)+387-0",
                "F2:pty.c+387-0",
                "F0:README.md+10-2",
            ]
        );

        collapsed.insert("native/porffor".into());
        tree.ensure_fresh(&files, &collapsed);
        assert!(
            !tree
                .rows()
                .iter()
                .any(|r| matches!(r, DiffTreeRow::File { name, .. } if name == "bytes.mjs"))
        );
        // Collapsed folder retains full subtree stats and folder_paths keeps nested folders.
        assert!(tree.rows().iter().any(|r| matches!(
            r,
            DiffTreeRow::Folder { dir_path, additions: 128, deletions: 4, collapsed: true, .. }
                if dir_path == "native/porffor"
        )));
        assert!(tree.folder_paths().iter().any(|p| p == "native/porffor/node-parity"));
    }

    #[test]
    fn format_diff_count_uses_compact_k_and_m_suffixes() {
        assert_eq!(format_diff_count(0), "0");
        assert_eq!(format_diff_count(141), "141");
        assert_eq!(format_diff_count(999), "999");
        assert_eq!(format_diff_count(1_000), "1k");
        assert_eq!(format_diff_count(66_500), "66.5k");
        assert_eq!(format_diff_count(67_320), "67.3k");
        assert_eq!(format_diff_count(1_250_000), "1.3m");
    }

    #[test]
    fn unified_diff_emits_compact_hunks_with_three_context_lines() {
        let old: String = (1..=20).map(|i| format!("line {i}\n")).collect();
        let new = old.replace("line 10\n", "line 10 edited\nline 10b\n");
        let lines = unified_diff_lines(&old, &new);
        let rendered: Vec<(char, &str)> = lines.iter().map(|l| (l.sign, l.text.as_str())).collect();
        assert_eq!(
            rendered,
            [
                ('@', "@@ -7,7 +7,8 @@"),
                (' ', "line 7"),
                (' ', "line 8"),
                (' ', "line 9"),
                ('-', "line 10"),
                ('+', "line 10 edited"),
                ('+', "line 10b"),
                (' ', "line 11"),
                (' ', "line 12"),
                (' ', "line 13"),
            ]
        );
        assert_eq!(unified_diff_stats(&old, &new), (2, 1));
    }

    #[test]
    fn unified_diff_splits_distant_hunks_and_merges_close_ones() {
        let old: String = (1..=30).map(|i| format!("l{i}\n")).collect();
        // Distant edits (line 2 and line 28): two separate hunks.
        let distant = old.replace("l2\n", "L2\n").replace("l28\n", "L28\n");
        let hunks: Vec<String> = unified_diff_lines(&old, &distant)
            .into_iter()
            .filter(|l| l.sign == '@')
            .map(|l| l.text)
            .collect();
        assert_eq!(hunks, ["@@ -1,5 +1,5 @@", "@@ -25,6 +25,6 @@"]);

        // Close edits (line 5 and line 11, 5 unchanged lines between <= 6): one merged hunk.
        let close = old.replace("l5\n", "L5\n").replace("l11\n", "L11\n");
        let close_headers: Vec<String> = unified_diff_lines(&old, &close)
            .into_iter()
            .filter(|l| l.sign == '@')
            .map(|l| l.text)
            .collect();
        assert_eq!(close_headers, ["@@ -2,13 +2,13 @@"]);

        assert!(unified_diff_lines(&old, &old).is_empty());
        assert_eq!(unified_diff_stats(&old, &old), (0, 0));
    }

    #[test]
    fn myers_ops_reconstruct_target_and_match_optimal_edit_distance() {
        fn dp_edit_distance(a: &[&str], b: &[&str]) -> usize {
            let mut dp = vec![vec![0usize; b.len() + 1]; a.len() + 1];
            for (i, row) in dp.iter_mut().enumerate() {
                row[0] = i;
            }
            for (j, cell) in dp[0].iter_mut().enumerate() {
                *cell = j;
            }
            for i in 1..=a.len() {
                for j in 1..=b.len() {
                    dp[i][j] = if a[i - 1] == b[j - 1] {
                        dp[i - 1][j - 1]
                    } else {
                        1 + dp[i - 1][j].min(dp[i][j - 1])
                    };
                }
            }
            dp[a.len()][b.len()]
        }

        let alphabet = ["a", "b", "c", "d", "e"];
        let mut seed = 0x1234_5678_9abc_def0u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 33) as usize
        };

        for _ in 0..200 {
            let n = next() % 18;
            let m = next() % 18;
            let old: Vec<&str> = (0..n).map(|_| alphabet[next() % alphabet.len()]).collect();
            let new: Vec<&str> = (0..m).map(|_| alphabet[next() % alphabet.len()]).collect();
            let ops = diff_line_ops(&old, &new);

            let mut rebuilt_old = Vec::new();
            let mut rebuilt_new = Vec::new();
            let mut edits = 0usize;
            let mut saw_insert = false;
            for op in &ops {
                match *op {
                    LineOp::Equal(oi, ni) => {
                        assert_eq!(old[oi], new[ni]);
                        rebuilt_old.push(old[oi]);
                        rebuilt_new.push(new[ni]);
                        saw_insert = false;
                    }
                    LineOp::Delete(oi) => {
                        assert!(!saw_insert, "deletions must precede additions in a change block");
                        rebuilt_old.push(old[oi]);
                        edits += 1;
                    }
                    LineOp::Insert(ni) => {
                        rebuilt_new.push(new[ni]);
                        edits += 1;
                        saw_insert = true;
                    }
                }
            }
            assert_eq!(rebuilt_old, old);
            assert_eq!(rebuilt_new, new);
            assert_eq!(edits, dp_edit_distance(&old, &new), "old={old:?} new={new:?}");
        }
    }

    #[test]
    fn file_filter_cache_detects_middle_entry_changes() {
        let entry = |name: &str, kind: &str| FileEntry {
            name: name.to_owned(),
            path: name.to_owned(),
            kind: kind.to_owned(),
            size: Some(10),
        };
        let mut cache = FileFilterCache::default();
        let before = vec![
            entry("alpha.rs", "file"),
            entry("beta.rs", "file"),
            entry("omega.rs", "file"),
        ];
        cache.ensure_fresh("/repo", ".", &before, "zeta");
        assert!(cache.indices().is_empty());

        let after = vec![
            entry("alpha.rs", "file"),
            entry("zeta.rs", "file"),
            entry("omega.rs", "file"),
        ];
        cache.ensure_fresh("/repo", ".", &after, "zeta");
        assert_eq!(cache.indices(), &[1]);
    }

    #[test]
    fn large_diff_tree_and_cache_build_fast_without_cloning_lines() {
        let files: Vec<ParsedDiffFile> = (0..300)
            .map(|i| {
                let path = format!("src/dir_{}/sub_{}/file_{i}.rs", i % 20, i % 5);
                file(
                    &path,
                    &[
                        ("context", "let before = 1;"),
                        ("remove", "let value = old_name(before);"),
                        ("add", "let value = new_name(before);"),
                        ("context", "return value;"),
                    ],
                )
            })
            .collect();

        let mut tree = DiffTreeCache::default();
        let collapsed_dirs = BTreeSet::new();
        tree.ensure_fresh_versioned(&files, 1, &collapsed_dirs, 0);
        assert!(tree.rows().len() > 300);

        let mut diff = DiffCache::default();
        let collapsed = CollapsedBitset::default();
        diff.ensure_fresh_versioned(&files, 1, DiffViewMode::Unified, &collapsed);
        // 300 files * (1 file header + 1 hunk header + 4 lines) = 1800 rows.
        assert_eq!(diff.rows().len(), 1800);

        // Verify lazy word highlight resolves on demand for paired remove/add rows.
        let FlatDiffRow::UnifiedLine {
            kind,
            line_ref,
            pair_line,
            ..
        } = diff.rows()[3]
        else {
            panic!("expected remove row");
        };
        assert_eq!(kind, DiffLineKind::Remove);
        let hl = DiffCache::unified_highlight(&files, kind, line_ref, pair_line)
            .expect("paired remove row should produce a word highlight");
        assert_eq!(&DiffCache::line_text(&files, line_ref)[hl.start..hl.end], "old_name");

        // Huge minified lines skip word-diff scanning cleanly.
        let huge_a = format!("prefix_{}_suffix", "a".repeat(10_000));
        let huge_b = format!("prefix_{}_suffix", "b".repeat(10_000));
        assert_eq!(compute_word_diff(&huge_a, &huge_b), (None, None));
    }

    #[test]
    fn diffstat_blocks_allocates_five_proportional_slots() {
        assert_eq!(diffstat_blocks(0, 0), (0, 0, 5));
        assert_eq!(diffstat_blocks(1, 0), (1, 0, 4));
        assert_eq!(diffstat_blocks(0, 2), (0, 2, 3));
        assert_eq!(diffstat_blocks(10, 0), (5, 0, 0));
        assert_eq!(diffstat_blocks(0, 10), (0, 5, 0));
        assert_eq!(diffstat_blocks(100, 1), (4, 1, 0));
        assert_eq!(diffstat_blocks(1, 100), (1, 4, 0));
        assert_eq!(diffstat_blocks(50, 50), (3, 2, 0));
    }

    #[test]
    fn diff_tree_filtered_supports_fuzzy_query_status_chips_and_unreviewed() {
        let mut added = file("src/new_feature.rs", &[("add", "fn hi() {}")]);
        added.is_new = true;
        let mut deleted = file("src/legacy.rs", &[("remove", "fn old() {}")]);
        deleted.is_deleted = true;
        let modified = file("src/ui/explorer.rs", &[("remove", "a"), ("add", "b")]);
        let files = vec![added, deleted, modified];

        let mut tree = DiffTreeCache::default();
        let mut collapsed = BTreeSet::from(["src".to_owned()]);
        let mut reviewed = BTreeSet::from(["src/ui/explorer.rs".to_owned()]);

        // Fuzzy query auto-expands collapsed folders and matches explorer.rs.
        tree.ensure_fresh_filtered(
            &files,
            1,
            &collapsed,
            1,
            "explr",
            DiffStatusFilter::All,
            &reviewed,
            1,
        );
        assert_eq!(tree.matched_files(), 1);
        assert!(tree.rows().iter().any(|r| matches!(r, DiffTreeRow::File { path, .. } if path == "src/ui/explorer.rs")));

        // Status filter chips.
        tree.ensure_fresh_filtered(
            &files,
            1,
            &collapsed,
            1,
            "",
            DiffStatusFilter::Added,
            &reviewed,
            1,
        );
        assert_eq!(tree.matched_files(), 1);
        assert!(tree.rows().iter().any(|r| matches!(r, DiffTreeRow::File { path, .. } if path == "src/new_feature.rs")));

        tree.ensure_fresh_filtered(
            &files,
            1,
            &collapsed,
            1,
            "",
            DiffStatusFilter::Deleted,
            &reviewed,
            1,
        );
        assert_eq!(tree.matched_files(), 1);
        assert!(tree.rows().iter().any(|r| matches!(r, DiffTreeRow::File { path, .. } if path == "src/legacy.rs")));

        // Unreviewed excludes already-reviewed explorer.rs.
        tree.ensure_fresh_filtered(
            &files,
            1,
            &collapsed,
            1,
            "",
            DiffStatusFilter::Unreviewed,
            &reviewed,
            1,
        );
        assert_eq!(tree.matched_files(), 2);
        assert!(!tree.rows().iter().any(|r| matches!(r, DiffTreeRow::File { path, .. } if path == "src/ui/explorer.rs")));

        // Clearing filters restores collapsed state.
        collapsed.insert("src".to_owned());
        reviewed.clear();
        tree.ensure_fresh_filtered(
            &files,
            1,
            &collapsed,
            2,
            "",
            DiffStatusFilter::All,
            &reviewed,
            2,
        );
        assert_eq!(tree.matched_files(), 3);
        assert_eq!(tree.rows().len(), 1);
    }

    #[test]
    fn reviewed_files_persist_when_unchanged_and_reset_when_edited() {
        let mut view = ExplorerViewState::default();
        let f1 = file("src/a.rs", &[("add", "x")]);
        let f2 = file("src/b.rs", &[("remove", "y")]);
        let first = [f1.clone(), f2.clone()];
        view.replace_files(&[], &first);
        assert!(view.toggle_reviewed("src/a.rs"));
        assert!(view.toggle_reviewed("src/b.rs"));

        // Reload where a.rs is unchanged and b.rs has new additions.
        let mut f2_edited = f2;
        f2_edited.additions += 3;
        view.replace_files(&first, &[f1, f2_edited]);
        assert!(view.reviewed_files.contains("src/a.rs"));
        assert!(!view.reviewed_files.contains("src/b.rs"));
    }

    #[test]
    fn diff_minimap_marks_maps_headers_adds_removes_and_mixed() {
        let f = file(
            "src/a.rs",
            &[
                ("context", "ctx"),
                ("add", "added"),
                ("remove", "removed"),
            ],
        );
        let files = vec![f];
        let mut cache = DiffCache::default();
        cache.ensure_fresh(&files, DiffViewMode::Unified, &CollapsedBitset::default());
        let key = [1, 2, 3, 4];
        let _ = cache.wrapped_offsets(key, |_| 20.0);
        use DiffMinimapMark::{Add, Empty, Header, Mixed, Remove};
        assert_eq!(cache.cached_minimap_marks(key, 5), &[Header, Empty, Empty, Add, Remove]);
        assert_eq!(cache.cached_minimap_marks(key, 2), &[Header, Mixed]);
    }
}
