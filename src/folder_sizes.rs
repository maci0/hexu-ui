//! How much disk space folders take, measured in parallel on background threads while something
//! shows it. Includes linked git worktrees outside the main checkout. Results persist across
//! restarts.

use crate::perf;
use crate::session::{recall, remember};
use crate::sidebar_tree::{OWN_HOST_SCOPE, project_location};
use crate::state::AgentEntry;
use crossbeam_channel::{Receiver, Sender};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use crate::time::Instant;

const KEY: &str = "folder-sizes";
/// A size is measured again after this long, or after [`REST`] times what measuring it took.
const MAX_AGE_SECS: i64 = 15 * 60;
const REST: i64 = 60;

/// Map local workspace folders to agents. Exclude the home directory and its ancestors to avoid unrelated
/// files.
pub fn workspace_folders(agents: &HashMap<String, AgentEntry>) -> BTreeMap<String, Vec<&AgentEntry>> {
    let home = std::env::home_dir().unwrap_or_default();
    let mut folders: BTreeMap<String, Vec<&AgentEntry>> = BTreeMap::new();
    for agent in agents.values() {
        let (scope, folder) = project_location(agent);
        if scope == OWN_HOST_SCOPE && !folder.is_empty() && !home.starts_with(&folder) {
            folders.entry(folder).or_default().push(agent);
        }
    }
    folders
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderSize {
    /// The folder and everything in it (including linked git worktrees), in bytes on the disk.
    Known(u64),
    Pending,
    /// It is gone or cannot be read.
    Missing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Measured {
    pub bytes: u64,
    /// Unix seconds.
    pub at: i64,
    pub took_secs: i64,
}

impl Measured {
    pub const fn is_due(self, now: i64) -> bool {
        let rest = self.took_secs.saturating_mul(REST);
        now - self.at > if rest > MAX_AGE_SECS { rest } else { MAX_AGE_SECS }
    }
}

struct Run {
    results: Receiver<(String, Option<Measured>)>,
    stop: Arc<AtomicBool>,
    left: usize,
}

#[derive(Default)]
pub struct FolderSizes {
    known: Option<HashMap<String, Measured>>,
    /// Unreadable folders this session.
    missing: HashSet<String>,
    run: Option<Run>,
}

impl FolderSizes {
    pub fn get(&self, folder: &str) -> FolderSize {
        match self.known.as_ref().and_then(|known| known.get(folder)) {
            Some(measured) => FolderSize::Known(measured.bytes),
            None if self.missing.contains(folder) => FolderSize::Missing,
            None => FolderSize::Pending,
        }
    }

    /// Folders left to measure in this scan.
    pub fn left(&self) -> usize {
        self.run.as_ref().map_or(0, |run| run.left)
    }

    /// Takes finished sizes, and measures the folders of `agents` whose size is not known or old.
    /// Call it on every frame that shows sizes, and [`Self::stop`] on others.
    pub fn update(&mut self, agents: &HashMap<String, AgentEntry>, ctx: &egui::Context) {
        let known = self.known.get_or_insert_with(|| recall(KEY).unwrap_or_default());
        if let Some(run) = &mut self.run {
            let mut news = false;
            for (folder, measured) in run.results.try_iter() {
                news = true;
                run.left = run.left.saturating_sub(1);
                match measured {
                    Some(measured) => {
                        known.insert(folder, measured);
                    }
                    None => {
                        known.remove(&folder);
                        self.missing.insert(folder);
                    }
                }
            }
            if news {
                remember(KEY, &*known);
            }
            if run.left > 0 {
                return;
            }
            self.run = None;
        }
        let now = jiff::Timestamp::now().as_second();
        let wanted = workspace_folders(agents);
        if !wanted.is_empty() && known.keys().any(|folder| !wanted.contains_key(folder)) {
            known.retain(|folder, _| wanted.contains_key(folder));
            remember(KEY, &*known);
        }
        let mut due: Vec<String> = wanted
            .into_keys()
            .filter(|f| !self.missing.contains(f) && known.get(f).is_none_or(|m| m.is_due(now)))
            .collect();
        if due.is_empty() {
            return;
        }
        // Inner folders first, so that the outer ones can add them up.
        due.sort_by_key(|folder| std::cmp::Reverse(folder.matches('/').count()));
        let fresh = known
            .iter()
            .filter(|(_, m)| !m.is_due(now))
            .map(|(folder, m)| (folder.clone(), m.bytes))
            .collect();
        let (tx, results) = crossbeam_channel::unbounded();
        let stop = Arc::new(AtomicBool::new(false));
        let run = Run { results, stop: Arc::clone(&stop), left: due.len() };
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("hexu-folder-sizes".into())
            .spawn(move || measure_all(due, fresh, &tx, &stop, &ctx));
        match spawned {
            Ok(_) => self.run = Some(run),
            Err(error) => log::warn!("cannot measure folders: {error}"),
        }
    }

    /// Ends a run. The folder it was at is measured from the start next time.
    pub fn stop(&mut self) {
        if let Some(run) = self.run.take() {
            run.stop.store(true, Ordering::Relaxed);
        }
    }

    #[cfg(test)]
    pub fn set(&mut self, sizes: &[(&str, u64)]) {
        let measured = |bytes| Measured { bytes, at: i64::MAX, took_secs: 0 };
        self.known = Some(sizes.iter().map(|(f, bytes)| ((*f).to_owned(), measured(*bytes))).collect());
    }
}

fn measure_all(
    folders: Vec<String>,
    mut done: HashMap<String, u64>,
    results: &Sender<(String, Option<Measured>)>,
    stop: &AtomicBool,
    ctx: &egui::Context,
) {
    perf::lower_worker_thread_priority();
    for folder in folders {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let began = Instant::now();
        let bytes = folder_size_with_stop(Path::new(&folder), &done, stop);
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let measured = bytes.map(|bytes| {
            done.insert(folder.clone(), bytes);
            Measured {
                bytes,
                at: jiff::Timestamp::now().as_second(),
                took_secs: i64::try_from(began.elapsed().as_secs()).unwrap_or(i64::MAX),
            }
        });
        if results.send((folder, measured)).is_err() {
            return;
        }
        ctx.request_repaint();
    }
}

/// Discovers linked git worktree directories belonging to `root` without spawning `git`.
/// Reads `<root>/.git/worktrees/*/gitdir` (standard checkout) or `<root>/worktrees/*/gitdir`
/// (bare repo), skips missing or nested-inside-`root` worktrees, and deduplicates overlapping
/// paths.
pub(crate) fn linked_git_worktrees(root: &Path) -> Vec<PathBuf> {
    let worktrees_dir = {
        let dot_git_wt = root.join(".git").join("worktrees");
        if dot_git_wt.is_dir() {
            dot_git_wt
        } else if root.join("HEAD").is_file() && root.join("worktrees").is_dir() {
            root.join("worktrees")
        } else {
            return Vec::new();
        }
    };

    let Ok(entries) = std::fs::read_dir(&worktrees_dir) else {
        return Vec::new();
    };

    let canon_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut candidates: Vec<PathBuf> = Vec::new();

    for entry in entries.flatten() {
        let entry_path = entry.path();
        let gitdir_file = entry_path.join("gitdir");
        let Ok(raw) = std::fs::read_to_string(&gitdir_file) else {
            continue;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let gitdir_path = Path::new(trimmed);
        let resolved = if gitdir_path.is_absolute() {
            gitdir_path.to_path_buf()
        } else {
            entry_path.join(gitdir_path)
        };
        let Some(wt_dir) = resolved.parent() else {
            continue;
        };
        let Ok(canon_wt) = std::fs::canonicalize(wt_dir) else {
            continue;
        };
        if !canon_wt.is_dir() || canon_wt.starts_with(&canon_root) {
            continue;
        }
        candidates.push(canon_wt);
    }

    // Sort shortest-first and drop duplicates or worktrees nested inside another worktree.
    candidates.sort_by(|a, b| a.as_os_str().len().cmp(&b.as_os_str().len()).then_with(|| a.cmp(b)));
    let mut unique: Vec<PathBuf> = Vec::with_capacity(candidates.len());
    for cand in candidates {
        if !unique.iter().any(|existing| cand.starts_with(existing)) {
            unique.push(cand);
        }
    }
    unique
}

/// Measure `root` and external Git worktrees in parallel, counting hard links once across roots. Return
/// `None` if `root` is not a readable directory or `stop` fires.
#[cfg(target_os = "linux")]
pub(crate) fn folder_size_with_stop(
    root: &Path,
    done: &HashMap<String, u64>,
    stop: &AtomicBool,
) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::MetadataExt as _;
    use std::sync::{Condvar, Mutex};

    if stop.load(Ordering::Relaxed) {
        return None;
    }

    let top = std::fs::symlink_metadata(root).ok().filter(std::fs::Metadata::is_dir)?;
    let mut total_bytes: u64 = top.blocks() * 512;

    struct DirJob {
        path: Vec<u8>,
        dev: u64,
        has_done: bool,
    }

    let has_done_under = |prefix: &[u8]| -> bool {
        if done.is_empty() {
            return false;
        }
        let Ok(prefix_str) = std::str::from_utf8(prefix) else {
            return false;
        };
        let trimmed = prefix_str.trim_end_matches('/');
        done.keys().any(|k| {
            k.len() > trimmed.len()
                && k.starts_with(trimmed)
                && k.as_bytes().get(trimmed.len()) == Some(&b'/')
        })
    };

    let mut initial_jobs: Vec<DirJob> = Vec::new();
    let root_bytes = root.as_os_str().as_bytes().to_vec();
    initial_jobs.push(DirJob {
        has_done: has_done_under(&root_bytes),
        path: root_bytes,
        dev: top.dev(),
    });

    for wt in linked_git_worktrees(root) {
        if let Some(wt_str) = wt.to_str()
            && let Some(&cached) = done.get(wt_str)
        {
            total_bytes += cached;
            continue;
        }
        if let Ok(meta) = std::fs::symlink_metadata(&wt)
            && meta.is_dir()
        {
            total_bytes += meta.blocks() * 512;
            let wt_bytes = wt.as_os_str().as_bytes().to_vec();
            initial_jobs.push(DirJob {
                has_done: has_done_under(&wt_bytes),
                path: wt_bytes,
                dev: meta.dev(),
            });
        }
    }

    struct Queue {
        jobs: Vec<DirJob>,
        active: usize,
    }

    let workers = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(4)
        .clamp(4, 16);

    let initial_len = initial_jobs.len();
    let queue = Mutex::new(Queue {
        jobs: initial_jobs,
        active: 0,
    });
    let queued_count = std::sync::atomic::AtomicUsize::new(initial_len);
    let cv = Condvar::new();

    // Per-worker result: (bytes of single-link entries, hardlinked (dev, ino, bytes))
    let worker_results = Mutex::new((0u64, Vec::<(u64, u64, u64)>::new()));

    // Linux `linux_dirent64` layout from kernel UAPI: d_ino (8) + d_off (8) + d_reclen (2) + d_type (1) = 19 bytes.
    #[repr(C, packed)]
    struct LinuxDirent64Header {
        d_ino: u64,
        d_off: i64,
        d_reclen: u16,
        d_type: u8,
    }
    const DIRENT_NAME_OFFSET: usize = 19;
    const _: () = assert!(std::mem::size_of::<LinuxDirent64Header>() == DIRENT_NAME_OFFSET);
    const MAX_LOCAL_DEPTH: usize = 32;
    const SPILL_THRESHOLD: usize = 64;

    #[inline]
    fn make_dev(major: u32, minor: u32) -> u64 {
        libc::makedev(major, minor) as u64
    }

    fn walk_dir_fd(
        fd: libc::c_int,
        path: &mut Vec<u8>,
        root_dev: u64,
        has_done: bool,
        depth: usize,
        done: &HashMap<String, u64>,
        stop: &AtomicBool,
        queue: &Mutex<Queue>,
        queued_count: &std::sync::atomic::AtomicUsize,
        cv: &Condvar,
        dents_buf: &mut [u8],
        local_bytes: &mut u64,
        hardlinks: &mut Vec<(u64, u64, u64)>,
    ) {
        if stop.load(Ordering::Relaxed) {
            return;
        }

        let mut child_names: Vec<Vec<u8>> = Vec::new();
        let mut stx: libc::statx = unsafe { std::mem::zeroed() };
        let mask = libc::STATX_TYPE | libc::STATX_INO | libc::STATX_NLINK | libc::STATX_BLOCKS;
        let flags = libc::AT_SYMLINK_NOFOLLOW | libc::AT_STATX_DONT_SYNC;

        loop {
            // SAFETY: `fd` is a valid open directory fd and `dents_buf` is writable.
            let nread = unsafe {
                libc::syscall(
                    libc::SYS_getdents64,
                    fd,
                    dents_buf.as_mut_ptr(),
                    dents_buf.len(),
                )
            };
            if nread <= 0 {
                break;
            }
            let nread = nread as usize;
            let mut pos = 0usize;
            while pos + DIRENT_NAME_OFFSET <= nread {
                // SAFETY: `pos` is aligned by kernel `d_reclen` and within `nread`.
                let header = unsafe {
                    std::ptr::read_unaligned(
                        dents_buf.as_ptr().add(pos) as *const LinuxDirent64Header
                    )
                };
                let reclen = header.d_reclen as usize;
                if reclen == 0 || pos + reclen > nread {
                    break;
                }
                let name_ptr = unsafe { dents_buf.as_ptr().add(pos + DIRENT_NAME_OFFSET) };
                let max_name = reclen - DIRENT_NAME_OFFSET;
                let name_slice = unsafe { std::slice::from_raw_parts(name_ptr, max_name) };
                let name_len = name_slice
                    .iter()
                    .position(|&b| b == 0)
                    .unwrap_or(max_name);
                let name = &name_slice[..name_len];
                pos += reclen;

                if name == b"." || name == b".." || name.is_empty() {
                    continue;
                }

                // SAFETY: `name_ptr` is NUL-terminated inside `dents_buf`.
                let rc = unsafe {
                    libc::statx(fd, name_ptr as *const libc::c_char, flags, mask, &mut stx)
                };
                if rc != 0 {
                    continue;
                }

                let file_type = (stx.stx_mode as libc::mode_t) & libc::S_IFMT;
                let entry_bytes = stx.stx_blocks * 512;

                if file_type == libc::S_IFDIR {
                    let dev = make_dev(stx.stx_dev_major, stx.stx_dev_minor);
                    if dev != root_dev {
                        continue;
                    }
                    if has_done {
                        let prev_len = path.len();
                        if !path.ends_with(b"/") {
                            path.push(b'/');
                        }
                        path.extend_from_slice(name);
                        let cached = std::str::from_utf8(path)
                            .ok()
                            .and_then(|s| done.get(s))
                            .copied();
                        path.truncate(prev_len);
                        if let Some(size) = cached {
                            *local_bytes += size;
                            continue;
                        }
                    }
                    *local_bytes += entry_bytes;
                    // Copy just the directory name (dirs are ~10-20x rarer than files).
                    let mut cname = Vec::with_capacity(name_len + 1);
                    cname.extend_from_slice(name);
                    cname.push(0);
                    child_names.push(cname);
                } else if stx.stx_nlink > 1 {
                    let dev = make_dev(stx.stx_dev_major, stx.stx_dev_minor);
                    hardlinks.push((dev, stx.stx_ino, entry_bytes));
                } else {
                    *local_bytes += entry_bytes;
                }
            }
        }

        if child_names.is_empty() || stop.load(Ordering::Relaxed) {
            return;
        }

        // Spill sibling subdirectories to the shared work queue when workers can steal them,
        // or when local recursion depth reaches `MAX_LOCAL_DEPTH` (keeps open FDs bounded).
        let should_spill = depth >= MAX_LOCAL_DEPTH
            || (child_names.len() > 1
                && queued_count.load(Ordering::Relaxed) < SPILL_THRESHOLD);

        if should_spill {
            let keep_local = if depth < MAX_LOCAL_DEPTH {
                child_names.pop()
            } else {
                None
            };
            if !child_names.is_empty() {
                let mut pushed = Vec::with_capacity(child_names.len());
                for cname in child_names {
                    let name = &cname[..cname.len() - 1];
                    let mut child_path = Vec::with_capacity(path.len() + 1 + name.len());
                    child_path.extend_from_slice(path);
                    if !child_path.ends_with(b"/") {
                        child_path.push(b'/');
                    }
                    child_path.extend_from_slice(name);
                    pushed.push(DirJob {
                        path: child_path,
                        dev: root_dev,
                        has_done,
                    });
                }
                let added = pushed.len();
                let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
                q.jobs.extend(pushed);
                queued_count.fetch_add(added, Ordering::Relaxed);
                cv.notify_all();
            }
            if let Some(cname) = keep_local {
                descend_local(
                    fd,
                    &cname,
                    path,
                    root_dev,
                    has_done,
                    depth,
                    done,
                    stop,
                    queue,
                    queued_count,
                    cv,
                    dents_buf,
                    local_bytes,
                    hardlinks,
                );
            }
        } else {
            for cname in child_names {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                descend_local(
                    fd,
                    &cname,
                    path,
                    root_dev,
                    has_done,
                    depth,
                    done,
                    stop,
                    queue,
                    queued_count,
                    cv,
                    dents_buf,
                    local_bytes,
                    hardlinks,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn descend_local(
        parent_fd: libc::c_int,
        cname: &[u8],
        path: &mut Vec<u8>,
        root_dev: u64,
        has_done: bool,
        depth: usize,
        done: &HashMap<String, u64>,
        stop: &AtomicBool,
        queue: &Mutex<Queue>,
        queued_count: &std::sync::atomic::AtomicUsize,
        cv: &Condvar,
        dents_buf: &mut [u8],
        local_bytes: &mut u64,
        hardlinks: &mut Vec<(u64, u64, u64)>,
    ) {
        // SAFETY: `cname` is NUL-terminated.
        let child_fd = unsafe {
            libc::openat(
                parent_fd,
                cname.as_ptr() as *const libc::c_char,
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if child_fd < 0 {
            return;
        }
        let prev_len = path.len();
        if !path.ends_with(b"/") {
            path.push(b'/');
        }
        path.extend_from_slice(&cname[..cname.len() - 1]);
        walk_dir_fd(
            child_fd,
            path,
            root_dev,
            has_done,
            depth + 1,
            done,
            stop,
            queue,
            queued_count,
            cv,
            dents_buf,
            local_bytes,
            hardlinks,
        );
        path.truncate(prev_len);
        // SAFETY: `child_fd` was opened above and is not used again.
        unsafe {
            libc::close(child_fd);
        }
    }

    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                perf::lower_worker_thread_priority();
                let mut dents_buf = vec![0u8; 64 * 1024];
                let mut local_bytes: u64 = 0;
                let mut hardlinks: Vec<(u64, u64, u64)> = Vec::new();

                loop {
                    let mut job = {
                        let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if stop.load(Ordering::Relaxed) {
                                cv.notify_all();
                                return;
                            }
                            if let Some(j) = q.jobs.pop() {
                                queued_count.fetch_sub(1, Ordering::Relaxed);
                                q.active += 1;
                                break j;
                            }
                            if q.active == 0 {
                                cv.notify_all();
                                break_done(&worker_results, local_bytes, hardlinks);
                                return;
                            }
                            q = cv.wait(q).unwrap_or_else(|e| e.into_inner());
                        }
                    };

                    if let Ok(cpath) = CString::new(job.path.as_slice()) {
                        // SAFETY: `cpath` is a valid NUL-terminated path.
                        let fd = unsafe {
                            libc::open(
                                cpath.as_ptr(),
                                libc::O_RDONLY
                                    | libc::O_DIRECTORY
                                    | libc::O_NOFOLLOW
                                    | libc::O_CLOEXEC,
                            )
                        };
                        if fd >= 0 {
                            walk_dir_fd(
                                fd,
                                &mut job.path,
                                job.dev,
                                job.has_done,
                                0,
                                done,
                                stop,
                                &queue,
                                &queued_count,
                                &cv,
                                &mut dents_buf,
                                &mut local_bytes,
                                &mut hardlinks,
                            );
                            // SAFETY: `fd` was opened above and is not used again.
                            unsafe {
                                libc::close(fd);
                            }
                        }
                    }

                    let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
                    q.active -= 1;
                    if q.jobs.is_empty() && q.active == 0 {
                        cv.notify_all();
                    }
                }
            });
        }
    });

    fn break_done(
        worker_results: &Mutex<(u64, Vec<(u64, u64, u64)>)>,
        local_bytes: u64,
        mut hardlinks: Vec<(u64, u64, u64)>,
    ) {
        let mut guard = worker_results.lock().unwrap_or_else(|e| e.into_inner());
        guard.0 += local_bytes;
        guard.1.append(&mut hardlinks);
    }

    if stop.load(Ordering::Relaxed) {
        return None;
    }

    let (sum_bytes, all_hardlinks) = worker_results
        .into_inner()
        .unwrap_or_else(|e| e.into_inner());
    total_bytes += sum_bytes;

    if !all_hardlinks.is_empty() {
        let mut seen: HashSet<(u64, u64)> = HashSet::with_capacity(all_hardlinks.len());
        for (dev, ino, bytes) in all_hardlinks {
            if seen.insert((dev, ino)) {
                total_bytes += bytes;
            }
        }
    }

    Some(total_bytes)
}

#[cfg(all(unix, not(target_os = "linux")))]
pub(crate) fn folder_size_with_stop(
    root: &Path,
    done: &HashMap<String, u64>,
    stop: &AtomicBool,
) -> Option<u64> {
    use std::os::unix::fs::MetadataExt as _;

    if stop.load(Ordering::Relaxed) {
        return None;
    }
    let top = std::fs::symlink_metadata(root).ok().filter(std::fs::Metadata::is_dir)?;
    let mut bytes = top.blocks() * 512;
    let mut linked: HashSet<(u64, u64)> = HashSet::new();
    let mut folders: Vec<(PathBuf, u64)> = vec![(root.to_owned(), top.dev())];

    for wt in linked_git_worktrees(root) {
        if let Some(wt_str) = wt.to_str()
            && let Some(&cached) = done.get(wt_str)
        {
            bytes += cached;
            continue;
        }
        if let Ok(meta) = std::fs::symlink_metadata(&wt)
            && meta.is_dir()
        {
            bytes += meta.blocks() * 512;
            folders.push((wt, meta.dev()));
        }
    }

    while let Some((folder, root_dev)) = folders.pop() {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                if meta.dev() != root_dev {
                    continue;
                }
                let path = entry.path();
                if let Some(size) = path.to_str().and_then(|path| done.get(path)) {
                    bytes += size;
                    continue;
                }
                folders.push((path, root_dev));
            } else if meta.nlink() > 1 && !linked.insert((meta.dev(), meta.ino())) {
                continue;
            }
            bytes += meta.blocks() * 512;
        }
    }
    Some(bytes)
}

#[cfg(not(unix))]
pub(crate) fn folder_size_with_stop(
    folder: &Path,
    done: &HashMap<String, u64>,
    stop: &AtomicBool,
) -> Option<u64> {
    #[cfg(windows)]
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

    let is_reparse = |meta: &std::fs::Metadata| -> bool {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt as _;
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        }
        #[cfg(not(windows))]
        {
            meta.file_type().is_symlink()
        }
    };

    let root = std::fs::symlink_metadata(folder).ok()?;
    if is_reparse(&root) {
        return Some(root.len());
    }
    let mut bytes = 0u64;
    let mut folders = vec![folder.to_path_buf()];
    while let Some(dir) = folders.pop() {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if is_reparse(&meta) {
                continue;
            }
            if meta.is_dir() {
                if let Some(size) = path.to_str().and_then(|p| done.get(p)) {
                    bytes = bytes.saturating_add(*size);
                    continue;
                }
                folders.push(path);
            } else {
                bytes = bytes.saturating_add(meta.len());
            }
        }
    }
    Some(bytes)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt as _;

    #[test]
    fn a_folder_counts_each_file_once_and_follows_no_link() {
        let root = std::env::temp_dir().join(format!("hexu-folder-size-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let inner = root.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(root.join("a"), vec![1; 100_000]).unwrap();
        std::fs::write(inner.join("b"), vec![1; 50_000]).unwrap();
        std::fs::hard_link(root.join("a"), inner.join("again")).unwrap();
        std::os::unix::fs::symlink("/usr", root.join("link")).unwrap();
        let on_disk = |path: &Path| std::fs::symlink_metadata(path).unwrap().blocks() * 512;
        let own: u64 = [&root, &root.join("a"), &root.join("link")]
            .into_iter()
            .map(|p| on_disk(p))
            .sum();
        let below: u64 = [&inner, &inner.join("b")]
            .into_iter()
            .map(|p| on_disk(p))
            .sum();

        let none = HashMap::new();
        let go = AtomicBool::new(false);
        let halt = AtomicBool::new(true);
        assert_eq!(folder_size_with_stop(&root, &none, &go), Some(own + below));
        let done = HashMap::from([(inner.to_str().unwrap().to_owned(), 7)]);
        assert_eq!(folder_size_with_stop(&root, &done, &go), Some(own + 7));
        assert_eq!(folder_size_with_stop(&root, &none, &halt), None);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(folder_size_with_stop(&root, &none, &go), None);
    }

    #[test]
    fn linked_git_worktrees_are_included_without_double_counting() {
        let base =
            std::env::temp_dir().join(format!("hexu-folder-wt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let main_repo = base.join("main-repo");
        let ext_wt = base.join("external-wt");
        let nested_wt = main_repo.join(".nested-wt");

        std::fs::create_dir_all(main_repo.join(".git/worktrees/ext")).unwrap();
        std::fs::create_dir_all(main_repo.join(".git/worktrees/nested")).unwrap();
        std::fs::create_dir_all(main_repo.join(".git/worktrees/stale")).unwrap();
        std::fs::create_dir_all(&ext_wt).unwrap();
        std::fs::create_dir_all(&nested_wt).unwrap();

        std::fs::write(main_repo.join("main.bin"), vec![7u8; 64_000]).unwrap();
        std::fs::write(ext_wt.join("wt.bin"), vec![9u8; 48_000]).unwrap();
        // Hardlink from main into external worktree must be counted only once.
        std::fs::hard_link(main_repo.join("main.bin"), ext_wt.join("shared.bin")).unwrap();
        std::fs::write(nested_wt.join("nested.bin"), vec![5u8; 32_000]).unwrap();

        std::fs::write(
            main_repo.join(".git/worktrees/ext/gitdir"),
            format!("{}\n", ext_wt.join(".git").display()),
        )
        .unwrap();
        std::fs::write(
            main_repo.join(".git/worktrees/nested/gitdir"),
            format!("{}\n", nested_wt.join(".git").display()),
        )
        .unwrap();
        std::fs::write(
            main_repo.join(".git/worktrees/stale/gitdir"),
            format!("{}\n", base.join("deleted-wt/.git").display()),
        )
        .unwrap();

        let discovered = linked_git_worktrees(&main_repo);
        assert_eq!(discovered, vec![std::fs::canonicalize(&ext_wt).unwrap()]);

        let none = HashMap::new();
        let go = AtomicBool::new(false);
        let with_wt = folder_size_with_stop(&main_repo, &none, &go).unwrap();

        // Expected: main_repo + ext_wt minus the hardlinked duplicate `shared.bin`.
        let shared_bytes = std::fs::symlink_metadata(ext_wt.join("shared.bin"))
            .unwrap()
            .blocks()
            * 512;
        let ext_only = folder_size_with_stop(&ext_wt, &none, &go).unwrap();
        // Remove worktrees metadata temporarily to get pure main_repo size.
        std::fs::remove_dir_all(main_repo.join(".git/worktrees")).unwrap();
        let main_only = folder_size_with_stop(&main_repo, &none, &go).unwrap();

        assert!(with_wt >= main_only + ext_only - shared_bytes);
        // Difference equals removed `.git/worktrees` metadata.
        let diff = with_wt - (main_only + ext_only - shared_bytes);
        assert!(diff < 64 * 1024, "unexpected metadata diff: {diff}");

        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_slow_folder_is_measured_less_often() {
        let measured = |took_secs| Measured { bytes: 0, at: 1000, took_secs };
        assert!(!measured(0).is_due(1000 + MAX_AGE_SECS));
        assert!(measured(0).is_due(1001 + MAX_AGE_SECS));
        assert!(!measured(60).is_due(1000 + 60 * REST));
        assert!(measured(60).is_due(1001 + 60 * REST));
    }

    #[test]
    #[ignore]
    fn bench_folders_and_worktrees() {
        let none = HashMap::new();
        let go = AtomicBool::new(false);
        // HEXU_UI_BENCH_DIRS lists colon-separated directories.
        let dirs = std::env::var("HEXU_UI_BENCH_DIRS").unwrap_or_default();
        for dir in dirs.split(':').filter(|dir| Path::new(dir).is_dir()) {
            let wts = linked_git_worktrees(Path::new(dir));
            let t0 = Instant::now();
            let b1 = folder_size_with_stop(Path::new(dir), &none, &go).unwrap();
            let d1 = t0.elapsed();
            let t1 = Instant::now();
            let b2 = folder_size_with_stop(Path::new(dir), &none, &go).unwrap();
            let d2 = t1.elapsed();
            assert_eq!(b1, b2);
            eprintln!(
                "FAST {dir} (worktrees={}): bytes={b1} run1={:.2}ms run2={:.2}ms",
                wts.len(),
                d1.as_secs_f64() * 1e3,
                d2.as_secs_f64() * 1e3
            );
        }
    }
}
