#[cfg(test)]
mod tests;

use super::AppState;
use crate::client::{ExplorerPrefetchResult, UiCommand};
use crate::diff_cache::with_explorer_state;
use crate::protocol::{DiffCompare, DiffScope, FileEntry, ParsedDiffFile};
use crate::ui::explorer;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use crate::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExplorerTab {
    #[default]
    #[serde(alias = "Terminals", alias = "Browser")]
    Files,
    Changes,
    Tasks,
    Disk,
    Processes,
    Subagents,
    Board,
    Sortie,
    Cua,
    Memory,
}

/// Maximum cached directory listings retained per workspace in the Explorer Files tree.
pub const MAX_EXPLORER_CACHED_DIRS: usize = 512;
/// Maximum number of workspaces whose directory listings are retained in the Explorer LRU.
pub const MAX_EXPLORER_WORKSPACE_CACHES: usize = 8;
/// Maximum cached `.gitignore` directory results retained per workspace.
pub const MAX_GITIGNORE_CACHED_DIRS: usize = 512;
/// Maximum expanded directories re-fetched at once on a manual refresh.
const MAX_REFRESH_EXPANDED_DIRS: usize = 64;

/// Normalizes a relative directory path from the daemon or UI (`""` for workspace root).
pub fn normalize_explorer_dir_path(path: &str) -> String {
    let trimmed = path.trim().trim_matches('/');
    if trimmed.is_empty() || trimmed == "." {
        String::new()
    } else if let Some(rest) = trimmed.strip_prefix("./") {
        rest.trim_matches('/').to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Normalizes a file or directory entry path relative to the workspace root.
pub fn normalize_explorer_entry_path(parent_dir: &str, entry_path: &str, entry_name: &str) -> String {
    let normalized = normalize_explorer_dir_path(entry_path);
    if !normalized.is_empty() {
        normalized
    } else if parent_dir.is_empty() {
        entry_name.to_owned()
    } else {
        format!("{parent_dir}/{entry_name}")
    }
}

fn hash_dir_entries(entries: &[FileEntry]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let mut h = FNV_OFFSET;
    for entry in entries {
        for &b in entry.path.as_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(FNV_PRIME);
        }
        h ^= 0;
        h = h.wrapping_mul(FNV_PRIME);
        for &b in entry.kind.as_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(FNV_PRIME);
        }
        h ^= 0xff;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

#[derive(Clone, Debug, Default)]
pub struct CachedGitIgnore {
    pub entries_key: u64,
    pub ignored: HashSet<String>,
    pub last_access: u64,
}

/// Bounded per-workspace cache of `.gitignore` results keyed by normalized directory path.
#[derive(Clone, Debug, Default)]
pub struct GitIgnoreCache {
    pub dirs: HashMap<String, CachedGitIgnore>,
    pending: HashMap<String, (u64, u64)>,
    pub epoch: u64,
    /// Monotonic counter bumped whenever resolved ignored entries change.
    pub version: u64,
    access_clock: u64,
}

impl GitIgnoreCache {
    pub(super) fn with_epoch_and_version(epoch: u64, version: u64) -> Self {
        Self {
            epoch,
            version,
            ..Self::default()
        }
    }

    fn next_access(&mut self) -> u64 {
        self.access_clock = self.access_clock.wrapping_add(1);
        self.access_clock
    }

    fn bump(&mut self) {
        self.version = self.version.wrapping_add(1);
    }

    pub fn next_epoch(&mut self) -> u64 {
        let next = self.epoch.wrapping_add(1);
        self.epoch = if next == 0 { 1 } else { next };
        self.epoch
    }

    pub fn is_fresh(&self, dir: &str, entries_key: u64) -> bool {
        self.dirs
            .get(dir)
            .is_some_and(|cached| cached.entries_key == entries_key)
    }

    pub fn is_pending(&self, dir: &str, entries_key: u64) -> bool {
        self.pending
            .get(dir)
            .is_some_and(|&(epoch, key)| epoch == self.epoch && key == entries_key)
    }

    pub fn mark_pending(&mut self, dir: &str, entries_key: u64) {
        self.pending.insert(dir.to_owned(), (self.epoch, entries_key));
    }

    pub fn clear_pending(&mut self, dir: &str, epoch: u64, entries_key: u64) {
        if self
            .pending
            .get(dir)
            .is_some_and(|&(e, k)| e == epoch && k == entries_key)
        {
            self.pending.remove(dir);
        }
    }

    /// Returns `true` if `path` is directly recorded as ignored in its parent directory's entry.
    pub fn is_direct_ignored(&self, parent_dir: &str, path: &str) -> bool {
        self.dirs
            .get(parent_dir)
            .is_some_and(|cached| cached.ignored.contains(path))
    }

    /// Returns `true` if `dir` itself or any ancestor directory is recorded as ignored.
    pub fn is_ancestor_ignored(&self, dir: &str) -> bool {
        let normalized = normalize_explorer_dir_path(dir);
        if normalized.is_empty() {
            return false;
        }
        let mut parent = "";
        for (idx, _) in normalized.match_indices('/') {
            let ancestor = &normalized[..idx];
            if self.is_direct_ignored(parent, ancestor) {
                return true;
            }
            parent = ancestor;
        }
        self.is_direct_ignored(parent, &normalized)
    }

    /// Returns `true` if `entry_path` inside `parent_dir` is ignored directly or via an ancestor.
    pub fn is_entry_ignored(&self, parent_dir: &str, entry_path: &str) -> bool {
        self.is_direct_ignored(parent_dir, entry_path) || self.is_ancestor_ignored(parent_dir)
    }

    /// Stores a resolved git-ignore set, returning `true` when the stored set changed.
    pub fn apply_dir(
        &mut self,
        dir: &str,
        entries_key: u64,
        ignored: HashSet<String>,
    ) -> bool {
        let changed = self
            .dirs
            .get(dir)
            .is_none_or(|prev| prev.ignored != ignored || prev.entries_key != entries_key);
        let semantic_change = self
            .dirs
            .get(dir)
            .is_none_or(|prev| prev.ignored != ignored);
        if !changed {
            return false;
        }
        let stamp = self.next_access();
        self.dirs.insert(
            dir.to_owned(),
            CachedGitIgnore {
                entries_key,
                ignored,
                last_access: stamp,
            },
        );
        self.evict_if_needed();
        if semantic_change {
            self.bump();
            true
        } else {
            false
        }
    }

    pub fn invalidate_dir(&mut self, raw_dir: &str) {
        let key = normalize_explorer_dir_path(raw_dir);
        let removed = self.dirs.remove(&key).is_some();
        self.pending.remove(&key);
        if removed {
            self.bump();
        }
    }

    pub fn invalidate_all(&mut self) {
        self.next_epoch();
        self.pending.clear();
        if !self.dirs.is_empty() {
            self.dirs.clear();
            self.bump();
        }
    }

    fn evict_if_needed(&mut self) {
        while self.dirs.len() > MAX_GITIGNORE_CACHED_DIRS {
            let victim = self
                .dirs
                .iter()
                .filter(|(k, _)| !k.is_empty())
                .min_by_key(|(_, v)| v.last_access)
                .map(|(k, _)| k.clone());
            match victim {
                Some(key) => {
                    self.dirs.remove(&key);
                }
                None => break,
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct CachedDirectory {
    /// Pre-sorted entries (directories first, then ASCII case-insensitive name).
    pub entries: Vec<FileEntry>,
    /// Content hash over sorted `(path, kind)` pairs for `.gitignore` cache validation.
    pub entries_key: u64,
    pub error: Option<String>,
    pub last_access: u64,
}

#[derive(Clone, Debug, Default)]
pub struct FileTreeStore {
    prefetched_root_at: Option<Instant>,
    /// Cached directory listings keyed by normalized relative path (`""` = workspace root).
    pub dirs: HashMap<String, CachedDirectory>,
    /// Normalized directory paths currently expanded in Tree view.
    pub expanded: BTreeSet<String>,
    /// Normalized directory paths currently awaiting a `ListFiles` response.
    pub loading: HashSet<String>,
    /// Monotonic revision bumped on every mutation to `dirs`, `expanded`, or `loading`.
    pub version: u64,
    /// Monotonic access counter for LRU eviction when `dirs.len() > MAX_EXPLORER_CACHED_DIRS`.
    access_clock: u64,
}

impl FileTreeStore {
    fn bump(&mut self) {
        self.version = self.version.wrapping_add(1);
    }

    fn next_access(&mut self) -> u64 {
        self.access_clock = self.access_clock.wrapping_add(1);
        self.access_clock
    }

    pub fn get_dir(&self, dir: &str) -> Option<&CachedDirectory> {
        self.dirs.get(dir)
    }

    pub fn is_expanded(&self, dir: &str) -> bool {
        self.expanded.contains(dir)
    }

    pub fn is_loading(&self, dir: &str) -> bool {
        self.loading.contains(dir)
    }

    /// Marks `dir` as in-flight and returns `true` only when a new RPC should be sent.
    pub fn begin_loading(&mut self, raw_dir: &str) -> bool {
        let key = normalize_explorer_dir_path(raw_dir);
        if self.loading.insert(key) {
            self.bump();
            true
        } else {
            false
        }
    }

    /// Stores a directory listing response, sorting entries once and enforcing the cache bound.
    pub fn apply_loaded(&mut self, raw_path: &str, mut entries: Vec<FileEntry>, error: Option<String>) {
        let key = normalize_explorer_dir_path(raw_path);
        self.loading.remove(&key);
        if key.is_empty() {
            self.prefetched_root_at = None;
        }
        for entry in &mut entries {
            entry.path = normalize_explorer_entry_path(&key, &entry.path, &entry.name);
        }
        let files = crate::core_services::files_presentation();
        entries.sort_by(|a, b| {
            files.compare_entries(a.kind == "directory", &a.name, b.kind == "directory", &b.name)
        });
        let entries_key = hash_dir_entries(&entries);
        let stamp = self.next_access();
        self.dirs.insert(
            key,
            CachedDirectory {
                entries,
                entries_key,
                error,
                last_access: stamp,
            },
        );
        self.evict_if_needed();
        self.bump();
    }

    fn evict_if_needed(&mut self) {
        while self.dirs.len() > MAX_EXPLORER_CACHED_DIRS {
            // Prefer evicting the least recently accessed collapsed non-root directory.
            let victim = self
                .dirs
                .iter()
                .filter(|(k, _)| !k.is_empty() && !self.expanded.contains(k.as_str()))
                .min_by_key(|(_, v)| v.last_access)
                .map(|(k, _)| k.clone())
                .or_else(|| {
                    self.dirs
                        .iter()
                        .filter(|(k, _)| !k.is_empty())
                        .min_by_key(|(_, v)| v.last_access)
                        .map(|(k, _)| k.clone())
                });
            match victim {
                Some(key) => {
                    self.dirs.remove(&key);
                }
                None => break,
            }
        }
    }

    /// Expands `dir` and returns `true` if its children must be fetched from the daemon.
    pub fn expand(&mut self, raw_dir: &str) -> bool {
        let key = normalize_explorer_dir_path(raw_dir);
        if key.is_empty() {
            return false;
        }
        let inserted = self.expanded.insert(key.clone());
        if self.dirs.contains_key(&key) {
            let stamp = self.next_access();
            if let Some(dir) = self.dirs.get_mut(&key) {
                dir.last_access = stamp;
            }
            if inserted {
                self.bump();
            }
            return false;
        }
        if inserted {
            self.bump();
        }
        self.begin_loading(&key)
    }

    /// Collapses `dir` and returns whether state changed.
    pub fn collapse(&mut self, raw_dir: &str) -> bool {
        let key = normalize_explorer_dir_path(raw_dir);
        if self.expanded.remove(&key) {
            self.bump();
            true
        } else {
            false
        }
    }

    /// Toggles `dir` and returns `(now_expanded, needs_fetch)`.
    pub fn toggle_expand(&mut self, raw_dir: &str) -> (bool, bool) {
        let key = normalize_explorer_dir_path(raw_dir);
        if key.is_empty() {
            return (false, false);
        }
        if self.expanded.contains(&key) {
            self.collapse(&key);
            (false, false)
        } else {
            let needs_fetch = self.expand(&key);
            (true, needs_fetch)
        }
    }

    /// Collapses every expanded directory.
    pub fn collapse_all(&mut self) -> bool {
        if self.expanded.is_empty() {
            false
        } else {
            self.expanded.clear();
            self.bump();
            true
        }
    }

    /// Collapses `dir` and any expanded descendants underneath it.
    pub fn collapse_subtree(&mut self, raw_dir: &str) -> bool {
        let key = normalize_explorer_dir_path(raw_dir);
        if key.is_empty() {
            return self.collapse_all();
        }
        let before = self.expanded.len();
        self.expanded.retain(|p| {
            p != &key
                && !p
                    .strip_prefix(key.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
        });
        if self.expanded.len() != before {
            self.bump();
            true
        } else {
            false
        }
    }

    /// Expands `dir` and each of its ancestor directories, returning any directories that need loading.
    pub fn expand_path_and_ancestors(&mut self, raw_dir: &str) -> Vec<String> {
        let key = normalize_explorer_dir_path(raw_dir);
        let mut to_fetch = Vec::new();
        if !self.dirs.contains_key("") && self.begin_loading("") {
            to_fetch.push(String::new());
        }
        if key.is_empty() {
            return to_fetch;
        }
        let mut acc = String::new();
        for segment in key.split('/') {
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(segment);
            if self.expand(&acc) {
                to_fetch.push(acc.clone());
            }
        }
        to_fetch
    }

    /// Invalidates a single cached directory and marks it loading for a fresh fetch.
    pub fn invalidate_dir(&mut self, raw_dir: &str) -> bool {
        let key = normalize_explorer_dir_path(raw_dir);
        self.dirs.remove(&key);
        self.loading.remove(&key);
        self.bump();
        self.begin_loading(&key)
    }

    /// Invalidates all cached listings for this workspace while keeping `expanded`,
    /// returning the normalized directories to re-fetch (always including root `""`).
    pub fn invalidate_all_keep_expanded(&mut self) -> Vec<String> {
        self.dirs.clear();
        self.loading.clear();
        self.bump();
        let mut to_fetch = Vec::new();
        if self.begin_loading("") {
            to_fetch.push(String::new());
        }
        let expanded_dirs: Vec<String> = self
            .expanded
            .iter()
            .take(MAX_REFRESH_EXPANDED_DIRS)
            .cloned()
            .collect();
        for dir in expanded_dirs {
            if self.begin_loading(&dir) {
                to_fetch.push(dir);
            }
        }
        to_fetch
    }

    pub fn clear_loading(&mut self) {
        if !self.loading.is_empty() {
            self.loading.clear();
            self.bump();
        }
    }
}

pub const MAX_PREFETCH_FILE_BYTES: usize = 64 * 1024;
pub const MAX_PREFETCH_DIRECTORY_ENTRIES: usize = 256;
const PREFETCH_TEXT_ENTRIES: usize = 8;

#[derive(Clone, Debug)]
pub(super) struct PendingPrefetch {
    cwd: String,
    id: u64,
    revision: u64,
    path: String,
}

#[derive(Clone, Debug, Default)]
pub struct ExplorerState {
    pub active_tab: ExplorerTab,
    pub current_cwd: String,
    pub current_path: String,
    pub files: Vec<FileEntry>,
    pub file_error: Option<String>,
    /// Answers the last `ListFiles` request. Until then an empty list is still loading.
    pub files_loaded: bool,
    /// Per-workspace cached directory listings, expanded paths, and in-flight requests for Tree view.
    pub file_tree: FileTreeStore,
    /// Per-workspace cached `.gitignore` status for local Explorer Files listings.
    pub git_ignore: GitIgnoreCache,
    /// Bounded LRU of recent workspace file tree caches keyed by `cwd`.
    pub file_tree_lru: Vec<(String, FileTreeStore)>,
    pub file_listing_revision: u64,
    pub(super) pending_prefetch: Option<PendingPrefetch>,
    pub(super) prefetched_text: VecDeque<(String, String, String)>,
    pub(crate) preview_request: Option<String>,
    pub preview_path: Option<String>,
    pub preview_content: String,
    pub preview_error: Option<String>,
    /// One-shot 1-based line jump requested when opening a file preview from a terminal link.
    pub preview_scroll_line: Option<(String, u32)>,
    /// Highlighted 1-based line number in the active file preview.
    pub preview_highlight_line: Option<(String, u32)>,
    pub diff_files: Vec<ParsedDiffFile>,
    /// O(1) lookup from file path to index in `diff_files`.
    pub diff_index: HashMap<String, usize>,
    pub diff_error: Option<String>,
    /// The two above answer the last request. Until then no files does not mean no changes.
    pub diff_loaded: bool,
    /// Monotonic counter bumped whenever `diff_files` changes for O(1) cache validation.
    pub diff_version: u64,
    /// Selected comparison scope (`All` matches `workspace.diff_stat`).
    pub diff_scope: DiffScope,
    /// Active comparison endpoints for `diff_files` (drops late frames from prior scopes).
    pub diff_compare: Option<DiffCompare>,
    /// Live daemon `(cwd, compare, ignore_whitespace)` diff subscription.
    pub diff_subscribed: Option<(String, DiffCompare, bool)>,
    /// Whether the daemon has answered for the current diff epoch.
    pub daemon_diff_answered: bool,
    /// Monotonic epoch incremented on cwd / whitespace / forced refresh to reject stale reads.
    pub diff_epoch: u64,
    /// Last completed daemon revision's files by path for hydrating incremental `BEGIN` deltas
    /// even after an interrupted revision.
    pub committed_diff_files: HashMap<String, ParsedDiffFile>,
    /// True while waiting for a forced non-incremental resync after an incremental revision lacked
    /// committed hunks.
    pub diff_resync_pending: bool,
    /// Recent `(cwd, compare, ignore_whitespace)` diff LRU for instant switching.
    pub diff_lru: Vec<(String, DiffCompare, bool, Vec<ParsedDiffFile>)>,
}

impl ExplorerState {
    fn invalidate_prefetched_files(&mut self) {
        self.file_listing_revision = self.file_listing_revision.wrapping_add(1);
        self.prefetched_text.clear();
    }

    pub(super) fn drop_file_prefetch(&mut self) {
        self.pending_prefetch = None;
        self.invalidate_prefetched_files();
    }

    fn accept_prefetch(&mut self, id: u64, result: Option<ExplorerPrefetchResult>) {
        if self
            .pending_prefetch
            .as_ref()
            .is_none_or(|pending| pending.id != id)
        {
            return;
        }
        let pending = self.pending_prefetch.take().unwrap();
        if pending.revision != self.file_listing_revision || pending.cwd != self.current_cwd {
            return;
        }
        let path = pending.path;
        match result {
            Some(ExplorerPrefetchResult::Directory(entries))
                if entries.len() <= MAX_PREFETCH_DIRECTORY_ENTRIES
                    && self.file_tree.get_dir(&path).is_none()
                    && !self.file_tree.is_loading(&path) =>
            {
                self.file_tree.apply_loaded(&path, entries, None);
            }
            Some(ExplorerPrefetchResult::Text(text))
                if text.len() <= MAX_PREFETCH_FILE_BYTES && !text.contains(['\0', '\u{fffd}']) =>
            {
                if self.prefetched_text.len() == PREFETCH_TEXT_ENTRIES {
                    self.prefetched_text.pop_front();
                }
                self.prefetched_text.push_back((pending.cwd, path, text));
            }
            _ => {}
        }
    }

    pub(crate) fn open_prefetched_file(&mut self, path: &str) -> bool {
        let Some((_, _, text)) = self
            .prefetched_text
            .iter()
            .rev()
            .find(|(cwd, cached, _)| cwd == &self.current_cwd && cached == path)
        else {
            return false;
        };
        self.preview_request = None;
        self.preview_content.clone_from(text);
        self.preview_error = None;
        self.preview_path = Some(path.to_owned());
        true
    }

    /// Whether an answer about `cwd` belongs here. One for the workspace shown before may come late.
    pub(super) fn takes_answer_for(&self, cwd: &str) -> bool {
        self.current_cwd.is_empty() || self.current_cwd == cwd
    }

    /// True if a diff reply still matches active workspace, epoch, and comparison endpoints.
    pub(super) fn takes_diff_answer(&self, cwd: &str, compare: &DiffCompare, epoch: u64) -> bool {
        if !self.takes_answer_for(cwd) {
            return false;
        }
        if epoch != 0 && self.diff_epoch != 0 && epoch != self.diff_epoch {
            return false;
        }
        match &self.diff_compare {
            Some(active) => active == compare,
            None => self.diff_epoch == 0,
        }
    }

    pub(super) fn next_diff_epoch(&mut self) -> u64 {
        let next = self.diff_epoch.wrapping_add(1);
        self.diff_epoch = if next == 0 { 1 } else { next };
        self.diff_epoch
    }

    pub fn rebuild_diff_index(&mut self) {
        self.diff_index.clear();
        self.diff_index.reserve(self.diff_files.len());
        for (idx, file) in self.diff_files.iter().enumerate() {
            self.diff_index.insert(file.path.clone(), idx);
        }
        self.diff_version = self.diff_version.wrapping_add(1);
    }

    fn save_file_tree_lru(&mut self) {
        if self.current_cwd.is_empty()
            || (self.file_tree.dirs.is_empty() && self.file_tree.expanded.is_empty())
        {
            return;
        }
        let mut snapshot = std::mem::take(&mut self.file_tree);
        snapshot.clear_loading();
        self.file_tree_lru.retain(|(c, _)| c != &self.current_cwd);
        self.file_tree_lru.insert(0, (self.current_cwd.clone(), snapshot));
        self.file_tree_lru.truncate(MAX_EXPLORER_WORKSPACE_CACHES);
    }

    fn save_diff_lru(
        &mut self,
        ignore_whitespace: bool,
        snapshot: impl FnOnce(&mut Vec<ParsedDiffFile>) -> Vec<ParsedDiffFile>,
    ) {
        let Some(compare) = self.diff_compare.clone() else {
            return;
        };
        if self.current_cwd.is_empty() || !self.diff_loaded || self.diff_error.is_some() {
            return;
        }
        self.diff_lru.retain(|(c, cmp, ws, _)| {
            !(c == &self.current_cwd && cmp == &compare && *ws == ignore_whitespace)
        });
        self.diff_lru.insert(
            0,
            (self.current_cwd.clone(), compare, ignore_whitespace, snapshot(&mut self.diff_files)),
        );
        self.diff_lru.truncate(6);
    }

    fn take_diff_lru(
        &mut self,
        cwd: &str,
        compare: &DiffCompare,
        ignore_whitespace: bool,
    ) -> Option<Vec<ParsedDiffFile>> {
        let pos = self
            .diff_lru
            .iter()
            .position(|(c, cmp, ws, _)| c == cwd && cmp == compare && *ws == ignore_whitespace)?;
        Some(self.diff_lru.remove(pos).3)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspacePanel {
    tab: ExplorerTab,
    path: String,
    preview: Option<String>,
    #[serde(default)]
    diff_scope: DiffScope,
}

impl AppState {
    pub(crate) fn request_explorer_preview(&mut self, cwd: String, path: String) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let request_id = format!(
            "fsc-open-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        self.explorer.preview_request = Some(request_id.clone());
        self.send_cmd(UiCommand::ReadFile {
            request_id,
            cwd,
            path,
        });
    }

    pub(crate) fn can_prefetch_explorer(&self) -> bool {
        self.client.is_some()
            && matches!(self.connection, super::ConnectionState::Connected(_))
            && self.explorer.pending_prefetch.is_none()
    }

    pub(crate) fn prefetch_explorer(&mut self, path: String, directory: bool) {
        if !self.can_prefetch_explorer()
            || (directory
                && (self.explorer.file_tree.get_dir(&path).is_some()
                    || self.explorer.file_tree.is_loading(&path)))
            || (!directory
                && self
                    .explorer
                    .prefetched_text
                    .iter()
                    .any(|(cwd, cached, _)| cwd == &self.explorer.current_cwd && cached == &path))
        {
            return;
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.explorer.pending_prefetch = Some(PendingPrefetch {
            cwd: self.explorer.current_cwd.clone(),
            id,
            revision: self.explorer.file_listing_revision,
            path: path.clone(),
        });
        self.send_cmd(UiCommand::PrefetchExplorer {
            id,
            cwd: self.explorer.current_cwd.clone(),
            path,
            directory,
        });
    }

    pub(super) fn explorer_prefetched(&mut self, id: u64, result: Option<ExplorerPrefetchResult>) {
        self.explorer.accept_prefetch(id, result);
        self.changes.pane(crate::pane::Pane::Explorer);
    }

    /// Effective workspace ID for the active selection (workspace or its selected agent).
    pub fn explorer_workspace_id(&self) -> Option<&str> {
        self.selected_workspace_id.as_deref().or_else(|| {
            self.selected_agent_id
                .as_deref()
                .and_then(|id| self.agents.get(id))
                .and_then(|a| a.snapshot.workspace_id.as_deref())
        })
    }

    /// The directory of the selected workspace, or of the selected agent when it has none.
    pub fn selected_directory(&self) -> Option<&str> {
        self.selected_workspace_id
            .as_ref()
            .and_then(|ws_id| self.workspaces.get(ws_id))
            .map(|ws| ws.directory())
            .filter(|dir| !dir.is_empty())
            .or_else(|| {
                self.selected_agent_id
                    .as_ref()
                    .and_then(|id| self.agents.get(id))
                    .map(|a| a.snapshot.cwd.as_str())
            })
    }

    pub(super) fn explorer_tab_for_workspace(&self, workspace: &str) -> ExplorerTab {
        self.workspaces.get(workspace)
            .and_then(|ws| self.workspace_panels.get(ws.directory()))
            .map_or(self.explorer.active_tab, |panel| panel.tab)
    }

    pub(super) fn prefetch_checkout_status(&mut self, workspace: &str) {
        if let Some(cwd) = self.workspaces.get(workspace).map(|ws| ws.directory())
            && !cwd.is_empty()
            && !self.checkout_statuses.contains_key(cwd)
            && self.checkout_status_requested.insert(cwd.to_owned())
        {
            self.send_cmd(UiCommand::FetchCheckoutStatus { cwd: cwd.to_owned() });
        }
    }

    pub(super) fn prefetch_files_root(&mut self, workspace: &str) {
        let Some(cwd) = self.workspaces.get(workspace).map(|ws| ws.directory()) else {
            return;
        };
        if cwd.is_empty() || cwd == self.explorer.current_cwd
            || self.prefetched_files_request.is_some()
            || self.explorer.file_tree_lru.iter().any(|(key, tree)| key == cwd && tree.get_dir("").is_some())
        {
            return;
        }
        self.prefetched_files_request = Some((cwd.to_owned(), false));
        self.send_cmd(UiCommand::PrefetchFilesRoot(cwd.to_owned()));
    }

    pub(super) fn receive_prefetched_files(
        &mut self,
        cwd: String,
        entries: Vec<FileEntry>,
        error: Option<String>,
    ) {
        let Some((_, superseded)) = self.prefetched_files_request.take_if(|(dir, _)| *dir == cwd) else {
            return;
        };
        if superseded {
            return;
        }
        if self.explorer.current_cwd == cwd {
            let loaded = error.is_none();
            self.receive_file_list(cwd, "", entries, error);
            self.explorer.file_tree.prefetched_root_at = loaded.then(Instant::now);
        } else if error.is_none() {
            let lru = &mut self.explorer.file_tree_lru;
            let mut tree = lru.iter().position(|(key, _)| *key == cwd)
                .map(|i| lru.remove(i).1).unwrap_or_default();
            tree.apply_loaded("", entries, None);
            tree.prefetched_root_at = Some(Instant::now());
            lru.insert(0, (cwd, tree));
            lru.truncate(MAX_EXPLORER_WORKSPACE_CACHES);
        }
    }

    pub(super) fn receive_file_list(
        &mut self,
        cwd: String,
        path: &str,
        entries: Vec<FileEntry>,
        error: Option<String>,
    ) {
        if !self.explorer.takes_answer_for(&cwd) {
            return;
        }
        self.explorer.current_cwd = cwd;
        let dir = normalize_explorer_dir_path(path);
        self.explorer.file_tree.apply_loaded(&dir, entries, error);
        if dir == normalize_explorer_dir_path(&self.explorer.current_path) {
            self.explorer.current_path = dir.clone();
            if let Some(cached) = self.explorer.file_tree.get_dir(&dir) {
                self.explorer.files.clone_from(&cached.entries);
                self.explorer.file_error.clone_from(&cached.error);
            }
            self.explorer.files_loaded = true;
        }
        if self.explorer.active_tab == ExplorerTab::Files {
            self.request_git_ignore_for_dir(&dir);
        }
        self.changes.pane(crate::pane::Pane::Explorer);
    }

    /// Ensures the active explorer tab has data for the selected workspace without tearing down
    /// an already-live diff subscription for the same `(cwd, ignore_whitespace)`.
    pub fn sync_explorer_for_selected(&mut self) {
        self.refresh_explorer_inner(false);
    }

    /// Forces a fresh read of the active explorer tab (Refresh button, whitespace toggle, reconnect).
    pub fn refresh_explorer_for_selected(&mut self) {
        self.refresh_explorer_inner(true);
    }

    /// Requests a directory listing for `dir` in the current workspace, deduplicating in-flight RPCs.
    pub fn request_explorer_dir(&mut self, dir: &str) {
        let Some(cwd) = (!self.explorer.current_cwd.is_empty())
            .then(|| self.explorer.current_cwd.clone())
            .or_else(|| self.selected_directory().map(ToOwned::to_owned))
        else {
            return;
        };
        if self.explorer.current_cwd.is_empty() {
            self.explorer.current_cwd = cwd.clone();
        }
        let key = normalize_explorer_dir_path(dir);
        if self.explorer.file_tree.begin_loading(&key) {
            let path = (!key.is_empty()).then_some(key);
            self.send_cmd(UiCommand::ListFiles { cwd, path });
            self.changes.pane(crate::pane::Pane::Explorer);
        }
    }

    /// Toggles expand/collapse for `dir` in the Files tree, lazy-loading children if uncached.
    pub fn toggle_explorer_tree_dir(&mut self, dir: &str) -> bool {
        let key = normalize_explorer_dir_path(dir);
        let (now_expanded, needs_fetch) = self.explorer.file_tree.toggle_expand(&key);
        if needs_fetch && !self.explorer.current_cwd.is_empty() {
            self.send_cmd(UiCommand::ListFiles {
                cwd: self.explorer.current_cwd.clone(),
                path: (!key.is_empty()).then_some(key),
            });
        } else if now_expanded {
            self.request_git_ignore_for_dir(&key);
        }
        self.changes.pane(crate::pane::Pane::Explorer);
        now_expanded
    }

    /// Expands `dir` in the Files tree, lazy-loading children if uncached.
    pub fn expand_explorer_tree_dir(&mut self, dir: &str) {
        let key = normalize_explorer_dir_path(dir);
        if self.explorer.file_tree.expand(&key) && !self.explorer.current_cwd.is_empty() {
            self.send_cmd(UiCommand::ListFiles {
                cwd: self.explorer.current_cwd.clone(),
                path: (!key.is_empty()).then_some(key),
            });
        } else {
            self.request_git_ignore_for_dir(&key);
        }
        self.changes.pane(crate::pane::Pane::Explorer);
    }

    /// Collapses `dir` in the Files tree.
    pub fn collapse_explorer_tree_dir(&mut self, dir: &str) {
        if self.explorer.file_tree.collapse(dir) {
            self.changes.pane(crate::pane::Pane::Explorer);
        }
    }

    /// Collapses `dir` and all expanded descendants in the Files tree.
    pub fn collapse_explorer_tree_subtree(&mut self, dir: &str) {
        if self.explorer.file_tree.collapse_subtree(dir) {
            self.changes.pane(crate::pane::Pane::Explorer);
        }
    }

    /// Collapses all expanded directories in the Files tree.
    pub fn collapse_all_explorer_tree_dirs(&mut self) {
        if self.explorer.file_tree.collapse_all() {
            self.changes.pane(crate::pane::Pane::Explorer);
        }
    }

    /// Invalidates cached children of `dir` and re-fetches it from the daemon.
    pub fn refresh_explorer_tree_dir(&mut self, dir: &str) {
        self.explorer.invalidate_prefetched_files();
        let key = normalize_explorer_dir_path(dir);
        self.explorer.git_ignore.invalidate_dir(&key);
        if self.explorer.file_tree.invalidate_dir(&key) && !self.explorer.current_cwd.is_empty() {
            self.send_cmd(UiCommand::ListFiles {
                cwd: self.explorer.current_cwd.clone(),
                path: (!key.is_empty()).then_some(key),
            });
        }
        self.changes.pane(crate::pane::Pane::Explorer);
    }

    /// Navigates Folder view to `dir` (`None` or `""` for workspace root), reusing cached entries if present.
    pub fn open_explorer_folder(&mut self, dir: Option<String>) {
        let key = dir
            .as_deref()
            .map(normalize_explorer_dir_path)
            .unwrap_or_default();
        self.explorer.preview_request = None;
        self.explorer.preview_path = None;
        self.explorer.preview_error = None;
        self.explorer.current_path = key.clone();
        if let Some(cached) = self.explorer.file_tree.get_dir(&key).cloned() {
            self.explorer.files = cached.entries;
            self.explorer.file_error = cached.error;
            self.explorer.files_loaded = true;
            self.request_git_ignore_for_dir(&key);
        } else {
            self.explorer.files.clear();
            self.explorer.file_error = None;
            self.explorer.files_loaded = false;
            self.request_explorer_dir(&key);
        }
        self.changes.pane(crate::pane::Pane::Explorer);
    }

    /// Switches between Tree and Folder views in the Files tab, persisting the preference and
    /// preserving cached directory listings.
    pub fn set_explorer_files_view(
        &mut self,
        mode: crate::config::FilesViewMode,
        focus_dir: Option<String>,
    ) {
        let changed_mode = self.config.explorer_files_view != mode;
        if changed_mode {
            self.config.explorer_files_view = mode;
            self.config.save();
        }
        match mode {
            crate::config::FilesViewMode::Folder => {
                let target = focus_dir.or_else(|| {
                    let cur = normalize_explorer_dir_path(&self.explorer.current_path);
                    (!cur.is_empty()).then_some(cur)
                });
                self.open_explorer_folder(target);
            }
            crate::config::FilesViewMode::Tree => {
                self.explorer.preview_request = None;
                self.explorer.preview_path = None;
                self.explorer.preview_error = None;
                let target = focus_dir.unwrap_or_else(|| {
                    normalize_explorer_dir_path(&self.explorer.current_path)
                });
                let to_fetch = self.explorer.file_tree.expand_path_and_ancestors(&target);
                if !self.explorer.current_cwd.is_empty() {
                    let cwd = self.explorer.current_cwd.clone();
                    for dir in to_fetch {
                        self.send_cmd(UiCommand::ListFiles {
                            cwd: cwd.clone(),
                            path: (!dir.is_empty()).then_some(dir),
                        });
                    }
                }
                self.request_git_ignore_for_visible_dirs();
                self.changes.pane(crate::pane::Pane::Explorer);
            }
        }
    }

    /// Switches Changes comparison scope and refreshes the diff subscription.
    pub fn set_diff_scope(&mut self, scope: DiffScope) {
        if self.explorer.diff_scope == scope {
            return;
        }
        // All and Uncommitted can resolve to the same live comparison.
        self.explorer.save_diff_lru(self.config.hide_whitespace, |files| files.clone());
        self.explorer.diff_scope = scope;
        self.sync_explorer_for_selected();
    }

    fn refresh_explorer_inner(&mut self, force: bool) {
        let Some(cwd) = self.selected_directory().map(ToOwned::to_owned) else {
            return;
        };
        let ignore_whitespace = self.config.hide_whitespace;
        let mut released_prev_diff_sub = false;
        if self.explorer.current_cwd != cwd {
            let had_prev_cwd = !self.explorer.current_cwd.is_empty();
            released_prev_diff_sub = self.explorer.diff_subscribed.is_some();
            let previous = &mut self.explorer;
            if had_prev_cwd {
                self.workspace_panels.insert(previous.current_cwd.clone(), WorkspacePanel {
                    tab: previous.active_tab,
                    path: std::mem::take(&mut previous.current_path),
                    preview: previous.preview_path.take(),
                    diff_scope: previous.diff_scope,
                });
            }
            let next_tree_version = self.explorer.file_tree.version.wrapping_add(1);
            let next_ignored_epoch = self.explorer.git_ignore.epoch.wrapping_add(1).max(1);
            let next_ignored_version = self.explorer.git_ignore.version.wrapping_add(1);
            self.explorer.save_diff_lru(ignore_whitespace, std::mem::take);
            self.explorer.save_file_tree_lru();
            let mut lru = std::mem::take(&mut self.explorer.diff_lru);
            let mut file_tree_lru = std::mem::take(&mut self.explorer.file_tree_lru);
            let diff_version = self.explorer.diff_version.wrapping_add(1);
            let diff_epoch = self.explorer.next_diff_epoch();
            let saved = self.workspace_panels.remove(&cwd);
            let next_tab = saved.as_ref().map_or(self.explorer.active_tab, |s| s.tab);
            let next_scope = saved.as_ref().map_or(
                if had_prev_cwd { DiffScope::All } else { self.explorer.diff_scope },
                |s| s.diff_scope,
            );
            let expected_compare = match next_scope {
                DiffScope::Uncommitted => Some(DiffCompare::uncommitted()),
                _ => self.checkout_statuses.get(&cwd).and_then(|st| {
                    DiffCompare::for_scope(next_scope, st.comparison_base_ref.as_deref())
                }),
            };
            let cached = expected_compare.as_ref().and_then(|cmp| {
                lru.iter()
                    .position(|(c, cached_cmp, ws, _)| {
                        c == &cwd && cached_cmp == cmp && *ws == ignore_whitespace
                    })
                    .map(|pos| lru.remove(pos).3)
            });
            let mut next_file_tree = file_tree_lru
                .iter()
                .position(|(c, _)| c == &cwd)
                .map(|pos| file_tree_lru.remove(pos).1)
                .unwrap_or_default();
            next_file_tree.clear_loading();
            next_file_tree.version = next_file_tree.version.max(next_tree_version).wrapping_add(1);
            self.explorer = ExplorerState {
                file_listing_revision: self.explorer.file_listing_revision.wrapping_add(1),
                pending_prefetch: self.explorer.pending_prefetch.take(),
                active_tab: next_tab,
                current_cwd: cwd.clone(),
                file_tree: next_file_tree,
                git_ignore: GitIgnoreCache::with_epoch_and_version(
                    next_ignored_epoch,
                    next_ignored_version,
                ),
                file_tree_lru,
                diff_version,
                diff_epoch,
                diff_scope: next_scope,
                diff_lru: lru,
                ..ExplorerState::default()
            };
            if let Some(saved) = saved {
                self.explorer.current_path = saved.path;
                self.explorer.preview_path = saved.preview;
            }
            let active_folder = normalize_explorer_dir_path(&self.explorer.current_path);
            if let Some(cached_dir) = self.explorer.file_tree.get_dir(&active_folder).cloned() {
                self.explorer.files = cached_dir.entries;
                self.explorer.file_error = cached_dir.error;
                self.explorer.files_loaded = true;
            }
            if let Some(files) = cached {
                self.explorer.diff_compare = expected_compare;
                self.explorer.diff_files = files;
                self.explorer.rebuild_diff_index();
            }
            self.local_diff_pending_file = None;
            if next_tab != ExplorerTab::Changes && released_prev_diff_sub {
                self.send_cmd(UiCommand::ReleaseDiff);
                released_prev_diff_sub = false;
            }
        }
        match self.explorer.active_tab {
            ExplorerTab::Files => {
                if let Some(path) = self.explorer.preview_path.clone()
                    && !explorer::is_raster_image_path(&path)
                {
                    let cwd = cwd.clone();
                    self.request_explorer_preview(cwd, path);
                }
                let active_folder = normalize_explorer_dir_path(&self.explorer.current_path);
                if force {
                    if let Some((_, superseded)) = self.prefetched_files_request.as_mut().filter(|(dir, _)| *dir == cwd) {
                        *superseded = true;
                    }
                    self.explorer.invalidate_prefetched_files();
                    self.explorer.git_ignore.invalidate_all();
                    self.explorer.files_loaded = false;
                    self.explorer.file_error = None;
                    let mut to_fetch = self.explorer.file_tree.invalidate_all_keep_expanded();
                    if self.config.explorer_files_view == crate::config::FilesViewMode::Folder
                        && !active_folder.is_empty()
                        && self.explorer.file_tree.begin_loading(&active_folder)
                    {
                        to_fetch.push(active_folder);
                    }
                    for dir in to_fetch {
                        self.send_cmd(UiCommand::ListFiles {
                            cwd: cwd.clone(),
                            path: (!dir.is_empty()).then_some(dir),
                        });
                    }
                } else {
                    if self.explorer.file_tree.get_dir("").is_none() {
                        self.explorer.files_loaded = false;
                    }
                    let warm_root = self.explorer.file_tree.get_dir("").is_some()
                        && self.explorer.file_tree.prefetched_root_at.is_some_and(|at| {
                            at.elapsed() < Duration::from_secs(15)
                        });
                    if !warm_root
                        && self.explorer.file_tree.begin_loading("")
                        && !self.prefetched_files_request.as_ref().is_some_and(|(dir, superseded)| *dir == cwd && !superseded)
                    {
                        self.send_cmd(UiCommand::ListFiles {
                            cwd: cwd.clone(),
                            path: None,
                        });
                    }
                    if self.config.explorer_files_view == crate::config::FilesViewMode::Folder
                        && !active_folder.is_empty()
                    {
                        if self.explorer.file_tree.get_dir(&active_folder).is_none() {
                            self.explorer.files_loaded = false;
                        }
                        if self.explorer.file_tree.begin_loading(&active_folder) {
                            self.send_cmd(UiCommand::ListFiles {
                                cwd,
                                path: Some(active_folder),
                            });
                        }
                    }
                    self.request_git_ignore_for_visible_dirs();
                }
            }
            ExplorerTab::Changes => {
                let scope = self.explorer.diff_scope;
                let known_status = self.checkout_statuses.get(&cwd);
                if (force || known_status.is_none())
                    && (force || self.checkout_status_requested.insert(cwd.clone()))
                {
                    self.send_cmd(UiCommand::FetchCheckoutStatus { cwd: cwd.clone() });
                }
                let compare = match scope {
                    DiffScope::Uncommitted => Some(DiffCompare::uncommitted()),
                    DiffScope::All | DiffScope::Committed => {
                        let Some(status) = known_status else {
                            // Wait for daemon checkout status so All/Committed diffs against the right base ref.
                            let drop_sub = released_prev_diff_sub
                                || self.explorer.diff_subscribed.take().is_some();
                            if drop_sub {
                                self.send_cmd(UiCommand::ReleaseDiff);
                            }
                            if self.explorer.diff_compare.is_some() {
                                self.explorer.save_diff_lru(ignore_whitespace, std::mem::take);
                                self.explorer.diff_files.clear();
                                self.explorer.diff_index.clear();
                                self.explorer.diff_compare = None;
                                self.explorer.committed_diff_files.clear();
                                self.explorer.diff_resync_pending = false;
                                self.explorer.next_diff_epoch();
                                self.explorer.rebuild_diff_index();
                            }
                            self.explorer.diff_error = None;
                            self.explorer.diff_loaded = false;
                            self.local_diff_pending_file = None;
                            return;
                        };
                        DiffCompare::for_scope(scope, status.comparison_base_ref.as_deref())
                    }
                };
                let Some(compare) = compare else {
                    if released_prev_diff_sub || self.explorer.diff_subscribed.take().is_some() {
                        self.send_cmd(UiCommand::ReleaseDiff);
                    }
                    self.explorer.diff_compare = None;
                    self.explorer.diff_files.clear();
                    self.explorer.committed_diff_files.clear();
                    self.explorer.diff_resync_pending = false;
                    self.explorer.diff_error = None;
                    self.explorer.diff_loaded = true;
                    self.explorer.next_diff_epoch();
                    self.explorer.rebuild_diff_index();
                    self.local_diff_pending_file = None;
                    return;
                };

                let already_live = !force
                    && self.explorer.diff_error.is_none()
                    && self.explorer.diff_subscribed.as_ref().is_some_and(
                        |(sub_cwd, sub_cmp, ws)| {
                            sub_cwd == &cwd && sub_cmp == &compare && *ws == ignore_whitespace
                        },
                    );
                if already_live {
                    return;
                }
                if self.explorer.diff_compare.as_ref() != Some(&compare) {
                    self.explorer.save_diff_lru(ignore_whitespace, std::mem::take);
                    self.explorer.diff_files.clear();
                    self.explorer.diff_index.clear();
                    self.explorer.diff_error = None;
                    self.explorer.rebuild_diff_index();
                }
                if !force
                    && self.explorer.diff_files.is_empty()
                    && let Some(files) =
                        self.explorer.take_diff_lru(&cwd, &compare, ignore_whitespace)
                {
                    self.explorer.diff_files = files;
                    self.explorer.rebuild_diff_index();
                }
                let epoch = self.explorer.next_diff_epoch();
                self.explorer.daemon_diff_answered = false;
                self.explorer.committed_diff_files.clear();
                self.explorer.diff_resync_pending = false;
                self.explorer.diff_compare = Some(compare.clone());
                self.explorer.diff_subscribed =
                    Some((cwd.clone(), compare.clone(), ignore_whitespace));
                if force || self.explorer.diff_files.is_empty() {
                    self.explorer.diff_loaded = false;
                }
                self.local_diff_pending_file = None;
                self.send_cmd(UiCommand::FetchDiff {
                    cwd: cwd.clone(),
                    compare: compare.clone(),
                    ignore_whitespace,
                    force,
                    epoch,
                });
                if self.explorer.diff_files.is_empty()
                    && crate::local_diff::is_local_daemon(&self.daemon_url)
                    && std::path::Path::new(&cwd).is_dir()
                {
                    self.local_diff
                        .get_or_insert_with(crate::local_diff::LocalDiffWorker::new)
                        .request_list(epoch, cwd, compare, ignore_whitespace, None);
                }
            }
            ExplorerTab::Tasks => {
                if let Some((parent_id, sub_id)) = self.viewing_provider_subagent.clone() {
                    if force
                        || self
                            .provider_subagent_timelines
                            .get(&(parent_id.clone(), sub_id.clone()))
                            .is_none_or(|tl| !tl.loaded && !tl.fetching)
                    {
                        self.fetch_provider_subagent_timeline(&parent_id, &sub_id);
                    }
                } else if let Some(agent_id) = self.selected_agent_id.clone() {
                    if force
                        || self
                            .timelines
                            .get(&agent_id)
                            .is_none_or(|tl| !tl.loaded && !tl.fetching)
                    {
                        self.fetch_timeline(&agent_id);
                    }
                    if force
                        && self.features().agent_background_work
                        && self
                            .agents
                            .get(&agent_id)
                            .is_some_and(|a| a.snapshot.background_tasks() > 0)
                    {
                        self.list_background_work(&agent_id);
                    }
                }
                self.changes.pane(crate::pane::Pane::Explorer);
            }
            ExplorerTab::Subagents => {
                if let Some(agent_id) = self.selected_agent_id.clone() {
                    if force {
                        self.provider_subagent_listed.remove(&agent_id);
                    }
                    self.ensure_provider_subagents_listed(&agent_id);
                }
            }
            ExplorerTab::Board => self.board.refresh |= force,
            ExplorerTab::Cua => {
                if force {
                    self.cua.refresh = true;
                    if self.cua_available() {
                        let cmd = self.cua.control("refresh_diagnostics");
                        self.send_cmd(cmd);
                    }
                }
            }
            ExplorerTab::Processes => {
                if force {
                    if self.sees_processes() {
                        self.processes.request_refresh();
                    } else if self.is_remote_resources() {
                        self.remote_resources.last_requested = None;
                    }
                }
            }
            // [`Self::poll_worktrees`] reads them.
            ExplorerTab::Disk | ExplorerTab::Sortie => {}
            ExplorerTab::Memory => {
                if force || !self.manager.memory.loaded {
                    self.refresh_manager_memories();
                }
            }
        }
    }

    /// Runs a local `git diff` for a single `LOADING` file when connected to a local daemon, so
    /// that a clicked file shows in a few milliseconds, without waiting for the daemon to stream
    /// every other file.
    pub fn request_local_file_diff(
        &mut self,
        ctx: &egui::Context,
        path: &str,
        old_path: Option<&str>,
        is_new: bool,
    ) {
        if !crate::local_diff::is_local_daemon(&self.daemon_url) {
            return;
        }
        let cwd = self.explorer.current_cwd.as_str();
        if cwd.is_empty() || !std::path::Path::new(cwd).is_dir() {
            return;
        }
        let Some(compare) = self.explorer.diff_compare.clone() else {
            return;
        };
        let epoch = self.explorer.diff_epoch;
        if self
            .local_diff_pending_file
            .as_ref()
            .is_some_and(|(e, c, p)| *e == epoch && c == cwd && p == path)
        {
            return;
        }
        self.local_diff_pending_file = Some((epoch, cwd.to_owned(), path.to_owned()));
        let ignore_whitespace = self.config.hide_whitespace;
        self.local_diff
            .get_or_insert_with(crate::local_diff::LocalDiffWorker::new)
            .request_file(
                epoch,
                cwd.to_owned(),
                compare,
                path.to_owned(),
                old_path.map(ToOwned::to_owned),
                is_new,
                ignore_whitespace,
                Some(ctx),
            );
    }

    /// Applies completed background local-diff results when still relevant and not superseded by
    /// the daemon.
    pub(super) fn poll_local_diff_events(&mut self, ctx: &egui::Context) -> bool {
        let Some(worker) = self.local_diff.as_ref() else {
            return false;
        };
        worker.bind_ctx(ctx);
        let mut changed = false;
        while let Some(res) = worker.try_recv() {
            match res {
                crate::local_diff::LocalDiffResult::Listed {
                    epoch,
                    cwd,
                    compare,
                    ignore_whitespace,
                    files,
                } => {
                    if epoch != self.explorer.diff_epoch
                        || self.explorer.current_cwd != cwd
                        || self.explorer.diff_compare.as_ref() != Some(&compare)
                        || ignore_whitespace != self.config.hide_whitespace
                        || self.explorer.daemon_diff_answered
                        || !self.explorer.diff_files.is_empty()
                    {
                        continue;
                    }
                    with_explorer_state(explorer::view_id(), |view| {
                        view.replace_files(&self.explorer.diff_files, &files);
                    });
                    if files.is_empty() {
                        self.explorer.diff_loaded = true;
                    }
                    self.explorer.diff_files = files;
                    self.explorer.rebuild_diff_index();
                    changed = true;
                }
                crate::local_diff::LocalDiffResult::SingleFile {
                    epoch,
                    cwd,
                    compare,
                    path,
                    hunks,
                    is_binary,
                    too_large,
                } => {
                    if epoch != self.explorer.diff_epoch
                        || self.explorer.current_cwd != cwd
                        || self.explorer.diff_compare.as_ref() != Some(&compare)
                    {
                        continue;
                    }
                    if let Some(&idx) = self.explorer.diff_index.get(&path)
                        && let Some(file) = self.explorer.diff_files.get_mut(idx)
                    {
                        let needs_rescue = file.status.is_none()
                            && !file.is_binary
                            && file.hunks.is_empty()
                            && (file.additions > 0 || file.deletions > 0);
                        if !file.is_loading() && !needs_rescue {
                            continue;
                        }
                        if is_binary {
                            file.is_binary = true;
                            file.status = Some("binary".to_owned());
                        } else if too_large {
                            file.status = Some("too_large".to_owned());
                        } else if !hunks.is_empty() || (file.additions == 0 && file.deletions == 0)
                        {
                            file.hunks = hunks;
                            file.status = None;
                        } else {
                            continue;
                        }
                        if self.explorer.diff_loaded && self.explorer.diff_error.is_none() {
                            self.explorer
                                .committed_diff_files
                                .insert(file.path.clone(), file.clone());
                        }
                        self.explorer.diff_version = self.explorer.diff_version.wrapping_add(1);
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    /// Requests off-UI-thread `.gitignore` resolution for a cached local directory listing.
    pub(crate) fn request_git_ignore_for_dir(&mut self, dir: &str) {
        if !crate::local_diff::is_local_daemon(&self.daemon_url)
            || self.explorer.current_cwd.is_empty()
        {
            return;
        }
        let key = normalize_explorer_dir_path(dir);
        if self.explorer.git_ignore.is_ancestor_ignored(&key) {
            return;
        }
        let Some(cached_dir) = self.explorer.file_tree.get_dir(&key) else {
            return;
        };
        if cached_dir.error.is_some() || cached_dir.entries.is_empty() {
            return;
        }
        let entries_key = cached_dir.entries_key;
        if self.explorer.git_ignore.is_fresh(&key, entries_key)
            || self.explorer.git_ignore.is_pending(&key, entries_key)
        {
            return;
        }
        let paths: Vec<String> = cached_dir
            .entries
            .iter()
            .map(|e| e.path.clone())
            .collect();
        let epoch = if self.explorer.git_ignore.epoch == 0 {
            self.explorer.git_ignore.next_epoch()
        } else {
            self.explorer.git_ignore.epoch
        };
        self.explorer.git_ignore.mark_pending(&key, entries_key);
        let cwd = self.explorer.current_cwd.clone();
        self.git_ignore
            .get_or_insert_with(crate::local_diff::GitIgnoreWorker::new)
            .request_dir(epoch, cwd, key, entries_key, paths, None);
    }

    /// Queues `.gitignore` checks for the currently visible cached directories in Files view.
    pub(super) fn request_git_ignore_for_visible_dirs(&mut self) {
        if !crate::local_diff::is_local_daemon(&self.daemon_url)
            || self.explorer.current_cwd.is_empty()
        {
            return;
        }
        match self.config.explorer_files_view {
            crate::config::FilesViewMode::Tree => {
                self.request_git_ignore_for_dir("");
                let expanded: Vec<String> = self
                    .explorer
                    .file_tree
                    .expanded
                    .iter()
                    .take(MAX_REFRESH_EXPANDED_DIRS)
                    .cloned()
                    .collect();
                for dir in expanded {
                    self.request_git_ignore_for_dir(&dir);
                }
            }
            crate::config::FilesViewMode::Folder => {
                let active = normalize_explorer_dir_path(&self.explorer.current_path);
                self.request_git_ignore_for_dir(&active);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn has_git_ignore_worker(&self) -> bool {
        self.git_ignore.is_some()
    }

    /// Applies completed background `.gitignore` results for the active workspace and returns
    /// whether the Explorer pane should repaint.
    pub(crate) fn poll_git_ignore_events(&mut self, ctx: &egui::Context) -> bool {
        let Some(worker) = self.git_ignore.as_ref() else {
            return false;
        };
        worker.bind_ctx(ctx);
        let mut changed = false;
        while let Some(res) = worker.try_recv() {
            self.explorer
                .git_ignore
                .clear_pending(&res.dir, res.epoch, res.entries_key);
            if res.epoch != self.explorer.git_ignore.epoch
                || res.cwd != self.explorer.current_cwd
            {
                continue;
            }
            if !self
                .explorer
                .file_tree
                .get_dir(&res.dir)
                .is_some_and(|d| d.entries_key == res.entries_key)
            {
                continue;
            }
            if self
                .explorer
                .git_ignore
                .apply_dir(&res.dir, res.entries_key, res.ignored)
            {
                changed = true;
            }
        }
        if changed {
            ctx.request_repaint();
        }
        changed
    }
}
