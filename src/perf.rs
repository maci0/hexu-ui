//! OS-level thread priority tuning so the UI thread stays responsive under extreme system load.

#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

#[cfg(unix)]
unsafe extern "C" {
    fn setpriority(which: i32, who: u32, prio: i32) -> i32;
}

/// Requests higher scheduling priority for the UI thread (best-effort, never fails).
/// Call early in `main()` before worker/GPU threads spawn.
pub fn boost_ui_thread_priority() {
    #[cfg(unix)]
    {
        // PRIO_PROCESS = 0, who = 0 (current thread on Linux). Kernel clamps to RLIMIT_NICE.
        unsafe {
            let _ = setpriority(0, 0, -20);
        }
    }
    #[cfg(target_os = "linux")]
    {
        // Top best-effort I/O class (class 2, priority 0) so UI never stalls behind background I/O.
        const THIS_THREAD: libc::c_int = 1; // IOPRIO_WHO_PROCESS, id 0
        const IOPRIO_BE_TOP: libc::c_int = 2 << 13;
        unsafe {
            libc::syscall(libc::SYS_ioprio_set, THIS_THREAD, 0, IOPRIO_BE_TOP);
        }
    }
}

/// Tracks Linux real-time scheduling state for frame-drawing threads.
#[cfg(target_os = "linux")]
struct FrameThreadScheduling {
    /// Whether real-time scheduling is permitted by config (requires vsync).
    realtime_allowed: bool,
    /// Whether the application window is currently focused (false when unfocused/hidden/minimized).
    window_focused: bool,
    /// Whether registered frame threads are currently promoted to `SCHED_RR`.
    currently_realtime: bool,
    /// Registered frame-drawing thread IDs (deduplicated).
    threads: Vec<libc::pid_t>,
}

#[cfg(target_os = "linux")]
impl FrameThreadScheduling {
    const fn new() -> Self {
        Self {
            realtime_allowed: true,
            window_focused: true,
            currently_realtime: true,
            threads: Vec::new(),
        }
    }

    const fn should_be_realtime(&self) -> bool {
        self.realtime_allowed && self.window_focused
    }

    /// Registers `thread` if not already tracked and returns whether it should be promoted now.
    fn register(&mut self, thread: libc::pid_t) -> bool {
        if !self.threads.contains(&thread) {
            self.threads.push(thread);
        }
        let desired = self.should_be_realtime();
        self.currently_realtime = desired;
        desired
    }

    /// Updates `realtime_allowed` and returns `Some(desired)` only when the effective policy changes.
    fn set_realtime_allowed(&mut self, on: bool) -> Option<bool> {
        self.realtime_allowed = on;
        self.reconcile()
    }

    /// Updates `window_focused` and returns `Some(desired)` only when the effective policy changes.
    fn set_window_focused(&mut self, focused: bool) -> Option<bool> {
        self.window_focused = focused;
        self.reconcile()
    }

    fn reconcile(&mut self) -> Option<bool> {
        let desired = self.should_be_realtime();
        if desired == self.currently_realtime {
            return None;
        }
        self.currently_realtime = desired;
        Some(desired)
    }
}

/// The threads that draw frames, and whether they are real-time.
#[cfg(target_os = "linux")]
static FRAME_THREADS: std::sync::Mutex<FrameThreadScheduling> =
    std::sync::Mutex::new(FrameThreadScheduling::new());

/// Lock-free mirror of `window_focused` so per-frame focus checks avoid mutex contention.
#[cfg(target_os = "linux")]
static FRAME_THREADS_FOCUSED: AtomicBool = AtomicBool::new(true);

/// The id of the calling thread. `libc::gettid` needs glibc 2.30, and releases are linked for 2.28.
#[cfg(target_os = "linux")]
fn thread_id() -> libc::pid_t {
    // SAFETY: takes no arguments and cannot fail.
    unsafe { libc::syscall(libc::SYS_gettid) as libc::pid_t }
}

/// Promotes the calling thread to Linux real-time round-robin (`SCHED_RR | SCHED_RESET_ON_FORK`)
/// so typing, navigation, and scrolling preempt normal CFS/EEVDF workloads in < 50 µs even under
/// extreme system load (500+). Call after `eframe`/GPU driver threads are created so only the UI
/// thread and the one that draws hold real-time priority. Falls back to `boost_ui_thread_priority` when unprivileged.
/// Promotion is active only while both [`set_frame_threads_realtime`] and [`set_frame_threads_focused`] are on.
pub fn promote_ui_thread_realtime() {
    boost_ui_thread_priority();
    #[cfg(target_os = "linux")]
    {
        let thread = thread_id();
        let mut state = FRAME_THREADS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let desired = state.register(thread);
        set_realtime(thread, desired);
    }
}

/// Turns real-time scheduling of the promoted threads on or off. Without vsync they hardly ever
/// wait, and a real-time thread that does not wait starves every normal thread on its core.
pub fn set_frame_threads_realtime(on: bool) {
    #[cfg(target_os = "linux")]
    {
        let mut state = FRAME_THREADS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(desired) = state.set_realtime_allowed(on) {
            for &thread in &state.threads {
                set_realtime(thread, desired);
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = on;
}

/// Scopes Linux real-time scheduling to focused interaction windows: when the window loses focus,
/// minimizes, or is occluded, promoted frame threads demote back to `SCHED_OTHER` so kernel
/// energy-aware scheduling (EAS) and CFS frequency pacing work normally while backgrounded.
pub fn set_frame_threads_focused(focused: bool) {
    #[cfg(target_os = "linux")]
    {
        if FRAME_THREADS_FOCUSED.load(Relaxed) == focused {
            return;
        }
        let mut state = FRAME_THREADS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        FRAME_THREADS_FOCUSED.store(focused, Relaxed);
        if let Some(desired) = state.set_window_focused(focused) {
            for &thread in &state.threads {
                set_realtime(thread, desired);
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = focused;
}

/// Reports whether Linux frame-thread real-time scheduling is currently active.
#[cfg(all(test, target_os = "linux"))]
fn frame_threads_realtime_active() -> bool {
    let state = FRAME_THREADS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    state.currently_realtime
}

#[cfg(target_os = "linux")]
fn set_realtime(thread: libc::pid_t, on: bool) {
    // Priority 5 sits well below kernel audio/compositor RT threads while strictly preempting
    // every SCHED_OTHER / SCHED_BATCH / SCHED_IDLE task. `SCHED_RESET_ON_FORK` ensures
    // spawned child processes never inherit real-time scheduling, and only a privileged thread
    // may clear it.
    let (policy, sched_priority) = if on { (libc::SCHED_RR, 5) } else { (libc::SCHED_OTHER, 0) };
    let param = libc::sched_param { sched_priority };
    // SAFETY: valid policy/param for a thread of this process; failures are ignored.
    unsafe {
        let _ = libc::sched_setscheduler(thread, policy | libc::SCHED_RESET_ON_FORK, &param);
    }
}

/// Resets a worker thread out of real-time scheduling (if inherited) and lowers its CPU priority
/// so background work never preempts UI typing, clicks, or scrolling.
pub fn lower_worker_thread_priority() {
    #[cfg(unix)]
    {
        #[cfg(target_os = "linux")]
        reset_to_sched_other();
        unsafe {
            let _ = setpriority(0, 0, 10);
        }
    }
}

/// Resets an interactive I/O thread (WebSocket client, conversation cache) out of real-time
/// scheduling, so that it never preempts the UI thread, but keeps normal or slightly elevated CFS
/// and I/O priority, so that `nice 0` workloads do not starve it during system thrashing.
pub fn boost_io_thread_priority() {
    #[cfg(target_os = "linux")]
    reset_to_sched_other();
    #[cfg(unix)]
    unsafe {
        // Best-effort negative nice; silently clamps when unprivileged and never drops below 0.
        if setpriority(0, 0, -5) != 0 {
            let _ = setpriority(0, 0, 0);
        }
    }
    #[cfg(target_os = "linux")]
    {
        // Best-effort I/O class priority 1: just below UI (prio 0), ahead of default (prio 4).
        const THIS_THREAD: libc::c_int = 1; // IOPRIO_WHO_PROCESS, id 0
        const IOPRIO_BE_HIGH: libc::c_int = (2 << 13) | 1;
        unsafe {
            libc::syscall(libc::SYS_ioprio_set, THIS_THREAD, 0, IOPRIO_BE_HIGH);
        }
    }
}

/// Lets a thread that reads/writes many files run only when nothing else needs the CPU or the disk.
pub fn make_thread_idle() {
    #[cfg(target_os = "linux")]
    reset_to_sched_other();
    #[cfg(unix)]
    unsafe {
        let _ = setpriority(0, 0, 19);
    }
    #[cfg(target_os = "linux")]
    {
        const THIS_THREAD: libc::c_int = 1; // IOPRIO_WHO_PROCESS, with id 0
        const IDLE: libc::c_int = 3 << 13; // IOPRIO_CLASS_IDLE
        // SAFETY: the call takes no pointers. It is best-effort.
        unsafe {
            libc::syscall(libc::SYS_ioprio_set, THIS_THREAD, 0, IDLE);
        }
    }
}

/// Resets the calling thread to `SCHED_OTHER`. Preserves `SCHED_RESET_ON_FORK` when already set,
/// because Linux returns `EPERM` when clearing `SCHED_RESET_ON_FORK` without `CAP_SYS_NICE`.
#[cfg(target_os = "linux")]
fn reset_to_sched_other() {
    let param = libc::sched_param { sched_priority: 0 };
    unsafe {
        if libc::sched_setscheduler(0, libc::SCHED_OTHER, &param) != 0 {
            let _ = libc::sched_setscheduler(
                0,
                libc::SCHED_OTHER | libc::SCHED_RESET_ON_FORK,
                &param,
            );
        }
    }
}

/// The part of the physical memory that [`keep_in_memory`] may take.
#[cfg(target_os = "linux")]
const LOCKED_SHARE: u64 = 16;
#[cfg(target_os = "linux")]
static LOCKED: AtomicBool = AtomicBool::new(false);

/// Keeps what this process has touched, and what it will touch, out of swap. Otherwise the first
/// frame of a tab that was not on screen for a while waits for a page fault per 4 KiB of its history.
///
/// Tells whether it did. It needs an unlimited `RLIMIT_MEMLOCK`, as allocations fail at a limit.
pub fn keep_in_memory() -> bool {
    #[cfg(target_os = "linux")]
    {
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: the calls read and write only `limit`.
        let unlimited = unsafe {
            libc::getrlimit(libc::RLIMIT_MEMLOCK, &raw mut limit) == 0
                && limit.rlim_max == libc::RLIM_INFINITY
                && {
                    limit.rlim_cur = libc::RLIM_INFINITY;
                    libc::setrlimit(libc::RLIMIT_MEMLOCK, &raw const limit) == 0
                }
        };
        // SAFETY: the call takes no pointers. Memory that was never touched stays unused.
        let locked = unlimited
            && unsafe { libc::mlockall(libc::MCL_CURRENT | libc::MCL_FUTURE | libc::MCL_ONFAULT) } == 0;
        LOCKED.store(locked, Relaxed);
        locked
    }
    #[cfg(not(target_os = "linux"))]
    false
}

/// Lets the system swap this process again.
#[cfg(target_os = "linux")]
pub fn release_memory() {
    if LOCKED.swap(false, Relaxed) {
        // SAFETY: the call takes no arguments.
        unsafe { libc::munlockall() };
    }
}

/// Gives up [`keep_in_memory`] once the process has grown past its part of the physical memory. Reads
/// `/proc`, so call it from a worker.
pub fn release_memory_if_large() {
    #[cfg(target_os = "linux")]
    if LOCKED.load(Relaxed) {
        // SAFETY: the calls take no pointers.
        let (pages, size) = unsafe { (libc::sysconf(libc::_SC_PHYS_PAGES), libc::sysconf(libc::_SC_PAGESIZE)) };
        let physical = u64::try_from(pages).unwrap_or(0) * u64::try_from(size).unwrap_or(0);
        if let Some(usage) = process_usage().filter(|usage| usage.memory > physical / LOCKED_SHARE) {
            log::warn!("{} MB in use, no longer kept out of swap", usage.memory >> 20);
            release_memory();
        }
    }
}

/// CPU time the whole process has used, in seconds.
pub fn cpu_time() -> Option<f64> {
    #[cfg(target_os = "linux")]
    {
        let mut time = std::mem::MaybeUninit::<libc::timespec>::uninit();
        // SAFETY: the call fills `time` when it returns 0.
        let time = unsafe {
            if libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, time.as_mut_ptr()) != 0 {
                return None;
            }
            time.assume_init()
        };
        Some(time.tv_sec as f64 + time.tv_nsec as f64 * 1e-9)
    }
    #[cfg(not(target_os = "linux"))]
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessUsage {
    /// Resident memory in bytes.
    pub memory: u64,
    pub threads: u64,
}

/// Resident memory of the connected local Paseo daemon and its helper workers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DaemonMemory {
    /// Total resident memory (RSS) in bytes across the daemon process and its helper workers
    /// (supervisor, worker, native plugins, terminal/speech workers; excludes agent processes).
    pub memory: u64,
    /// Number of daemon/helper processes included in `memory`.
    pub processes: u32,
}

/// Identifies a local connected daemon for background memory sampling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DaemonTarget {
    pub server_id: String,
    pub daemon_url: String,
}

/// Cached hexu-ui and local daemon usage sampled off the UI thread for the perf popup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PopupUsageSnapshot {
    pub sampled: bool,
    pub hexu_ui: Option<ProcessUsage>,
    pub daemon_sampled: bool,
    pub daemon: Option<DaemonMemory>,
}

/// What this process holds, where the system has `/proc`.
pub fn process_usage() -> Option<ProcessUsage> {
    parse_usage(&std::fs::read_to_string("/proc/self/status").ok()?)
}

fn parse_usage(status: &str) -> Option<ProcessUsage> {
    let field = |name: &str| {
        let value = status.lines().find_map(|line| line.strip_prefix(name))?;
        value.split_ascii_whitespace().next()?.parse::<u64>().ok()
    };
    Some(ProcessUsage {
        memory: field("VmRSS:")? * 1024,
        threads: field("Threads:")?,
    })
}

fn parse_rss_bytes(status: &str) -> Option<u64> {
    let value = status.lines().find_map(|line| line.strip_prefix("VmRSS:"))?;
    Some(value.split_ascii_whitespace().next()?.parse::<u64>().ok()? * 1024)
}

fn parse_ppid(status: &str) -> Option<u32> {
    let value = status.lines().find_map(|line| line.strip_prefix("PPid:"))?;
    value.split_ascii_whitespace().next()?.parse::<u32>().ok()
}

fn parse_status_name(status: &str) -> Option<&str> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("Name:"))
        .map(str::trim)
}

fn extract_port(addr: &str) -> Option<u16> {
    let trimmed = addr.trim();
    let after_scheme = trimmed.split_once("://").map_or(trimmed, |(_, rest)| rest);
    if after_scheme.starts_with('/') {
        return None;
    }
    let authority = after_scheme.split(['/', '?', '#']).next()?;
    if let Some(after_bracket) = authority.strip_prefix('[') {
        let (_, rest) = after_bracket.split_once(']')?;
        rest.strip_prefix(':')?.parse().ok()
    } else {
        authority.rsplit_once(':')?.1.parse().ok()
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PidFile {
    pid: u32,
    #[serde(default)]
    listen: Option<String>,
    #[serde(default)]
    server_id: Option<String>,
}

fn resolve_pid_from_pidfile(json: &str, target: &DaemonTarget) -> Option<u32> {
    let parsed: PidFile = serde_json::from_str(json).ok()?;
    if parsed.pid == 0 {
        return None;
    }
    let file_server_id = parsed.server_id.as_deref().map(str::trim).unwrap_or("");
    let target_server_id = target.server_id.trim();
    if !file_server_id.is_empty() && !target_server_id.is_empty() {
        return (file_server_id == target_server_id).then_some(parsed.pid);
    }
    let file_port = parsed.listen.as_deref().and_then(extract_port);
    let target_port = extract_port(&target.daemon_url);
    if let (Some(fp), Some(hexu)) = (file_port, target_port) {
        return (fp == hexu).then_some(parsed.pid);
    }
    if target_port.is_some() {
        return None;
    }
    Some(parsed.pid)
}

/// Returns whether a process is part of the Paseo daemon itself (supervisor, worker, native plugin,
/// terminal/speech worker) rather than a spawned agent, terminal shell, or user script.
fn is_daemon_helper(comm: &str, cmdline: &[u8]) -> bool {
    let text = String::from_utf8_lossy(cmdline);
    let text = text.trim_end_matches('\0');
    let mut parts = text.split('\0').filter(|s| !s.is_empty());
    let program = parts.next().unwrap_or("");
    let exe_name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let args: Vec<&str> = parts.collect();

    if matches!(
        exe_name,
        "paseo-daemon" | "paseo-worker" | "paseo-terminal-worker" | "paseo-speech-worker"
    ) {
        return true;
    }
    if program.contains("/native-plugins/") && exe_name.ends_with(".plugin") {
        return true;
    }
    if matches!(comm, "paseo-daemon" | "paseo-worker") {
        return true;
    }
    if matches!(exe_name, "paseo" | "hexu-server" | "hexud" | "node" | "bun" | "paseo-bun") {
        if args.len() >= 2 && args[0] == "daemon" && args[1] == "run" {
            return true;
        }
        return args.iter().any(|arg| {
            arg.contains("supervisor-entrypoint")
                || arg.contains("daemon-worker")
                || arg.contains("plugin-process")
                || arg.contains("terminal-worker")
                || arg.contains("speech-worker")
        });
    }
    false
}

/// Reads direct child PIDs of `pid` from `/proc/<pid>/task/*/children`.
/// Returns `None` if the kernel does not expose `task/*/children` files.
fn read_direct_children_from_task(proc_root: &std::path::Path, pid: u32) -> Option<Vec<u32>> {
    let task_dir = proc_root.join(pid.to_string()).join("task");
    let entries = std::fs::read_dir(task_dir).ok()?;
    let mut found_children_file = false;
    let mut children = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path().join("children");
        if let Ok(text) = std::fs::read_to_string(&path) {
            found_children_file = true;
            for tok in text.split_ascii_whitespace() {
                if let Ok(child_pid) = tok.parse::<u32>() {
                    children.push(child_pid);
                }
            }
        }
    }
    found_children_file.then_some(children)
}

fn build_ppid_map(proc_root: &std::path::Path) -> std::collections::HashMap<u32, Vec<u32>> {
    let mut map: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    let Ok(entries) = std::fs::read_dir(proc_root) else {
        return map;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let Ok(status) = std::fs::read_to_string(entry.path().join("status")) else {
            continue;
        };
        if let Some(ppid) = parse_ppid(&status) {
            map.entry(ppid).or_default().push(pid);
        }
    }
    map
}

/// Sums resident memory (RSS) for `root_pid` and its daemon helper descendants under `proc_root`.
/// Stops descending at non-daemon children so agent, terminal, and script processes are excluded.
fn daemon_memory_in(proc_root: &std::path::Path, root_pid: u32) -> Option<DaemonMemory> {
    let root_dir = proc_root.join(root_pid.to_string());
    let root_status = std::fs::read_to_string(root_dir.join("status")).ok()?;
    let root_comm = parse_status_name(&root_status).unwrap_or("");
    let root_cmdline = std::fs::read(root_dir.join("cmdline")).unwrap_or_default();
    if !is_daemon_helper(root_comm, &root_cmdline) {
        return None;
    }

    let mut visited = std::collections::HashSet::new();
    let mut queue = std::collections::VecDeque::new();
    visited.insert(root_pid);
    queue.push_back((root_pid, Some(root_status)));

    let mut ppid_map: Option<std::collections::HashMap<u32, Vec<u32>>> = None;
    let mut total_memory = 0u64;
    let mut processes = 0u32;

    while let Some((pid, cached_status)) = queue.pop_front() {
        let status = match cached_status {
            Some(s) => s,
            None => match std::fs::read_to_string(proc_root.join(pid.to_string()).join("status")) {
                Ok(s) => s,
                Err(_) => continue,
            },
        };
        if let Some(rss) = parse_rss_bytes(&status) {
            total_memory = total_memory.saturating_add(rss);
            processes += 1;
        }
        let children = match read_direct_children_from_task(proc_root, pid) {
            Some(list) => list,
            None => {
                let map = ppid_map.get_or_insert_with(|| build_ppid_map(proc_root));
                map.get(&pid).cloned().unwrap_or_default()
            }
        };
        for child_pid in children {
            if !visited.insert(child_pid) {
                continue;
            }
            let child_dir = proc_root.join(child_pid.to_string());
            let Ok(child_status) = std::fs::read_to_string(child_dir.join("status")) else {
                continue;
            };
            let child_comm = parse_status_name(&child_status).unwrap_or("");
            let child_cmdline = std::fs::read(child_dir.join("cmdline")).unwrap_or_default();
            if is_daemon_helper(child_comm, &child_cmdline) {
                queue.push_back((child_pid, Some(child_status)));
            }
        }
    }

    (processes > 0).then_some(DaemonMemory {
        memory: total_memory,
        processes,
    })
}

fn sample_daemon_memory(target: &DaemonTarget) -> Option<DaemonMemory> {
    let home = crate::places::paseo_home()?;
    let pid_json = std::fs::read_to_string(home.join("paseo.pid")).ok()?;
    let root_pid = resolve_pid_from_pidfile(&pid_json, target)?;
    daemon_memory_in(std::path::Path::new("/proc"), root_pid)
}

#[derive(Default)]
struct CachedPopupUsage {
    sampled: bool,
    sampled_at: Option<crate::time::Instant>,
    hexu_ui: Option<ProcessUsage>,
    daemon_target: Option<DaemonTarget>,
    daemon_sampled: bool,
    daemon: Option<DaemonMemory>,
}

#[derive(Default)]
struct SamplerRequest {
    pending: bool,
    target: Option<DaemonTarget>,
    ctx: Option<egui::Context>,
}

struct PopupUsageSampler {
    cached: std::sync::Mutex<CachedPopupUsage>,
    req: std::sync::Mutex<SamplerRequest>,
    cv: std::sync::Condvar,
}

static POPUP_USAGE_SAMPLER: std::sync::OnceLock<std::sync::Arc<PopupUsageSampler>> =
    std::sync::OnceLock::new();

fn popup_usage_sampler() -> &'static std::sync::Arc<PopupUsageSampler> {
    POPUP_USAGE_SAMPLER.get_or_init(|| {
        let sampler = std::sync::Arc::new(PopupUsageSampler {
            cached: std::sync::Mutex::new(CachedPopupUsage::default()),
            req: std::sync::Mutex::new(SamplerRequest::default()),
            cv: std::sync::Condvar::new(),
        });
        let worker = std::sync::Arc::clone(&sampler);
        let _ = std::thread::Builder::new()
            .name("hexu-perf-mem".into())
            .spawn(move || {
                lower_worker_thread_priority();
                loop {
                    let (target, ctx) = {
                        let mut req = worker
                            .req
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        while !req.pending {
                            req = worker
                                .cv
                                .wait(req)
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                        }
                        req.pending = false;
                        (req.target.clone(), req.ctx.clone())
                    };
                    let hexu_ui = process_usage();
                    let daemon = target.as_ref().and_then(sample_daemon_memory);
                    {
                        let mut cached = worker
                            .cached
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        cached.sampled = true;
                        cached.sampled_at = Some(crate::time::Instant::now());
                        cached.hexu_ui = hexu_ui;
                        cached.daemon_target = target;
                        cached.daemon_sampled = true;
                        cached.daemon = daemon;
                    }
                    if let Some(ctx) = ctx {
                        ctx.request_repaint();
                    }
                }
            });
        sampler
    })
}

/// Returns the latest cached hexu-ui and local daemon usage without doing any filesystem or `/proc`
/// I/O on the calling thread. Triggers an on-demand background refresh when stale or when `target`
/// changed; the worker stays parked while the popup is closed.
pub fn popup_usage_snapshot(
    target: Option<DaemonTarget>,
    max_age: std::time::Duration,
    ctx: &egui::Context,
) -> PopupUsageSnapshot {
    let sampler = popup_usage_sampler();
    let (snapshot, needs_refresh) = {
        let cached = sampler
            .cached
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let target_matches = cached.daemon_target == target;
        let stale = !cached.sampled
            || !target_matches
            || cached
                .sampled_at
                .is_none_or(|at| at.elapsed() >= max_age);
        let snap = PopupUsageSnapshot {
            sampled: cached.sampled,
            hexu_ui: cached.hexu_ui,
            daemon_sampled: cached.daemon_sampled && target_matches,
            daemon: if target_matches { cached.daemon } else { None },
        };
        (snap, stale)
    };
    if needs_refresh {
        let mut req = sampler
            .req
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !req.pending || req.target != target {
            req.target = target;
            req.ctx = Some(ctx.clone());
            req.pending = true;
            sampler.cv.notify_one();
        }
    }
    snapshot
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_is_read_from_the_status_file() {
        let status = "Name:\thexu-ui\nVmRSS:\t  145408 kB\nThreads:\t14\n";
        let usage = ProcessUsage {
            memory: 145_408 * 1024,
            threads: 14,
        };
        assert_eq!(parse_usage(status), Some(usage));
        assert_eq!(parse_usage("Name:\thexu-ui\n"), None);
    }

    #[test]
    fn pidfile_matches_connected_daemon_by_server_id_or_port() {
        let pidfile = r#"{"pid": 4242, "listen": "127.0.0.1:6767", "serverId": "srv_abc"}"#;
        assert_eq!(
            resolve_pid_from_pidfile(
                pidfile,
                &DaemonTarget {
                    server_id: "srv_abc".into(),
                    daemon_url: "ws://127.0.0.1:6767/ws".into(),
                }
            ),
            Some(4242)
        );
        assert_eq!(
            resolve_pid_from_pidfile(
                pidfile,
                &DaemonTarget {
                    server_id: "srv_other".into(),
                    daemon_url: "ws://127.0.0.1:6767/ws".into(),
                }
            ),
            None
        );

        let legacy_pidfile = r#"{"pid": 5151, "listen": "[::1]:6768"}"#;
        assert_eq!(
            resolve_pid_from_pidfile(
                legacy_pidfile,
                &DaemonTarget {
                    server_id: String::new(),
                    daemon_url: "ws://[::1]:6768/ws".into(),
                }
            ),
            Some(5151)
        );
        assert_eq!(
            resolve_pid_from_pidfile(
                legacy_pidfile,
                &DaemonTarget {
                    server_id: String::new(),
                    daemon_url: "ws://127.0.0.1:6767/ws".into(),
                }
            ),
            None
        );
        assert_eq!(
            resolve_pid_from_pidfile(
                legacy_pidfile,
                &DaemonTarget {
                    server_id: String::new(),
                    daemon_url: "tp3+unix:///home/user/.paseo/tp3.sock".into(),
                }
            ),
            Some(5151)
        );
        assert_eq!(
            resolve_pid_from_pidfile(
                r#"{"pid": 0, "listen": "127.0.0.1:6767"}"#,
                &DaemonTarget {
                    server_id: String::new(),
                    daemon_url: "ws://127.0.0.1:6767/ws".into(),
                }
            ),
            None
        );
    }

    #[test]
    fn daemon_helper_classifier_includes_workers_and_excludes_agents() {
        assert!(is_daemon_helper("paseo-daemon", b"/opt/paseo/paseo-daemon\0"));
        assert!(is_daemon_helper("paseo-worker", b"/opt/paseo/paseo-worker\0"));
        assert!(is_daemon_helper(
            "paseo-terminal-",
            b"/home/u/.paseo/terminal-worker/paseo-terminal-worker\0--paseo-terminal-worker\0id\0"
        ));
        assert!(is_daemon_helper(
            "paseo-speech-wo",
            b"/opt/paseo/paseo-speech-worker\0"
        ));
        assert!(is_daemon_helper(
            "05cf826510adeda",
            b"/home/u/.paseo/native-plugins/05cf826510adeda.plugin\0"
        ));
        assert!(is_daemon_helper("paseo", b"/usr/bin/paseo\0daemon\0run\0"));
        assert!(is_daemon_helper("hexud", b"/home/u/.local/bin/hexud\0daemon\0run\0"));
        assert!(is_daemon_helper("hexu-server", b"/home/u/.local/bin/hexu-server\0daemon\0run\0"));
        assert!(!is_daemon_helper("hexu-server", b"/home/u/.local/bin/hexu-server\0pair\0"));
        assert!(is_daemon_helper(
            "node",
            b"/usr/bin/node\0/srv/paseo/dist/daemon-worker.js\0"
        ));

        assert!(!is_daemon_helper("agy", b"/usr/lib/antigravity-cli/agy\0acp\0"));
        assert!(!is_daemon_helper(
            "claude",
            b"/home/u/.local/bin/claude\0--resume\0abc\0"
        ));
        assert!(!is_daemon_helper(
            "codex",
            b"codex\0-c\0shell_environment_policy.set.PASEO_AGENT_ID=1\0"
        ));
        assert!(!is_daemon_helper(
            "node",
            b"/usr/bin/node\0/home/u/Projects/hexu/scripts/app.js\0"
        ));
    }

    #[test]
    fn daemon_memory_sums_daemon_and_workers_but_excludes_agents() {
        fn write_proc(
            root: &std::path::Path,
            pid: u32,
            ppid: u32,
            name: &str,
            rss_kb: u64,
            cmdline: &[u8],
            children: Option<&[u32]>,
        ) {
            let dir = root.join(pid.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("status"),
                format!("Name:\t{name}\nPPid:\t{ppid}\nVmRSS:\t{rss_kb} kB\n"),
            )
            .unwrap();
            std::fs::write(dir.join("cmdline"), cmdline).unwrap();
            if let Some(kids) = children {
                let tid_dir = dir.join("task").join(pid.to_string());
                std::fs::create_dir_all(&tid_dir).unwrap();
                let list = kids
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(" ");
                std::fs::write(tid_dir.join("children"), list).unwrap();
            }
        }

        let unique = crate::time::SystemTime::now()
            .duration_since(crate::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        for with_task_children in [true, false] {
            let dir = std::env::temp_dir().join(format!(
                "hexu-ui-daemon-mem-test-{unique}-{with_task_children}"
            ));
            let kids = |slice: &'static [u32]| with_task_children.then_some(slice);
            write_proc(
                &dir,
                100,
                1,
                "paseo-daemon",
                14_000,
                b"/opt/paseo/paseo-daemon\0",
                kids(&[200]),
            );
            write_proc(
                &dir,
                200,
                100,
                "paseo-worker",
                300_000,
                b"/opt/paseo/paseo-worker\0",
                kids(&[201, 202, 203]),
            );
            write_proc(
                &dir,
                201,
                200,
                "abc123",
                40_000,
                b"/home/u/.paseo/native-plugins/abc123.plugin\0",
                kids(&[]),
            );
            write_proc(
                &dir,
                202,
                200,
                "agy",
                240_000,
                b"/usr/lib/antigravity-cli/agy\0acp\0",
                kids(&[204]),
            );
            write_proc(
                &dir,
                203,
                200,
                "claude",
                150_000,
                b"/home/u/.local/bin/claude\0--resume\0x\0",
                kids(&[]),
            );
            // Even a child under an agent named like a worker must not be counted.
            write_proc(
                &dir,
                204,
                202,
                "paseo-worker",
                99_000,
                b"/opt/paseo/paseo-worker\0",
                kids(&[]),
            );
            // Recycled non-daemon root PID must be rejected.
            write_proc(
                &dir,
                999,
                1,
                "firefox",
                500_000,
                b"/usr/bin/firefox\0",
                kids(&[]),
            );

            assert_eq!(
                daemon_memory_in(&dir, 100),
                Some(DaemonMemory {
                    memory: (14_000 + 300_000 + 40_000) * 1024,
                    processes: 3,
                })
            );
            assert_eq!(daemon_memory_in(&dir, 999), None);
            assert_eq!(daemon_memory_in(&dir, 888), None);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn kept_memory_is_not_paged_out() {
        const PAGE: usize = 4096;
        const PAGES: usize = 256;
        // SAFETY: a new mapping, which only this test uses and takes down.
        unsafe {
            let (access, kind) = (libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS);
            let at = libc::mmap(std::ptr::null_mut(), PAGES * PAGE, access, kind, -1, 0);
            assert_ne!(at, libc::MAP_FAILED);
            std::ptr::write_bytes(at.cast::<u8>(), 7, PAGES * PAGE);
            // Without the right to lock memory there is nothing to see.
            if keep_in_memory() {
                libc::madvise(at, PAGES * PAGE, libc::MADV_PAGEOUT);
                let mut resident = [0u8; PAGES];
                assert_eq!(libc::mincore(at, PAGES * PAGE, resident.as_mut_ptr()), 0);
                assert!(resident.iter().all(|page| page & 1 == 1));
                release_memory();
            }
            libc::munmap(at, PAGES * PAGE);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_thread_that_draws_leaves_realtime_from_another_thread() {
        let thread = thread_id();
        set_realtime(thread, true);
        if unsafe { libc::sched_getscheduler(0) } & !libc::SCHED_RESET_ON_FORK != libc::SCHED_RR {
            eprintln!("did not run: real-time scheduling is not allowed here");
            return;
        }
        std::thread::spawn(move || set_realtime(thread, false)).join().expect("the other thread finished");
        assert_eq!(unsafe { libc::sched_getscheduler(0) } & !libc::SCHED_RESET_ON_FORK, libc::SCHED_OTHER);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn worker_demotion_resets_realtime_policy_to_sched_other() {
        let handle = std::thread::spawn(|| {
            promote_ui_thread_realtime();
            lower_worker_thread_priority();
            let policy = unsafe { libc::sched_getscheduler(0) } & !libc::SCHED_RESET_ON_FORK;
            assert_eq!(policy, libc::SCHED_OTHER);
        });
        handle.join().expect("worker thread finished");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn frame_scheduling_demotes_when_unfocused_and_avoids_redundant_transitions() {
        let mut sched = FrameThreadScheduling::new();
        assert!(sched.register(101));
        assert!(sched.register(101));
        assert_eq!(sched.threads, vec![101], "duplicate thread IDs must be deduplicated");
        assert!(sched.should_be_realtime());

        // Losing focus (or minimizing/hiding) immediately transitions to SCHED_OTHER.
        assert_eq!(sched.set_window_focused(false), Some(false));
        assert!(!sched.should_be_realtime());
        // Repeated unfocused frames trigger zero transitions.
        assert_eq!(sched.set_window_focused(false), None);

        // Toggling vsync off while already unfocused triggers zero transitions.
        assert_eq!(sched.set_realtime_allowed(false), None);
        // Regaining focus while vsync is disabled stays in SCHED_OTHER.
        assert_eq!(sched.set_window_focused(true), None);
        assert!(!sched.should_be_realtime());

        // Re-enabling vsync while focused restores SCHED_RR.
        assert_eq!(sched.set_realtime_allowed(true), Some(true));
        assert!(sched.should_be_realtime());
        assert_eq!(sched.set_window_focused(true), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn focus_demotion_clears_realtime_policy_on_promoted_thread() {
        set_frame_threads_realtime(true);
        set_frame_threads_focused(true);
        assert!(frame_threads_realtime_active());

        let handle = std::thread::spawn(|| {
            promote_ui_thread_realtime();
            set_frame_threads_focused(false);
            assert!(!frame_threads_realtime_active());
            let policy = unsafe { libc::sched_getscheduler(0) } & !libc::SCHED_RESET_ON_FORK;
            assert_eq!(policy, libc::SCHED_OTHER);
            set_frame_threads_focused(true);
            assert!(frame_threads_realtime_active());
        });
        handle.join().expect("focus demotion thread finished");
    }
}
