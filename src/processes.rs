//! CPU, memory, disk and GPU use of the processes that agents, terminals and scripts start.
//!
//! The daemon puts the ids of the agent, workspace, terminal or script in the environment of what
//! it starts, and children inherit them. A process therefore keeps its owner after its parent
//! exits.

use crate::cpu_limit::{self, CpuLimit, Group, Limiter};
use crate::gpu::{GpuInfo, GpuSampler, summary_utilization, summary_vram};
use crossbeam_channel::{Receiver, Sender};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use crate::time::{Duration, Instant};

#[cfg(target_os = "linux")]
mod net_io;
#[cfg(any(target_os = "macos", windows))]
mod portable;
pub mod history;
pub mod qos;

/// History samples for live Resources graphs (~2 min at 2 s).
pub const PERF_HISTORY_LEN: usize = 60;
/// Number of samples kept per agent/owner for inline row sparklines on the Running tab.
pub const ROW_SPARKLINE_LEN: usize = 20;

/// One point in the live Resources CPU / Memory / Disk / Network / GPU / VRAM graph history.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PerfSample {
    /// Total CPU percent across all tracked processes (100 = 1 core).
    pub cpu: f32,
    /// Total resident memory in bytes.
    pub memory: u64,
    /// Total read bytes/s. Windows counters include non-disk I/O.
    pub disk_read: u64,
    /// Total written bytes/s. Windows counters include non-disk I/O.
    pub disk_write: u64,
    /// Total tracked TCP receive bytes/s.
    pub net_rx: u64,
    /// Total tracked TCP transmit bytes/s.
    pub net_tx: u64,
    /// Whether per-process network I/O telemetry was available for this sample.
    pub has_net_io: bool,
    /// Latest home filesystem reading in this history bucket.
    pub disk_space: Option<(Instant, DiskSpace)>,
    /// Peak GPU utilization across GPUs (0..=100), or tracked process GPU use if available.
    pub gpu: Option<f32>,
    /// Total VRAM used across GPUs in bytes, or tracked process VRAM if available.
    pub vram: Option<u64>,
}

impl PerfSample {
    fn merge_max(self, other: Self) -> Self {
        Self {
            cpu: self.cpu.max(other.cpu),
            memory: self.memory.max(other.memory),
            disk_read: self.disk_read.max(other.disk_read),
            disk_write: self.disk_write.max(other.disk_write),
            net_rx: self.net_rx.max(other.net_rx),
            net_tx: self.net_tx.max(other.net_tx),
            has_net_io: self.has_net_io || other.has_net_io,
            disk_space: other.disk_space,
            gpu: match (self.gpu, other.gpu) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            },
            vram: match (self.vram, other.vram) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            },
        }
    }
}

/// Per-owner inline sparkline history and cumulative session I/O totals.
#[derive(Clone, Debug)]
pub struct OwnerHistory {
    pub cpu: VecDeque<f32>,
    pub disk: VecDeque<u64>,
    pub net: VecDeque<u64>,
    pub gpu: VecDeque<f32>,
    /// Cumulative disk bytes (read + write) observed while monitoring.
    pub total_disk: u64,
    /// Cumulative network bytes (rx + tx) observed while monitoring.
    pub total_net: u64,
}

impl Default for OwnerHistory {
    fn default() -> Self {
        Self {
            cpu: VecDeque::with_capacity(ROW_SPARKLINE_LEN),
            disk: VecDeque::with_capacity(ROW_SPARKLINE_LEN),
            net: VecDeque::with_capacity(ROW_SPARKLINE_LEN),
            gpu: VecDeque::with_capacity(ROW_SPARKLINE_LEN),
            total_disk: 0,
            total_net: 0,
        }
    }
}

const INTERVAL: Duration = Duration::from_secs(2);
const DIAGNOSTIC_INTERVAL: Duration = Duration::from_secs(8);
/// Delay between the two samples needed to compute CPU%.
const WARM_UP: Duration = Duration::from_millis(500);
/// The open files of an idle process are read again after this many samples. Reading them all takes
/// longer than the rest of a sample.
const OPEN_FILES_EVERY: u32 = 5;
/// The watches of a process are counted again after this many samples. The kernel writes a line for
/// each, and a daemon can have hundreds of thousands.
const WATCHES_EVERY: u32 = 15;
const MAX_ARGS_CHARS: usize = 400;
const LONG_RUNNING_SECS: i64 = 60 * 60;
/// What starts within this many seconds of an agent's program is its helper, such as an MCP server.
const HELPER_SECS: i64 = 30;
/// Command lines of the daemon's own processes hold one of these.
const DAEMON_MARKS: [&str; 5] = [
    "daemon run",
    "supervisor-entrypoint",
    "daemon-worker",
    "plugin-process",
    "terminal-worker",
];

const SHELLS: [&str; 9] = ["bash", "dash", "elvish", "fish", "ksh", "nu", "sh", "tcsh", "zsh"];

/// What a process was started for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Owner {
    Agent {
        id: String,
        cwd: Option<String>,
        #[serde(default)]
        workspace: Option<String>,
    },
    Terminal {
        workspace: Option<String>,
    },
    Script {
        workspace: Option<String>,
        name: String,
    },
    /// The daemon, its plugins and this window.
    Paseo,
}

/// Bytes that went from and to disks. Data served from memory is not part of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskUse {
    pub read: u64,
    pub written: u64,
}

impl DiskUse {
    pub const fn total(self) -> u64 {
        self.read + self.written
    }

    const fn saturating_sub(self, other: Self) -> Self {
        Self {
            read: self.read.saturating_sub(other.read),
            written: self.written.saturating_sub(other.written),
        }
    }

    fn per_second(self, seconds: f64) -> Self {
        Self {
            read: (self.read as f64 / seconds) as u64,
            written: (self.written as f64 / seconds) as u64,
        }
    }
}

impl std::ops::Add for DiskUse {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            read: self.read + other.read,
            written: self.written + other.written,
        }
    }
}

impl std::iter::Sum for DiskUse {
    fn sum<I: Iterator<Item = Self>>(uses: I) -> Self {
        uses.fold(Self::default(), std::ops::Add::add)
    }
}

/// Network bytes received and transmitted per second across a process's sockets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetUse {
    pub rx: u64,
    pub tx: u64,
}

impl NetUse {
    pub const fn total(self) -> u64 {
        self.rx.saturating_add(self.tx)
    }

    pub(crate) fn per_second(self, seconds: f64) -> Self {
        Self {
            rx: (self.rx as f64 / seconds) as u64,
            tx: (self.tx as f64 / seconds) as u64,
        }
    }
}

impl std::ops::Add for NetUse {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            rx: self.rx.saturating_add(other.rx),
            tx: self.tx.saturating_add(other.tx),
        }
    }
}

impl std::iter::Sum for NetUse {
    fn sum<I: Iterator<Item = Self>>(uses: I) -> Self {
        uses.fold(Self::default(), std::ops::Add::add)
    }
}

/// One active remote TCP endpoint held by a tracked process.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetConnection {
    pub remote: String,
    pub rate: NetUse,
}

/// Size of a file system in bytes, and what is left of it for this user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskSpace {
    pub total: u64,
    pub free: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub live_cwd: Option<String>,
    pub pid: u32,
    pub parent: u32,
    /// Platform-specific start timestamp used to detect a reused PID.
    pub started: u64,
    /// The start in seconds of Unix time, 0 when unknown.
    pub started_at: i64,
    pub name: String,
    pub args: String,
    pub owner: Owner,
    /// Percent of one core. Linux includes unreported usage from children that exited.
    pub cpu: f32,
    pub memory: u64,
    /// Read/write bytes/s (Windows includes non-disk I/O).
    pub disk: DiskUse,
    /// Network receive and transmit bytes per second across TCP sockets.
    #[serde(default)]
    pub net: NetUse,
    /// Percent of one GPU (`0.0..=100.0` per GPU, summed across GPUs).
    pub gpu: f32,
    /// Resident or allocated VRAM in bytes.
    pub vram: u64,
    /// TCP listening ports (`LISTEN`) held by this process.
    pub listening_ports: Vec<u16>,
    /// Active remote TCP connections for the leaf process inspector (top endpoints).
    #[serde(default)]
    pub active_connections: Vec<NetConnection>,
    /// Open scratch files held by this process (for live scratch linking).
    pub open_scratch_paths: Vec<String>,
    /// Number of OS threads in this process (0 when unknown).
    #[serde(default)]
    pub threads: u32,
    /// Number of open file descriptors / handles (0 when unknown).
    #[serde(default)]
    pub open_fds: u32,
}

/// Per-workspace cgroup telemetry (Linux cgroup v2, local or remote).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceCgroupStat {
    pub name: String,
    pub workspace_id: Option<String>,
    pub memory_bytes: u64,
    pub memory_max_bytes: Option<u64>,
    pub swap_bytes: u64,
    pub pids_current: u64,
    pub pids_max: Option<u64>,
    pub cpu_usage_usec: u64,
    pub oom_kills: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProcessSnapshot {
    pub processes: Vec<ProcessInfo>,
    pub cores: usize,
    /// Installed memory in bytes.
    pub total_memory: u64,
    /// The file system of the home directory.
    pub space: Option<DiskSpace>,
    /// Local physical GPUs reporting utilization or VRAM.
    pub gpus: Vec<GpuInfo>,
    /// Whether per-process network I/O telemetry is available for this snapshot.
    #[serde(default)]
    pub has_net_io: bool,
    /// Whether per-process disk I/O telemetry is available for this snapshot.
    /// `None` indicates availability was not explicitly reported.
    #[serde(default)]
    pub has_disk_io: Option<bool>,
    /// Inotify instances & watches held by tracked processes.
    pub inotify_instances: u64,
    pub inotify_watches: u64,
    /// One for each process of a daemon that listens on a port. Only Linux has them.
    pub cpu_limits: Vec<CpuLimit>,
    /// The cgroup of each contained workspace, on Linux.
    #[serde(default)]
    pub workspace_cgroups: Vec<WorkspaceCgroupStat>,
}

/// Active non-helper child process spawned by an agent, unwrapped past shell wrappers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForegroundProcess {
    pub pid: u32,
    pub name: String,
    pub args: String,
    pub started_at: i64,
}

impl ForegroundProcess {
    /// Readable single-line command line for display.
    pub fn command_line(&self) -> String {
        let name = self.name.trim();
        let args = self.args.trim();
        if args.is_empty() {
            return name.to_owned();
        }
        // Unwrap `sh -c <cmd>` / `bash -lc <cmd>` when the wrapper had no visible child process.
        if matches!(name, "sh" | "bash" | "zsh" | "fish")
            && let Some(rest) = args
                .strip_prefix("-c ")
                .or_else(|| args.strip_prefix("-lc "))
                .or_else(|| args.strip_prefix("-ec "))
        {
            let inner = rest.trim();
            if !inner.is_empty() {
                return inner.to_owned();
            }
        }
        if name.is_empty() {
            args.to_owned()
        } else {
            format!("{name} {args}")
        }
    }
}

/// Processes of one agent with the same command that have run for long.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LongRunning {
    pub agent_id: String,
    pub cwd: Option<String>,
    /// The command itself, not a shell or sandbox around it.
    pub name: String,
    pub args: String,
    /// When the oldest started, in seconds of Unix time.
    pub started_at: i64,
    pub pids: Vec<u32>,
    pub has_children: bool,
}

impl ProcessSnapshot {
    /// Most recently started active non-helper child process owned by `agent_id`, unwrapped past
    /// shell wrappers. Excludes the agent's own process, helper binaries, MCP servers, and
    /// processes started before `min_started_at` (with a small clock-skew allowance).
    pub fn agent_foreground_process(
        &self,
        agent_id: &str,
        min_started_at: Option<i64>,
    ) -> Option<ForegroundProcess> {
        if !self
            .processes
            .iter()
            .any(|p| matches!(&p.owner, Owner::Agent { id, .. } if id == agent_id))
        {
            return None;
        }
        let by_pid: HashMap<u32, &ProcessInfo> =
            self.processes.iter().map(|p| (p.pid, p)).collect();
        let mut children: HashMap<u32, Vec<&ProcessInfo>> = HashMap::new();
        for process in &self.processes {
            children.entry(process.parent).or_default().push(process);
        }
        let of_agent =
            |p: &ProcessInfo| matches!(&p.owner, Owner::Agent { id, .. } if id == agent_id);
        let mut best: Option<ForegroundProcess> = None;
        for process in &self.processes {
            if !of_agent(process) {
                continue;
            }
            if let Some(min_ts) = min_started_at
                && process.started_at > 0
                && process.started_at + 2 < min_ts
            {
                continue;
            }
            let parent = |p: &&ProcessInfo| {
                by_pid.get(&p.parent).copied().filter(|up| of_agent(up))
            };
            let above: Vec<&ProcessInfo> =
                std::iter::successors(Some(process), parent).take(64).collect();
            let program = above.last().filter(|top| {
                by_pid
                    .get(&top.parent)
                    .is_some_and(|up| up.owner == Owner::Paseo)
            });
            let is_non_command = |p: &ProcessInfo| {
                program.is_some_and(|program| p.pid == program.pid || p.is_part_of(program))
                    || p.is_mcp_server()
            };
            if is_non_command(process) || above[1..].iter().any(|up| !is_non_command(up)) {
                continue;
            }
            let below = |p: &ProcessInfo| children.get(&p.pid).map_or(&[][..], Vec::as_slice);
            let mut command = process;
            for _ in 0..8 {
                let wraps = command.is_wrapper()
                    || program.is_some_and(|program| command.is_part_of(program));
                let [only] = below(command) else { break };
                if !wraps {
                    break;
                }
                command = only;
            }
            let candidate = ForegroundProcess {
                pid: command.pid,
                name: command.name.clone(),
                args: command.args.clone(),
                started_at: process.started_at.max(command.started_at),
            };
            let replace = match &best {
                None => true,
                Some(current) => {
                    (candidate.started_at, candidate.pid) > (current.started_at, current.pid)
                }
            };
            if replace {
                best = Some(candidate);
            }
        }
        best
    }

    /// What agents started an hour or more before `now` and still runs, oldest first. Leaves out the
    /// programs of the agents and their helpers.
    pub fn long_running(&self, now: i64) -> Vec<LongRunning> {
        let by_pid: HashMap<u32, &ProcessInfo> = self.processes.iter().map(|p| (p.pid, p)).collect();
        let mut children: HashMap<u32, Vec<&ProcessInfo>> = HashMap::new();
        for process in &self.processes {
            children.entry(process.parent).or_default().push(process);
        }
        let mut found: Vec<LongRunning> = Vec::new();
        let mut index: HashMap<(&str, &str, &str), usize> = HashMap::new();
        for process in &self.processes {
            let Owner::Agent { id, cwd, .. } = &process.owner else { continue };
            if process.started_at == 0 || now - process.started_at < LONG_RUNNING_SECS {
                continue;
            }
            let of_agent = |p: &ProcessInfo| matches!(&p.owner, Owner::Agent { id: of, .. } if of == id);
            let parent = |p: &&ProcessInfo| by_pid.get(&p.parent).copied().filter(|up| of_agent(up));
            let above: Vec<&ProcessInfo> = std::iter::successors(Some(process), parent).take(64).collect();
            // The daemon starts only the program of the agent. The rest lost the parent it had.
            let program = above
                .last()
                .filter(|top| by_pid.get(&top.parent).is_some_and(|up| up.owner == Owner::Paseo));
            let is_helper = |p: &ProcessInfo| {
                program.is_some_and(|program| {
                    p.started_at - program.started_at <= HELPER_SECS
                        || p.is_part_of(program)
                        || p.is_mcp_server()
                })
            };
            if is_helper(process) || above[1..].iter().any(|up| !is_helper(up)) {
                continue;
            }
            let below = |p: &ProcessInfo| children.get(&p.pid).map_or(&[][..], Vec::as_slice);
            let mut command = process;
            for _ in 0..8 {
                let wraps = command.is_wrapper() || program.is_some_and(|program| command.is_part_of(program));
                let [only] = below(command) else { break };
                if !wraps {
                    break;
                }
                command = only;
            }
            let at = *index.entry((id, &command.name, &command.args)).or_insert_with(|| {
                found.push(LongRunning {
                    agent_id: id.clone(),
                    cwd: cwd.clone(),
                    name: command.name.clone(),
                    args: command.args.clone(),
                    started_at: process.started_at,
                    pids: Vec::new(),
                    has_children: false,
                });
                found.len() - 1
            });
            let entry = &mut found[at];
            entry.started_at = entry.started_at.min(process.started_at);
            entry.pids.push(process.pid);
            entry.has_children |= !below(process).is_empty();
        }
        found.sort_by_key(|entry| entry.started_at);
        found
    }

    /// `pid` and everything it started, parents first.
    pub(crate) fn tree(&self, pid: u32) -> Vec<&ProcessInfo> {
        let mut found: Vec<&ProcessInfo> =
            self.processes.iter().filter(|p| p.pid == pid).collect();
        let mut next = 0;
        while next < found.len() {
            let parent = found[next].pid;
            let children = self.processes.iter().filter(|p| p.parent == parent);
            let new: Vec<_> = children
                .filter(|c| found.iter().all(|f| f.pid != c.pid))
                .collect();
            found.extend(new);
            next += 1;
        }
        found
    }
}

impl ProcessInfo {
    /// Whether this runs the command of a tool call instead of being it.
    fn is_wrapper(&self) -> bool {
        matches!(self.name.as_str(), "sh" | "bash" | "zsh" | "fish" | "bwrap")
    }

    /// Whether the command names MCP, as `playwright-mcp` and `cua-driver mcp` do.
    fn is_mcp_server(&self) -> bool {
        let mut words = [&self.name, &self.args].into_iter().flat_map(|t| t.split(|c: char| !c.is_alphanumeric()));
        !self.is_wrapper() && words.any(|word| word.eq_ignore_ascii_case("mcp"))
    }

    /// Whether this is another binary of `program`, as `codex-code-mode-host` is of `codex`.
    fn is_part_of(&self, program: &Self) -> bool {
        self.name.strip_prefix(program.name.as_str()).is_some_and(|rest| rest.starts_with('-'))
    }
}

/// Ids found in a process's environment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Ids {
    agent: Option<String>,
    agent_cwd: Option<String>,
    workspace: Option<String>,
    terminal: Option<String>,
    script: Option<String>,
}

impl Ids {
    fn parse(environ: &[u8]) -> Self {
        Self::from_entries(environ.split(|b| *b == 0))
    }

    fn from_entries<'a>(entries: impl IntoIterator<Item = &'a [u8]>) -> Self {
        let mut ids = Self::default();
        let mut hexu_agent = None;
        for entry in entries {
            let Some(at) = entry.iter().position(|b| *b == b'=') else {
                continue;
            };
            let slot = match &entry[..at] {
                b"PASEO_AGENT_ID" => &mut ids.agent,
                b"HEXU_AGENT_ID" => &mut hexu_agent,
                b"PASEO_AGENT_CWD" => &mut ids.agent_cwd,
                b"PASEO_WORKSPACE_ID" => &mut ids.workspace,
                b"PASEO_TERMINAL_ID" => &mut ids.terminal,
                b"PASEO_SCRIPTNAME" | b"PASEO_SCRIPT_NAME" => &mut ids.script,
                _ => continue,
            };
            let value = String::from_utf8_lossy(&entry[at + 1..]);
            *slot = if matches!(&entry[..at], b"PASEO_AGENT_ID" | b"HEXU_AGENT_ID") {
                let id = value.trim();
                (!id.is_empty()).then(|| id.to_owned())
            } else {
                (!value.is_empty()).then(|| value.into_owned())
            };
        }
        // Resolve before comparing with the parent. Legacy children may replace only
        // the native ID while still carrying a parent's Hexu alias.
        ids.agent = ids.agent.or(hexu_agent);
        ids
    }

    /// The owner named by the ids that differ from `parent`. An id the parent also has may be left
    /// over from the shell that started the daemon.
    fn owner(&self, parent: &Self) -> Option<Owner> {
        let workspace = self.workspace.clone();
        if let Some(id) = self.agent.clone().filter(|_| self.agent != parent.agent) {
            let cwd = self.agent_cwd.clone();
            Some(Owner::Agent { id, cwd, workspace })
        } else if self.terminal.is_some() && self.terminal != parent.terminal {
            Some(Owner::Terminal { workspace })
        } else if let Some(name) = self.script.clone().filter(|_| self.script != parent.script) {
            Some(Owner::Script { workspace, name })
        } else {
            None
        }
    }
}

/// Used `/proc/<pid>/stat` fields (times in clock ticks).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Stat {
    comm: String,
    parent: u32,
    own_time: u64,
    /// Reaped children's CPU time.
    ended_children_time: u64,
    threads: u32,
    started: u64,
    resident_pages: u64,
}

fn parse_stat(text: &str) -> Option<Stat> {
    // The name is in parentheses and may hold spaces and parentheses itself.
    let (open, close) = (text.find('(')?, text.rfind(')')?);
    let fields: Vec<&str> = text.get(close + 1..)?.split_ascii_whitespace().collect();
    let number = |i: usize| fields.get(i)?.parse::<u64>().ok();
    Some(Stat {
        comm: text.get(open + 1..close)?.to_owned(),
        parent: u32::try_from(number(1)?).ok()?,
        own_time: number(11)? + number(12)?,
        ended_children_time: number(13)? + number(14)?,
        threads: number(17).and_then(|v| u32::try_from(v).ok()).unwrap_or(0),
        started: number(19)?,
        resident_pages: number(21)?,
    })
}

/// Reads `/proc/<pid>/io` (counters include reaped children).
fn parse_io(text: &str) -> Option<DiskUse> {
    let field = |name: &str| {
        let value = text.lines().find_map(|line| line.strip_prefix(name))?;
        value.trim().parse().ok()
    };
    Some(DiskUse {
        read: field("read_bytes:")?,
        written: field("write_bytes:")?,
    })
}

/// A command's program name and arguments, without control characters.
fn parse_command(cmdline: &[u8], comm: &str) -> (String, String) {
    let clean = |text: &str| -> String {
        text.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(MAX_ARGS_CHARS)
            .collect()
    };
    let text = String::from_utf8_lossy(cmdline);
    let text = text.trim_end_matches('\0');
    let (program, args) = text.split_once('\0').unwrap_or((text, ""));
    // A process that renames itself leaves one string with spaces.
    if program.is_empty() || (args.is_empty() && program.contains(' ')) {
        return (clean(comm), clean(program));
    }
    #[cfg(windows)]
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    #[cfg(not(windows))]
    let name = program.rsplit('/').next().unwrap_or(program);
    (clean(name.trim_start_matches('-')), clean(args))
}

fn is_daemon_command(name: &str, args: &str) -> bool {
    matches!(name, "paseo-daemon" | "hexu-paseo-daemon")
        || ((name.contains("paseo") || args.contains("paseo")) && DAEMON_MARKS.iter().any(|mark| args.contains(mark)))
}

/// Whether the command of `pid` starts a daemon of Paseo.
pub fn is_daemon(proc: &Path, pid: u32) -> bool {
    let cmdline = std::fs::read(proc.join(pid.to_string()).join("cmdline")).unwrap_or_default();
    let (name, args) = parse_command(&cmdline, "");
    is_daemon_command(&name, &args)
}

#[derive(Clone, Debug)]
struct Known {
    stat: Stat,
    ids: Ids,
    name: String,
    args: String,
    /// Since its start. `None` for a process without an owner, or that cannot be read.
    disk: Option<DiskUse>,
}

impl Known {
    fn is_daemon(&self) -> bool {
        is_daemon_command(&self.name, &self.args)
    }

    fn total_time(&self) -> u64 {
        self.stat.own_time + self.stat.ended_children_time
    }
}

/// Prior readings used to compute CPU deltas.
struct Sampler {
    root: PathBuf,
    /// When the system started, in seconds of Unix time.
    booted_at: Option<i64>,
    ticks_per_second: f64,
    page_size: u64,
    cores: usize,
    total_memory: u64,
    home: Option<PathBuf>,
    gpu: GpuSampler,
    #[cfg(target_os = "linux")]
    net: net_io::NetSampler,
    #[cfg(target_os = "linux")]
    detailed: bool,
    known: HashMap<u32, Known>,
    /// The open files of the processes with an owner, and when each process started.
    open_files: HashMap<u32, (u64, TrackedFdMeta)>,
    samples: u32,
    /// The cgroups of the daemons, by their path.
    groups: HashMap<String, Option<Group>>,
    sampled_at: Option<Instant>,
}

impl Sampler {
    fn new(root: PathBuf) -> Self {
        let total_memory = std::fs::read_to_string(root.join("meminfo"))
            .ok()
            .and_then(|text| {
                let line = text.lines().find_map(|l| l.strip_prefix("MemTotal:"))?;
                line.trim().trim_end_matches("kB").trim().parse::<u64>().ok()
            })
            .map_or(0, |kib| kib * 1024);
        let booted_at = std::fs::read_to_string(root.join("stat"))
            .ok()
            .and_then(|text| text.lines().find_map(|l| l.strip_prefix("btime "))?.trim().parse().ok());
        let (ticks_per_second, page_size) = system_units();
        let gpu = GpuSampler::new(root.clone());
        Self {
            root,
            booted_at,
            ticks_per_second,
            page_size,
            cores: core_count(),
            total_memory,
            home: std::env::home_dir(),
            gpu,
            #[cfg(target_os = "linux")]
            net: net_io::NetSampler::new(),
            #[cfg(target_os = "linux")]
            detailed: false,
            known: HashMap::new(),
            open_files: HashMap::new(),
            samples: 0,
            groups: HashMap::new(),
            sampled_at: None,
        }
    }

    /// Reads every process. The first call reports no CPU use.
    fn sample(&mut self, detailed: bool) -> ProcessSnapshot {
        let mut current = HashMap::new();
        let entries = std::fs::read_dir(&self.root).into_iter().flatten().flatten();
        for entry in entries {
            let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse().ok()) else {
                continue;
            };
            if let Some(known) = self.read(pid) {
                current.insert(pid, known);
            }
        }
        let owners = find_owners(&current);
        for (pid, known) in &mut current {
            if owners[pid].is_some() {
                let io = std::fs::read_to_string(self.root.join(pid.to_string()).join("io"));
                known.disk = io.ok().and_then(|text| parse_io(&text));
            }
        }
        let now = Instant::now();
        let elapsed = self.sampled_at.map(|at| now - at);
        self.sampled_at = Some(now);
        let mut snapshot = self.advance(current, &owners, elapsed, detailed);
        if detailed {
            snapshot.cpu_limits = self.cpu_limits(&snapshot.processes);
        }
        snapshot
    }

    /// The limits on the daemons, by where they listen.
    fn cpu_limits(&mut self, processes: &[ProcessInfo]) -> Vec<CpuLimit> {
        let mut found = std::mem::take(&mut self.groups);
        let mut limits = Vec::new();
        for process in processes.iter().filter(|p| p.owner == Owner::Paseo && !p.listening_ports.is_empty()) {
            let Some((path, cores)) = cpu_limit::read(&self.root, process.pid) else { continue };
            let is_daemon = |pid| self.known.get(&pid).is_some_and(Known::is_daemon);
            let known = found.remove(&path).or_else(|| self.groups.get(&path).cloned());
            let mut ask_again = false;
            let group = known.unwrap_or_else(|| {
                cpu_limit::find_group(&path, is_daemon).unwrap_or_else(|error| {
                    log::warn!("cannot tell what else runs in {path}: {error}");
                    ask_again = error.kind() == io::ErrorKind::TimedOut;
                    None
                })
            });
            if !ask_again {
                self.groups.insert(path, group.clone());
            }
            limits.push(CpuLimit { ports: process.listening_ports.clone(), cores, group });
        }
        limits
    }

    /// Whether the previous readings are recent enough to measure against.
    fn is_warm(&self, detailed: bool) -> bool {
        let interval = sampling_interval(detailed);
        self.sampled_at.is_some_and(|at| at.elapsed() < interval * 2)
    }

    fn read(&self, pid: u32) -> Option<Known> {
        let dir = self.root.join(pid.to_string());
        let stat = std::fs::read(dir.join("stat")).ok()?;
        let stat = parse_stat(&String::from_utf8_lossy(&stat))?;
        // The name changes when a process replaces its program, and the rest changes with it.
        if let Some(known) = self
            .known
            .get(&pid)
            .filter(|k| k.stat.started == stat.started && k.stat.comm == stat.comm)
        {
            return Some(Known {
                stat,
                disk: None,
                ..known.clone()
            });
        }
        let environ = std::fs::read(dir.join("environ")).unwrap_or_default();
        let cmdline = std::fs::read(dir.join("cmdline")).unwrap_or_default();
        let (name, args) = parse_command(&cmdline, &stat.comm);
        Some(Known {
            stat,
            ids: Ids::parse(&environ),
            name,
            args,
            disk: None,
        })
    }

    fn advance(
        &mut self,
        current: HashMap<u32, Known>,
        owners: &HashMap<u32, Option<Owner>>,
        elapsed: Option<Duration>,
        detailed: bool,
    ) -> ProcessSnapshot {
        let previous = std::mem::replace(&mut self.known, current);
        let ended = |pid: u32| {
            let old = previous.get(&pid)?;
            let new = self.known.get(&pid);
            new.is_none_or(|new| new.stat.started != old.stat.started)
                .then_some(old)
        };
        // What ended processes had used by the previous sample was reported then. Their counters
        // moved up to the closest process that still runs.
        let mut ended_children: HashMap<u32, (u64, DiskUse)> = HashMap::new();
        for old in previous.keys().filter_map(|&pid| ended(pid)) {
            let mut heir = old.stat.parent;
            // A sample is not atomic, so bound the walk.
            for _ in 0..64 {
                let Some(parent) = ended(heir) else { break };
                heir = parent.stat.parent;
            }
            let (time, disk) = ended_children.entry(heir).or_default();
            *time += old.total_time();
            *disk = *disk + old.disk.unwrap_or_default();
        }
        let tracked: HashMap<u32, u64> = self
            .known
            .iter()
            .filter_map(|(&pid, now)| owners.get(&pid)?.as_ref().map(|_| (pid, now.stat.started)))
            .collect();
        let gpu_snapshot = self.gpu.sample(&tracked, elapsed);
        #[cfg(target_os = "linux")]
        let net_sample = {
            // Net deltas need two consecutive detailed samples.
            let elapsed = elapsed.filter(|_| self.detailed);
            self.detailed = detailed;
            if detailed && self.root == Path::new("/proc") {
                self.net.sample(elapsed)
            } else {
                net_io::NetSample::default()
            }
        };
        #[cfg(target_os = "linux")]
        let has_net_io = net_sample.available;
        #[cfg(not(target_os = "linux"))]
        let has_net_io = false;
        let listen_inodes = if detailed { read_listening_tcp_inodes(&self.root) } else { HashMap::new() };
        let mut read_before = std::mem::take(&mut self.open_files);
        let mut open_files = HashMap::with_capacity(read_before.len());
        self.samples = self.samples.wrapping_add(1);
        let mut total_inotify_instances = 0u64;
        let mut total_inotify_watches = 0u64;
        let mut saw_disk_io = false;
        #[cfg(target_os = "linux")]
        let mut pid_inodes: Vec<(u32, u32, Vec<u64>)> = Vec::with_capacity(if detailed { tracked.len() } else { 0 });
        let mut processes: Vec<ProcessInfo> = self
            .known
            .iter()
            .filter_map(|(pid, now)| {
                let owner = owners.get(pid)?.clone()?;
                let old = previous
                    .get(pid)
                    .filter(|old| old.stat.started == now.stat.started);
                let (reported_time, reported_disk) =
                    ended_children.get(pid).copied().unwrap_or_default();
                // One that started after the previous sample has only new time and bytes.
                let used = old.map_or_else(
                    || now.total_time(),
                    |old| {
                        let own = now.stat.own_time.saturating_sub(old.stat.own_time);
                        let children = now
                            .stat
                            .ended_children_time
                            .saturating_sub(old.stat.ended_children_time);
                        own + children.saturating_sub(reported_time)
                    },
                );
                saw_disk_io |= now.disk.is_some();
                let moved = match (now.disk, old.map(|old| old.disk)) {
                    (Some(now), None) => now,
                    (Some(now), Some(Some(old))) => {
                        now.saturating_sub(old).saturating_sub(reported_disk)
                    }
                    _ => DiskUse::default(),
                };
                let seconds = elapsed.map(|elapsed| elapsed.as_secs_f64().max(0.001));
                let cpu = seconds.map_or(0.0, |seconds| {
                    100.0 * used as f64 / self.ticks_per_second / seconds
                });
                let gpu_use = gpu_snapshot.processes.get(pid).copied().unwrap_or_default();
                let fd_meta = if detailed {
                    let turn = pid.wrapping_add(self.samples);
                    let before = read_before.remove(pid).filter(|(started, _)| *started == now.stat.started);
                    let fd = match before {
                        Some((_, before)) if used == 0 && !turn.is_multiple_of(OPEN_FILES_EVERY) => before,
                        before => {
                            let counted = before.filter(|_| !turn.is_multiple_of(WATCHES_EVERY));
                            let counted = counted.map(|(_, before)| (before.inotify_instances, before.inotify_watches));
                            inspect_tracked_pid_fds(&self.root, *pid, &listen_inodes, counted)
                        }
                    };
                    #[cfg(target_os = "linux")]
                    if !fd.socket_inodes.is_empty() {
                        pid_inodes.push((*pid, now.stat.parent, fd.socket_inodes.clone()));
                    }
                    open_files.insert(*pid, (now.stat.started, fd.clone()));
                    total_inotify_instances = total_inotify_instances.saturating_add(fd.inotify_instances);
                    total_inotify_watches = total_inotify_watches.saturating_add(fd.inotify_watches);
                    fd
                } else {
                    TrackedFdMeta::default()
                };
                Some(ProcessInfo {
                    live_cwd: fd_meta.live_cwd,
                    pid: *pid,
                    parent: now.stat.parent,
                    started: now.stat.started,
                    started_at: self
                        .booted_at
                        .map_or(0, |at| at + (now.stat.started as f64 / self.ticks_per_second) as i64),
                    name: now.name.clone(),
                    args: if detailed { now.args.clone() } else { String::new() },
                    owner,
                    cpu: (cpu * 10.0).round() as f32 / 10.0,
                    memory: now.stat.resident_pages * self.page_size,
                    disk: seconds.map_or_else(DiskUse::default, |s| moved.per_second(s)),
                    net: NetUse::default(),
                    gpu: gpu_use.utilization,
                    vram: gpu_use.vram,
                    listening_ports: fd_meta.listening_ports,
                    active_connections: Vec::new(),
                    open_scratch_paths: fd_meta.open_scratch_paths,
                    threads: now.stat.threads,
                    open_fds: fd_meta.open_fds,
                })
            })
            .collect();
        #[cfg(target_os = "linux")]
        if has_net_io {
            let (net_by_pid, mut conns_by_pid) = net_io::attribute_inodes(
                &pid_inodes,
                &net_sample.inode_rates,
                &net_sample.inode_remotes,
            );
            for p in &mut processes {
                if let Some(&net) = net_by_pid.get(&p.pid) {
                    p.net = net;
                }
                if let Some(conns) = conns_by_pid.remove(&p.pid) {
                    p.active_connections = conns;
                }
            }
        }
        self.open_files = open_files;
        processes.sort_by_key(|p| p.pid);
        #[cfg(target_os = "linux")]
        let workspace_cgroups = if detailed {
            collect_linux_workspace_cgroups(&self.root, &processes)
        } else {
            Vec::new()
        };
        #[cfg(not(target_os = "linux"))]
        let workspace_cgroups = Vec::new();
        ProcessSnapshot {
            processes,
            cores: self.cores,
            total_memory: self.total_memory,
            space: self.home.as_deref().filter(|_| detailed).and_then(disk_space),
            gpus: gpu_snapshot.gpus,
            has_net_io,
            has_disk_io: elapsed.is_some().then_some(saw_disk_io),
            inotify_instances: total_inotify_instances,
            inotify_watches: total_inotify_watches,
            cpu_limits: Vec::new(),
            workspace_cgroups,
        }
    }
}

#[cfg(target_os = "linux")]
fn collect_linux_workspace_cgroups(
    proc_root: &Path,
    processes: &[ProcessInfo],
) -> Vec<WorkspaceCgroupStat> {
    let mut ws_roots: Vec<PathBuf> = Vec::new();
    for p in processes {
        if !matches!(p.owner, Owner::Paseo) {
            continue;
        }
        let Ok(cg_text) = std::fs::read_to_string(proc_root.join(p.pid.to_string()).join("cgroup"))
        else {
            continue;
        };
        let Some(rel) = cg_text
            .lines()
            .find_map(|line| line.strip_prefix("0::"))
            .map(str::trim)
        else {
            continue;
        };
        if let Some(parent) = rel.strip_suffix("/daemon") {
            let candidate = Path::new("/sys/fs/cgroup")
                .join(parent.trim_start_matches('/'))
                .join("workspaces");
            if candidate.is_dir() && !ws_roots.contains(&candidate) {
                ws_roots.push(candidate);
            }
        }
    }
    let parse_opt = |text: Option<String>| -> Option<u64> {
        let t = text?;
        let trimmed = t.trim();
        if trimmed.is_empty() || trimmed == "max" {
            None
        } else {
            trimmed.parse::<u64>().ok()
        }
    };
    let mut stats = Vec::new();
    for root in ws_roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("ws_") {
                continue;
            }
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let read_file = |f: &str| std::fs::read_to_string(dir.join(f)).ok();
            let mem_cur = read_file("memory.current");
            let pids_cur = read_file("pids.current");
            if mem_cur.is_none() && pids_cur.is_none() {
                continue;
            }
            let cpu_usage_usec = read_file("cpu.stat")
                .and_then(|s| {
                    s.lines()
                        .find_map(|l| l.strip_prefix("usage_usec "))
                        .and_then(|v| v.trim().parse::<u64>().ok())
                })
                .unwrap_or(0);
            let oom_kills = read_file("memory.events")
                .and_then(|s| {
                    s.lines()
                        .find_map(|l| l.strip_prefix("oom_kill "))
                        .and_then(|v| v.trim().parse::<u64>().ok())
                })
                .unwrap_or(0);
            stats.push(WorkspaceCgroupStat {
                name,
                workspace_id: None,
                memory_bytes: parse_opt(mem_cur).unwrap_or(0),
                memory_max_bytes: parse_opt(read_file("memory.max")),
                swap_bytes: parse_opt(read_file("memory.swap.current")).unwrap_or(0),
                pids_current: parse_opt(pids_cur).unwrap_or(0),
                pids_max: parse_opt(read_file("pids.max")),
                cpu_usage_usec,
                oom_kills,
            });
        }
    }
    stats.sort_by(|a, b| b.memory_bytes.cmp(&a.memory_bytes).then_with(|| a.name.cmp(&b.name)));
    stats
}

/// Parses `/proc/net/tcp` and `/proc/net/tcp6` for `LISTEN` (`0A`) sockets -> `inode -> port`.
fn read_listening_tcp_inodes(proc_root: &Path) -> HashMap<u64, u16> {
    let mut map = HashMap::new();
    for rel in ["net/tcp", "net/tcp6"] {
        if let Ok(text) = std::fs::read_to_string(proc_root.join(rel)) {
            parse_listening_tcp(&text, &mut map);
        }
    }
    map
}

fn parse_listening_tcp(text: &str, out: &mut HashMap<u64, u16>) {
    for line in text.lines().skip(1) {
        let mut parts = line.split_whitespace();
        let _sl = parts.next();
        let Some(local) = parts.next() else { continue };
        let _rem = parts.next();
        let Some(state) = parts.next() else { continue };
        if state != "0A" {
            continue;
        }
        let Some(inode_str) = parts.nth(5) else { continue };
        let Ok(inode) = inode_str.parse::<u64>() else { continue };
        if inode == 0 {
            continue;
        }
        if let Some((_, hex_port)) = local.rsplit_once(':')
            && let Ok(port) = u16::from_str_radix(hex_port, 16)
            && port > 0
        {
            out.insert(inode, port);
        }
    }
}

#[derive(Clone, Default)]
struct TrackedFdMeta {
    listening_ports: Vec<u16>,
    socket_inodes: Vec<u64>,
    live_cwd: Option<String>,
    open_scratch_paths: Vec<String>,
    open_fds: u32,
    inotify_instances: u64,
    inotify_watches: u64,
}

/// Inspects cwd + open fds for a single tracked agent/terminal/script PID (bounded to 512 fds).
/// `counted` holds the inotify instances and watches of an earlier look. The watches are taken from
/// there while the process has as many instances as then.
fn inspect_tracked_pid_fds(
    proc_root: &Path,
    pid: u32,
    listen_inodes: &HashMap<u64, u16>,
    counted: Option<(u64, u64)>,
) -> TrackedFdMeta {
    let mut meta = TrackedFdMeta::default();
    let pid_dir = proc_root.join(pid.to_string());
    if let Ok(cwd) = std::fs::read_link(pid_dir.join("cwd"))
        && let Some(s) = cwd.to_str()
        && s.starts_with('/')
    {
        meta.live_cwd = Some(s.to_owned());
    }
    let Ok(entries) = std::fs::read_dir(pid_dir.join("fd")) else {
        return meta;
    };
    let mut ports = HashSet::new();
    let mut socket_inodes = HashSet::new();
    let mut scratch_seen = HashSet::new();
    let mut inotify = Vec::new();
    for (idx, entry) in entries.flatten().enumerate() {
        meta.open_fds = meta.open_fds.saturating_add(1);
        if idx >= 512 {
            continue;
        }
        let Ok(target) = std::fs::read_link(entry.path()) else { continue };
        let Some(text) = target.to_str() else { continue };
        if let Some(rest) = text.strip_prefix("socket:[")
            && let Some(num) = rest.strip_suffix(']')
            && let Ok(inode) = num.parse::<u64>()
        {
            socket_inodes.insert(inode);
            if let Some(&port) = listen_inodes.get(&inode) {
                ports.insert(port);
            }
        } else if text == "anon_inode:inotify" {
            inotify.push(entry.file_name());
        } else if crate::scratch::can_be_entry(text)
            && meta.open_scratch_paths.len() < 32
            && !text.ends_with(" (deleted)")
            && scratch_seen.insert(text.to_owned())
        {
            meta.open_scratch_paths.push(text.to_owned());
        }
    }
    meta.inotify_instances = inotify.len() as u64;
    meta.inotify_watches = match counted {
        Some((instances, watches)) if instances == meta.inotify_instances => watches,
        _ => {
            let infos = inotify.iter().filter_map(|fd| std::fs::read_to_string(pid_dir.join("fdinfo").join(fd)).ok());
            infos.map(|info| info.lines().filter(|l| l.starts_with("inotify wd:")).count() as u64).sum()
        }
    };
    if !ports.is_empty() {
        let mut sorted: Vec<u16> = ports.into_iter().collect();
        sorted.sort_unstable();
        meta.listening_ports = sorted;
    }
    if !socket_inodes.is_empty() {
        meta.socket_inodes = socket_inodes.into_iter().collect();
    }
    meta
}

/// Reads the file system that holds `path`.
fn disk_space(path: &Path) -> Option<DiskSpace> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: `path` ends in a NUL byte, and `stat` is only read once it was filled in.
        let stat = unsafe {
            if libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) != 0 {
                return None;
            }
            stat.assume_init()
        };
        // The counts have 32 bits on macOS.
        #[allow(clippy::useless_conversion, reason = "they have 64 bits on Linux")]
        let (blocks, available) = (u64::from(stat.f_blocks), u64::from(stat.f_bavail));
        Some(DiskSpace {
            total: blocks.saturating_mul(stat.f_frsize),
            free: available.saturating_mul(stat.f_frsize),
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = path;
        None
    }
}

/// Whether the terminal has a shell that waits for commands and has no child process, by the proc
/// file system at `root`. Closing a terminal hangs up its shell, which passes that on to its jobs. A
/// process that left the shell stays, and does not count. False if the shell is not found.
pub fn terminal_is_idle(root: &Path, terminal_id: &str) -> bool {
    let mut shells = HashSet::new();
    let mut parents = HashSet::new();
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let read = |name: &str| std::fs::read(entry.path().join(name)).unwrap_or_default();
        let Some(stat) = parse_stat(&String::from_utf8_lossy(&read("stat"))) else {
            continue;
        };
        // Counts for programs of other users too, such as `sudo`, whose environment is not readable.
        parents.insert(stat.parent);
        if SHELLS.contains(&stat.comm.as_str())
            && Ids::parse(&read("environ")).terminal.as_deref() == Some(terminal_id)
            // Anything but an option is a script or a command to run.
            && read("cmdline").split(|b| *b == 0).skip(1).all(|arg| arg.is_empty() || arg[0] == b'-')
        {
            shells.insert(pid);
        }
    }
    !shells.is_empty() && shells.is_disjoint(&parents)
}

/// Clock ticks per second and the memory page size.
fn system_units() -> (f64, u64) {
    #[cfg(target_os = "linux")]
    // SAFETY: `sysconf` only reads its argument.
    let (ticks, page) = unsafe {
        (
            libc::sysconf(libc::_SC_CLK_TCK),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    #[cfg(not(target_os = "linux"))]
    let (ticks, page) = (100, 4096);
    (ticks.max(1) as f64, u64::try_from(page).unwrap_or(4096))
}

/// The cores of the computer. `available_parallelism` leaves out those that a CPU limit takes from
/// this process.
fn core_count() -> usize {
    #[cfg(target_os = "linux")]
    // SAFETY: `sysconf` only reads its argument.
    if let Ok(cores @ 1..) = usize::try_from(unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) }) {
        return cores;
    }
    std::thread::available_parallelism().map_or(1, usize::from)
}

/// The owner of every process: named by its own ids, or else its parent's.
fn find_owners(known: &HashMap<u32, Known>) -> HashMap<u32, Option<Owner>> {
    let own_pid = std::process::id();
    let mut owners: HashMap<u32, Option<Owner>> = HashMap::with_capacity(known.len());
    let mut chain = Vec::new();
    for &pid in known.keys() {
        // Walk up to known owner, then fill chain downward.
        let mut at = pid;
        while !owners.contains_key(&at) && !chain.contains(&at) && known.contains_key(&at) {
            chain.push(at);
            at = known[&at].stat.parent;
        }
        while let Some(pid) = chain.pop() {
            let process = &known[&pid];
            let parent = known.get(&process.stat.parent);
            let none = Ids::default();
            let owner = if process.is_daemon() || pid == own_pid {
                Some(Owner::Paseo)
            } else {
                process
                    .ids
                    .owner(parent.map_or(&none, |parent| &parent.ids))
                    .or_else(|| owners.get(&process.stat.parent).cloned().flatten())
                    .or_else(|| process.ids.owner(&none))
            };
            owners.insert(pid, owner);
        }
    }
    owners
}

#[derive(Default)]
struct SamplingState {
    policy: Option<Arc<qos::Policy>>,
    restore: Option<&'static str>,
    shutdown: bool,
    active: bool,
    collect_history: bool,
    refresh: bool,
    prefetch: bool,
}

#[derive(Default)]
struct Signal {
    history: OnceLock<history::History>,
    report: Mutex<Option<qos::Report>>,
    report_pending: AtomicBool,
    /// Set when a Flatpak could not get at the processes of the computer.
    hidden: AtomicBool,
    state: Mutex<SamplingState>,
    changed: Condvar,
}

/// Background sampler for live process views, QoS, and Manager diagnostics.
pub struct ProcessMonitor {
    pub snapshot: ProcessSnapshot,
    /// Fixed-capacity 2-minute ring buffer (60 × 2s) of recent totals for live performance graphs.
    pub history: VecDeque<PerfSample>,
    /// Fixed-capacity 15-minute coarse ring buffer (60 × ~15s) for longer trend analysis.
    pub history_15m: VecDeque<PerfSample>,
    coarse_acc: Option<PerfSample>,
    coarse_count: u8,
    /// Short per-agent/owner trend rings and session I/O totals for row sparklines & tooltips.
    pub owner_history: HashMap<String, OwnerHistory>,
    last_sample_at: Option<Instant>,
    last_sample_unix: Option<i64>,
    /// Counts changes to `snapshot`.
    pub revision: u64,
    signal: Arc<Signal>,
    worker: Option<std::thread::JoinHandle<()>>,
    pub qos: qos::Report,
    pub qos_key: Option<(u64, Option<String>, Option<String>)>,
    samples: Option<Receiver<ProcessSnapshot>>,
    prefetching: bool,
    active: bool,
    collect_history: bool,
    hostname: String,
    pub limiter: Limiter,
    #[cfg(target_os = "linux")]
    pub io_throttler: crate::io_throttle::IoThrottler,
}

impl Default for ProcessMonitor {
    fn default() -> Self {
        #[cfg(any(target_os = "macos", windows))]
        let hostname = sysinfo::System::host_name().unwrap_or_default();
        #[cfg(not(any(target_os = "macos", windows)))]
        let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
        Self {
            snapshot: ProcessSnapshot::default(),
            history: VecDeque::with_capacity(PERF_HISTORY_LEN),
            history_15m: VecDeque::with_capacity(PERF_HISTORY_LEN),
            coarse_acc: None,
            coarse_count: 0,
            owner_history: HashMap::new(),
            last_sample_at: None,
            last_sample_unix: None,
            revision: 0,
            signal: Arc::default(),
            worker: None,
            qos: Default::default(),
            qos_key: None,
            samples: None,
            prefetching: false,
            active: false,
            collect_history: false,
            hostname: hostname.trim().to_owned(),
            limiter: Limiter::default(),
            #[cfg(target_os = "linux")]
            io_throttler: crate::io_throttle::IoThrottler::default(),
        }
    }
}

impl Drop for ProcessMonitor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl ProcessMonitor {
    pub fn shutdown(&mut self) {
        self.signal.state.lock().unwrap_or_else(PoisonError::into_inner).shutdown = true;
        self.signal.changed.notify_one();
        if !crate::host::is_flatpak() && let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }

    #[inline]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    /// Whether the daemon on `hostname` starts its processes on this computer.
    pub fn runs_here(&self, hostname: &str) -> bool {
        !self.hostname.is_empty()
            && self.hostname.eq_ignore_ascii_case(hostname)
            && !self.signal.hidden.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub fn hostname(&self) -> &str {
        &self.hostname
    }

    pub fn set_qos(&mut self, policy: qos::Policy, ctx: &egui::Context) {
        self.configure_qos(Some(policy), None, ctx);
    }

    pub fn stop_qos(&mut self, reason: &'static str, ctx: &egui::Context) {
        self.configure_qos(None, Some(reason), ctx);
    }

    fn configure_qos(
        &mut self,
        policy: Option<qos::Policy>,
        restore: Option<&'static str>,
        ctx: &egui::Context,
    ) {
        let mut state = self.signal.state.lock().unwrap_or_else(PoisonError::into_inner);
        if policy.is_some() && state.policy.as_deref() == policy.as_ref() {
            return;
        }
        state.restore = state.restore.or(restore);
        state.policy = policy.map(Arc::new);
        state.refresh = true;
        drop(state);
        self.signal.changed.notify_one();
        if !cfg!(test) {
            self.start_sampler(ctx);
        }
    }

    #[cfg(test)]
    pub(crate) fn qos_restore_requested(&self) -> bool {
        let state = self.signal.state.lock().unwrap();
        state.restore.is_some() && state.policy.is_none()
    }

    pub fn poll_qos(&mut self) -> bool {
        if !self.signal.report_pending.load(Ordering::Acquire) { return false; }
        self.signal.report_pending.store(false, Ordering::Relaxed);
        let Some(report) = self.signal.report.lock().unwrap_or_else(PoisonError::into_inner).take() else {
            return false;
        };
        self.qos = report;
        self.revision += 1;
        true
    }

    pub fn recover_qos(&mut self, ctx: &egui::Context) {
        if cfg!(test) || crate::host::is_flatpak() {
            return;
        }
        if self.worker.is_some() {
            self.request_recovery();
        } else {
            self.start_sampler(ctx);
        }
    }

    /// Asks a running sampler to put back what is left over. With a policy each of its samples does so.
    fn request_recovery(&self) {
        let mut state = self.signal.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.policy.is_none() {
            state.restore.get_or_insert("Daemon connected");
            drop(state);
            self.signal.changed.notify_one();
        }
    }

    /// Starts or pauses sampling.
    pub fn set_active(&mut self, active: bool, collect_history: bool, ctx: &egui::Context) {
        if self.active == active && self.collect_history == collect_history {
            return;
        }
        self.active = active;
        self.collect_history = collect_history;
        let mut sampling = self
            .signal
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        sampling.active = active;
        sampling.collect_history = collect_history;
        sampling.refresh = false;
        drop(sampling);
        self.signal.changed.notify_one();
        if active {
            self.start_sampler(ctx);
        }
        if !active {
            self.clear();
        }
    }

    pub fn enable_diagnostics(&mut self, ctx: &egui::Context) {
        let state = self.signal.state.lock().unwrap_or_else(PoisonError::into_inner);
        self.signal.history.get_or_init(history::History::default);
        drop(state);
        self.signal.changed.notify_one();
        self.start_sampler(ctx);
    }

    #[inline]
    pub fn diagnostics(&self) -> Option<&history::History> {
        self.signal.history.get()
    }

    fn start_sampler(&mut self, ctx: &egui::Context) {
        if self.samples.is_none() {
            // A hidden window must never block a pending restore.
            let (tx, rx) = crossbeam_channel::bounded(1);
            let (signal, ctx) = (Arc::clone(&self.signal), ctx.clone());
            let spawned = std::thread::Builder::new()
                .name("paseo-processes".into())
                .spawn(move || run_sampler(&signal, &tx, &ctx));
            match spawned {
                Ok(thread) => {
                    self.worker = Some(thread);
                    self.samples = Some(rx);
                }
                Err(error) => log::warn!("cannot start the process sampler: {error}"),
            }
        }
    }

    pub(crate) fn prefetch_sample(&mut self, ctx: &egui::Context) {
        if self.active || self.prefetching || self.last_sample_at.is_some() {
            return;
        }
        self.start_sampler(ctx);
        self.prefetching = self.samples.is_some();
        let mut state = self.signal.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.prefetch = self.prefetching;
        drop(state);
        self.signal.changed.notify_one();
    }

    pub fn request_refresh(&self) {
        let mut state = self
            .signal
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.refresh = true;
        drop(state);
        self.signal.changed.notify_one();
    }

    /// Applies remote daemon RPC snapshot.
    pub fn apply_remote(&mut self, mut latest: ProcessSnapshot) {
        // The local collector already has one process per PID. Match its semantics
        // before updating any remote totals, histories, busy flags or tree rows.
        let mut seen = HashSet::with_capacity(latest.processes.len());
        latest.processes.retain(|p| seen.insert((p.pid, p.started)));
        self.record_snapshot(latest);
    }

    /// Clears snapshot & history (e.g. when switching connected hosts).
    pub fn clear(&mut self) {
        self.snapshot = ProcessSnapshot::default();
        self.prefetching = false;
        self.history.clear();
        self.history_15m.clear();
        self.coarse_acc = None;
        self.coarse_count = 0;
        self.owner_history.clear();
        self.last_sample_at = None;
        self.last_sample_unix = None;
        self.revision += 1;
    }

    /// Unix timestamp in seconds when the latest process snapshot was recorded.
    pub fn last_sample_unix(&self) -> Option<i64> {
        self.last_sample_unix
    }

    pub fn controls_io(&self) -> bool {
        #[cfg(target_os = "linux")]
        return self.io_throttler.is_active();
        #[cfg(not(target_os = "linux"))]
        false
    }

    /// Returns whether a process sample or disk limit update is queued.
    #[inline]
    pub fn has_pending(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.io_throttler.has_pending() {
            return true;
        }
        self.samples.as_ref().is_some_and(|rx| !rx.is_empty())
    }

    fn record_snapshot(&mut self, latest: ProcessSnapshot) {
        let now = Instant::now();
        self.last_sample_unix = Some(jiff::Timestamp::now().as_second());
        let dt_secs = self
            .last_sample_at
            .replace(now)
            .map_or(INTERVAL.as_secs_f64(), |prev| {
                now.saturating_duration_since(prev).as_secs_f64().clamp(0.1, 10.0)
            });
        let proc_gpu: f32 = latest.processes.iter().map(|p| p.gpu).sum();
        let proc_vram: u64 = latest.processes.iter().map(|p| p.vram).sum();
        let sample = PerfSample {
            cpu: latest.processes.iter().map(|p| p.cpu).sum(),
            memory: latest.processes.iter().map(|p| p.memory).sum(),
            disk_read: latest.processes.iter().map(|p| p.disk.read).sum(),
            disk_write: latest.processes.iter().map(|p| p.disk.written).sum(),
            net_rx: latest.processes.iter().map(|p| p.net.rx).sum(),
            net_tx: latest.processes.iter().map(|p| p.net.tx).sum(),
            has_net_io: latest.has_net_io,
            disk_space: latest.space.map(|space| (now, space)),
            gpu: summary_utilization(&latest.gpus).or_else(|| (proc_gpu > 0.0).then_some(proc_gpu)),
            vram: summary_vram(&latest.gpus)
                .map(|(used, _)| used)
                .or_else(|| (proc_vram > 0).then_some(proc_vram)),
        };
        if self.history.len() == PERF_HISTORY_LEN {
            self.history.pop_front();
        }
        self.history.push_back(sample);

        // Downsample every 8 fine samples (~15s) into the 15-minute coarse ring.
        self.coarse_acc = Some(match self.coarse_acc {
            Some(acc) => acc.merge_max(sample),
            None => sample,
        });
        self.coarse_count = self.coarse_count.saturating_add(1);
        if self.coarse_count >= 8 {
            if let Some(bucket) = self.coarse_acc.take() {
                if self.history_15m.len() == PERF_HISTORY_LEN {
                    self.history_15m.pop_front();
                }
                self.history_15m.push_back(bucket);
            }
            self.coarse_count = 0;
        }

        // Update compact per-owner trend rings and cumulative session totals.
        let mut by_owner: HashMap<String, (f32, u64, u64, f32)> = HashMap::new();
        for p in &latest.processes {
            let key = match &p.owner {
                Owner::Agent { id, .. } => format!("agent {id}"),
                Owner::Paseo => "paseo".to_owned(),
                Owner::Terminal { .. } => "agent Terminal".to_owned(),
                Owner::Script { name, .. } => format!("agent {name}"),
            };
            let acc = by_owner.entry(key).or_default();
            acc.0 += p.cpu;
            acc.1 = acc.1.saturating_add(p.disk.total());
            acc.2 = acc.2.saturating_add(p.net.total());
            acc.3 += p.gpu;
        }
        self.owner_history.retain(|k, _| by_owner.contains_key(k));
        let push_f32 = |ring: &mut VecDeque<f32>, val: f32| {
            if ring.len() == ROW_SPARKLINE_LEN {
                ring.pop_front();
            }
            ring.push_back(val);
        };
        let push_u64 = |ring: &mut VecDeque<u64>, val: u64| {
            if ring.len() == ROW_SPARKLINE_LEN {
                ring.pop_front();
            }
            ring.push_back(val);
        };
        for (key, (cpu, disk, net, gpu)) in by_owner {
            let entry = self.owner_history.entry(key).or_default();
            push_f32(&mut entry.cpu, cpu);
            push_u64(&mut entry.disk, disk);
            push_u64(&mut entry.net, net);
            push_f32(&mut entry.gpu, gpu);
            entry.total_disk = entry.total_disk.saturating_add((disk as f64 * dt_secs) as u64);
            entry.total_net = entry.total_net.saturating_add((net as f64 * dt_secs) as u64);
        }

        self.snapshot = latest;
        self.revision += 1;
    }

    /// Takes the latest sample. Returns whether there was a new one.
    pub fn poll(&mut self) -> bool {
        let Some(latest) = self.samples.as_ref().and_then(|rx| rx.try_iter().last()) else {
            return false;
        };
        if !std::mem::take(&mut self.prefetching) && !self.active {
            return false;
        }
        self.record_snapshot(latest);
        true
    }

    /// What to tell the user once a CPU limit was changed, or could not be.
    pub fn poll_cpu_limit(&mut self) -> Option<crate::toast::Toast> {
        let outcome = self.limiter.poll()?;
        if let Some((group, cores)) = outcome.applied {
            for limit in &mut self.snapshot.cpu_limits {
                if limit.group.as_ref() == Some(&group) {
                    limit.cores = cores;
                }
            }
        }
        self.revision += 1;
        self.request_refresh();
        Some(outcome.toast)
    }

    /// Asks a process and everything it started to end, and drops them from the snapshot. One that
    /// does not end is back in the next sample.
    pub fn end_tree(&mut self, pid: u32) -> io::Result<()> {
        let targets: Vec<(u32, u64)> = self
            .snapshot
            .tree(pid)
            .into_iter()
            .filter(|p| p.pid != std::process::id())
            .map(|p| (p.pid, p.started))
            .collect();
        if let Some(mut outside) = crate::host::hexu_ui() {
            outside.arg("host-end").args(targets.iter().map(|(pid, started)| format!("{pid}:{started}")));
            // Whether it worked shows in the next sample.
            std::thread::Builder::new().name("paseo-end".into()).spawn(move || match outside.status() {
                Ok(status) if status.success() => {}
                Ok(status) => log::warn!("could not end processes: {status}"),
                Err(error) => log::warn!("could not end processes: {error}"),
            })?;
        } else {
            for &(target, started) in &targets {
                match terminate(target, started) {
                    Err(error) if target == pid => return Err(error),
                    _ => {}
                }
            }
        }
        let ended: HashSet<u32> = targets.into_iter().map(|(pid, _)| pid).collect();
        self.snapshot.processes.retain(|p| !ended.contains(&p.pid));
        self.revision += 1;
        Ok(())
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[derive(Clone, Copy)]
pub enum ProcessPriority {
    #[cfg(unix)]
    CpuNice(i32),
    #[cfg(windows)]
    CpuClass(u32),
    #[cfg(windows)]
    WindowsIo(i32),
    #[cfg(target_os = "macos")]
    Background(bool),
    #[cfg(target_os = "linux")]
    DiskDefault,
    #[cfg(target_os = "linux")]
    DiskBestEffort(i32),
    #[cfg(target_os = "linux")]
    DiskIdle,
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
impl ProcessPriority {
    pub fn label(self) -> &'static str {
        match self {
            #[cfg(unix)]
            Self::CpuNice(_) => "CPU priority",
            #[cfg(windows)]
            Self::CpuClass(_) => "CPU priority",
            #[cfg(windows)]
            Self::WindowsIo(_) => "I/O priority",
            #[cfg(target_os = "macos")]
            Self::Background(_) => "Background scheduling",
            #[cfg(target_os = "linux")]
            _ => "Disk I/O priority",
        }
    }

    #[cfg(any(target_os = "macos", windows))]
    pub fn apply(self, pid: u32, started: u64) -> io::Result<()> {
        portable::set_priority(self, pid, started)
    }

    #[cfg(target_os = "linux")]
    pub fn apply(self, pid: u32, started: u64) -> io::Result<()> {
        let process = PathBuf::from(format!("/proc/{pid}"));
        let tasks = std::fs::read_dir(process.join("task"))?;
        check_process_start(&process, started)?;
        let mut first_error = None;
        for task in tasks {
            let result = task.and_then(|task| {
                let tid = task
                    .file_name()
                    .to_string_lossy()
                    .parse::<libc::pid_t>()
                    .ok()
                    .filter(|tid| *tid > 0)
                    .ok_or_else(|| io::Error::other("invalid thread ID"))?;
                // Check that the thread still belongs to this process before using its ID.
                std::fs::metadata(task.path())?;
                self.apply_to_thread(tid)
            });
            if let Err(error) = result {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    #[cfg(target_os = "linux")]
    fn apply_to_thread(self, tid: libc::pid_t) -> io::Result<()> {
        if let Self::CpuNice(nice) = self {
            // SAFETY: setpriority takes only scalar arguments.
            return if unsafe { libc::setpriority(libc::PRIO_PROCESS, tid as libc::id_t, nice) } == 0
            {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            };
        }
        const IOPRIO_WHO_PROCESS: libc::c_int = 1;
        const IOPRIO_CLASS_SHIFT: u32 = 13;
        let priority = match self {
            Self::DiskDefault => 0,
            Self::DiskBestEffort(level) => (2 << IOPRIO_CLASS_SHIFT) | level,
            Self::DiskIdle => 3 << IOPRIO_CLASS_SHIFT,
            Self::CpuNice(_) => unreachable!(),
        };
        // SAFETY: ioprio_set takes only scalar arguments.
        if unsafe { libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, tid, priority) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn check_process_start(process: &Path, started: u64) -> io::Result<()> {
    let stat = std::fs::read(process.join("stat"))?;
    if !parse_stat(&String::from_utf8_lossy(&stat)).is_some_and(|s| s.started == started) {
        return Err(io::Error::new(io::ErrorKind::NotFound, "it already ended"));
    }
    Ok(())
}

#[cfg(any(target_os = "macos", windows))]
pub(crate) use portable::terminate;

#[cfg(not(any(target_os = "macos", windows)))]
/// Sends SIGTERM to `pid` if its start time still matches `started`.
pub(crate) fn terminate(pid: u32, started: u64) -> io::Result<()> {
    check_process_start(Path::new(&format!("/proc/{pid}")), started)?;
    #[cfg(target_os = "linux")]
    {
        let pid = libc::pid_t::try_from(pid).map_err(io::Error::other)?;
        // SAFETY: `kill` takes no pointers.
        if unsafe { libc::kill(pid, libc::SIGTERM) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Whether the readings before a sample were recent enough to measure against, and the sample.
type Reading = (bool, ProcessSnapshot);

/// Ends the processes named `pid:started`.
#[cfg(target_os = "linux")]
pub fn end_listed(listed: impl Iterator<Item = String>) {
    for item in listed {
        let parts = item.split_once(':').and_then(|(pid, started)| Some((pid.parse().ok()?, started.parse().ok()?)));
        let Some((pid, started)) = parts else { continue };
        if let Err(error) = terminate(pid, started) {
            eprintln!("could not end {pid}: {error}");
        }
    }
}

/// Answers every line of the input with a [`Reading`] as JSON, for a [`HostSampler`].
#[cfg(target_os = "linux")]
pub fn serve_samples() {
    crate::perf::lower_worker_thread_priority();
    let mut sampler = Sampler::new(PathBuf::from("/proc"));
    let mut out = io::stdout().lock();
    for line in io::stdin().lines() {
        let written = line.and_then(|line| {
            let detailed = line != "history";
            let reading: Reading = (sampler.is_warm(detailed), sampler.sample(detailed));
            serde_json::to_writer(&mut out, &reading)?;
            writeln!(out)?;
            out.flush()
        });
        if written.is_err() {
            return;
        }
    }
}

/// Samples the processes of the computer from inside a Flatpak, whose `/proc` has only its own,
/// through a hexu-ui that runs outside.
struct HostSampler {
    outside: std::process::Child,
    ask: std::process::ChildStdin,
    answers: io::BufReader<std::process::ChildStdout>,
}

impl HostSampler {
    fn start(mut hexu_ui: std::process::Command) -> io::Result<Self> {
        let mut outside = hexu_ui
            .arg("host-processes")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()?;
        let (Some(ask), Some(answers)) = (outside.stdin.take(), outside.stdout.take()) else {
            return Err(io::ErrorKind::BrokenPipe.into());
        };
        Ok(Self { outside, ask, answers: io::BufReader::new(answers) })
    }

    fn read(&mut self, detailed: bool) -> io::Result<Reading> {
        self.ask.write_all(if detailed { b"\n" } else { b"history\n" })?;
        let mut line = String::new();
        self.answers.read_line(&mut line)?;
        Ok(serde_json::from_str(&line)?)
    }
}

impl Drop for HostSampler {
    fn drop(&mut self) {
        let _ = self.outside.kill();
        let _ = self.outside.wait();
    }
}

fn run_sampler(signal: &Signal, samples: &Sender<ProcessSnapshot>, ctx: &egui::Context) {
    crate::perf::lower_worker_thread_priority();
    if let Some(hexu_ui) = crate::host::hexu_ui() {
        let ran = HostSampler::start(hexu_ui)
            .and_then(|mut outside| sample_while_active(signal, samples, ctx, |detailed| outside.read(detailed)));
        if let Err(error) = ran {
            log::warn!("cannot see the processes outside the Flatpak: {error}");
            signal.hidden.store(true, Ordering::Relaxed);
            ctx.request_repaint();
            // hexu-ui frame timings remain available if the host process reader fails.
            let _ = sample_while_active(signal, samples, ctx, |_| {
                Ok((false, ProcessSnapshot::default()))
            });
        }
        return;
    }
    #[cfg(any(target_os = "macos", windows))]
    let mut sampler = portable::Sampler::new();
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut sampler = Sampler::new(PathBuf::from("/proc"));
    let _ = sample_while_active(signal, samples, ctx, |detailed| {
        Ok((sampler.is_warm(detailed), sampler.sample(detailed)))
    });
}

fn sampling_interval(detailed: bool) -> Duration {
    if detailed { INTERVAL } else { DIAGNOSTIC_INTERVAL }
}

/// Sends samples until the window is gone or `read` fails.
fn sample_while_active(
    signal: &Signal,
    samples: &Sender<ProcessSnapshot>,
    ctx: &egui::Context,
    mut read: impl FnMut(bool) -> io::Result<Reading>,
) -> io::Result<()> {
    let mut last_diagnostic = None;
    let mut sent = ProcessSnapshot::default();
    let mut engine = qos::Engine::default();
    let mut last = qos::Report::default();
    let mut publish = |report: &qos::Report| {
        if last != *report {
            last.clone_from(report);
            *signal.report.lock().unwrap_or_else(PoisonError::into_inner) = Some(report.clone());
            signal.report_pending.store(true, Ordering::Release);
            ctx.request_repaint();
        }
    };
    engine.reset("hexu started");
    publish(&engine.report);
    loop {
        let state = signal.state.lock().unwrap_or_else(PoisonError::into_inner);
        let paused = !state.active;
        let mut state = signal
            .changed
            .wait_while(state, |s| {
                !s.active && !s.prefetch && s.policy.is_none() && s.restore.is_none()
                    && !s.shutdown && signal.history.get().is_none()
            })
            .unwrap_or_else(PoisonError::into_inner);
        let shutdown = state.shutdown;
        if let Some(reason) = shutdown.then_some("hexu closed").or_else(|| state.restore.take()) {
            drop(state);
            engine.reset(reason);
            if shutdown { return Ok(()); }
            publish(&engine.report);
            continue;
        }
        let refresh = std::mem::take(&mut state.refresh);
        let prefetch = state.prefetch;
        let active = state.active;
        let collect_history = state.collect_history;
        let detailed = active || prefetch || state.policy.is_some();
        drop(state);
        if paused {
            // The window dropped its copy when it paused, so send the next sample even if equal.
            sent = ProcessSnapshot::default();
        }
        let (warm, snapshot) = read(detailed)?;
        let host_unavailable = signal.hidden.load(Ordering::Relaxed);
        if (warm || last_diagnostic.is_none() || host_unavailable)
            && let Some(history) = signal.history.get()
        {
            history.sample(Instant::now(), &mut last_diagnostic, warm, &snapshot);
        }
        let policy = {
            let mut state = signal.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.restore.is_some() || state.shutdown { continue; }
            if warm && prefetch {
                state.prefetch = false;
            }
            state.policy.clone()
        };
        if warm && detailed && let Some(policy) = policy {
            engine.sample(&snapshot, &policy, collect_history);
            publish(&engine.report);
        }
        if warm && (prefetch || active && (refresh || collect_history || snapshot != sent))
            && samples.try_send(snapshot.clone()).is_ok()
        {
            sent = snapshot;
            ctx.request_repaint();
        }
        let state = signal.state.lock().unwrap_or_else(PoisonError::into_inner);
        let pause = if warm || host_unavailable { sampling_interval(detailed) } else { WARM_UP };
        drop(
            signal
                .changed
                .wait_timeout_while(state, pause, |s| {
                    (s.active || s.prefetch || s.policy.is_some() || signal.history.get().is_some())
                        && (active || !s.active)
                        && (prefetch || !s.prefetch)
                        && !s.refresh && !s.shutdown && s.restore.is_none()
                })
                .unwrap_or_else(PoisonError::into_inner),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_record_while_the_live_sampler_has_no_subscribers() {
        let signal = Signal::default();
        let history = signal.history.get_or_init(history::History::default);
        history.record_frame(0.003);
        let (ready, recorded) = crossbeam_channel::bounded(1);
        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::scope(|scope| {
            let sampler = scope.spawn(|| {
                sample_while_active(&signal, &tx, &egui::Context::default(), |detailed| {
                    assert!(!detailed);
                    let _ = ready.try_send(());
                    Ok((true, ProcessSnapshot::default()))
                })
            });
            let recorded = recorded.recv_timeout(Duration::from_secs(5));
            signal.state.lock().unwrap().shutdown = true;
            signal.changed.notify_one();
            sampler.join().unwrap().unwrap();
            recorded.expect("an inactive live view must still record history");
        });
        let now = jiff::Timestamp::now().as_second();
        let data = history::History::report(Some(history), now, history::WINDOW_SEC, None, 5);
        assert_eq!(data["sampleCount"], 1);
        assert_eq!(data["peaks"]["frameTime"]["value"], 3.0);
        assert!(rx.is_empty());
    }

    #[test]
    fn recurring_background_qos_reports_do_not_show_toasts() {
        let ctx = egui::Context::default();
        let mut app = crate::state::AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            crate::theme::ThemeKind::PaseoDark,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        app.connection = crate::state::ConnectionState::Connected(crate::protocol::ServerInfo {
            hostname: app.processes.hostname().to_owned(),
            ..Default::default()
        });
        app.config.experimental_resource_qos = true;
        app.config.auto_optimize = true;
        for error in [
            Some(qos::CPU_LIMIT_NOTICE),
            Some(qos::CPU_LIMIT_NOTICE),
            None,
            Some(qos::CPU_LIMIT_NOTICE),
            Some("QoS unavailable"),
            Some("QoS unavailable"),
        ] {
            let report = qos::Report { error: error.map(str::to_owned), ..Default::default() };
            let signal = &app.processes.signal;
            *signal.report.lock().unwrap() = Some(report);
            signal.report_pending.store(true, Ordering::Release);
            app.sync_resource_qos(&ctx);
            assert_eq!(app.processes.qos.error.as_deref(), error);
            assert!(app.toast.is_none());
        }
    }

    #[test]
    fn a_recovery_leaves_a_running_policy_alone() {
        let ctx = egui::Context::default();
        let mut monitor = ProcessMonitor::default();
        monitor.set_qos(qos::Policy::default(), &ctx);
        monitor.request_recovery();
        assert_eq!(monitor.signal.state.lock().unwrap().restore, None);
        monitor.stop_qos("Auto-optimize turned off", &ctx);
        monitor.signal.state.lock().unwrap().restore = None;
        monitor.request_recovery();
        assert!(monitor.qos_restore_requested());
    }

    fn process(parent: u32, own: u64, ended_children: u64, env: &str, command: &str) -> Known {
        let (name, args) = parse_command(command.replace(' ', "\0").as_bytes(), "comm");
        Known {
            stat: Stat {
                comm: "comm".into(),
                parent,
                own_time: own,
                ended_children_time: ended_children,
                threads: 1,
                started: 7,
                resident_pages: 1,
            },
            ids: Ids::parse(env.replace(' ', "\0").as_bytes()),
            name,
            args,
            disk: None,
        }
    }

    fn agent(id: &str) -> Option<Owner> {
        Some(Owner::Agent {
            id: id.into(),
            cwd: None,
            workspace: None,
        })
    }

    #[test]
    fn stat_fields_survive_an_odd_name() {
        let line = "42 (a) b (c) S 7 42 42 0 -1 4194304 1 2 3 4 100 20 30 4 20 0 9 0 5555 1000 250 18446744073709551615";
        let stat = parse_stat(line).expect("parses");
        assert_eq!(stat.comm, "a) b (c");
        assert_eq!(stat.parent, 7);
        assert_eq!((stat.own_time, stat.ended_children_time), (120, 34));
        assert_eq!((stat.started, stat.resident_pages), (5555, 250));
        assert_eq!(parse_stat("42 (cut) S 7"), None);
    }

    #[test]
    fn commands_split_into_name_and_arguments() {
        let split = |bytes: &[u8]| parse_command(bytes, "comm");
        assert_eq!(split(b"/usr/bin/bun\0run\0a\x1bb\0"), ("bun".into(), "run a b".into()));
        assert_eq!(split(b"-zsh\0"), ("zsh".into(), String::new()));
        assert_eq!(split(b"nginx: worker"), ("comm".into(), "nginx: worker".into()));
        assert_eq!(split(b""), ("comm".into(), String::new()));
    }

    #[test]
    fn aliases_name_one_native_owner_before_parent_comparison() {
        for env in [
            "PASEO_AGENT_ID=a",
            "HEXU_AGENT_ID=a",
            "HEXU_AGENT_ID=a PASEO_AGENT_ID=a",
            "HEXU_AGENT_ID=old PASEO_AGENT_ID=a",
            "PASEO_AGENT_ID=a HEXU_AGENT_ID=old",
            "PASEO_AGENT_ID= HEXU_AGENT_ID=a",
        ] {
            let ids = Ids::parse(env.replace(' ', "\0").as_bytes());
            assert_eq!(ids.owner(&Ids::default()), agent("a"), "{env}");
            assert_eq!(ids.owner(&Ids::parse(b"HEXU_AGENT_ID=a")), None);
        }
        assert_eq!(Ids::parse(b"HEXU_AGENT_ID= \0PASEO_AGENT_ID=").owner(&Ids::default()), None);
    }

    #[test]
    fn aliases_do_not_leak_across_daemon_terminal_and_subagent_boundaries() {
        let known = HashMap::from([
            (10, process(1, 0, 0, "PASEO_AGENT_ID=old HEXU_AGENT_ID=old", "hexu-paseo-daemon")),
            (11, process(10, 0, 0, "HEXU_AGENT_ID=old", "helper")),
            (12, process(10, 0, 0, "HEXU_AGENT_ID=old PASEO_TERMINAL_ID=t", "sh")),
            (13, process(10, 0, 0, "HEXU_AGENT_ID=first", "worker")),
            (14, process(13, 0, 0, "HEXU_AGENT_ID=first PASEO_AGENT_ID=second", "worker")),
            (15, process(14, 0, 0, "", "helper")),
        ]);
        let owners = find_owners(&known);
        assert_eq!(owners[&11], Some(Owner::Paseo));
        assert_eq!(owners[&12], Some(Owner::Terminal { workspace: None }));
        assert_eq!(owners[&13], agent("first"));
        assert_eq!(owners[&14], agent("second"));
        assert_eq!(owners[&15], agent("second"));
    }

    #[test]
    fn children_belong_to_the_agent_that_started_them() {
        let known = HashMap::from([
            (1, process(0, 0, 0, "", "init")),
            (10, process(1, 0, 0, "", "paseo-bun daemon run")),
            (20, process(10, 0, 0, "PASEO_AGENT_ID=a PASEO_WORKSPACE_ID=ws-1", "claude")),
            (21, process(20, 0, 0, "PASEO_AGENT_ID=a PASEO_WORKSPACE_ID=ws-1", "zsh")),
            // Its environment was cleared, or cannot be read.
            (22, process(21, 0, 0, "", "cargo")),
            // Its parent ended.
            (30, process(1, 0, 0, "PASEO_AGENT_ID=b", "vite")),
            (40, process(1, 0, 0, "", "firefox")),
        ]);
        let owners = find_owners(&known);
        let agent_a = Some(Owner::Agent {
            id: "a".into(),
            cwd: None,
            workspace: Some("ws-1".into()),
        });
        assert_eq!(owners[&10], Some(Owner::Paseo));
        assert_eq!(owners[&20], agent_a);
        assert_eq!(owners[&22], agent_a);
        assert_eq!(owners[&30], agent("b"));
        assert_eq!(owners[&40], None);
    }

    #[test]
    fn the_command_of_a_service_tells_whether_it_runs_the_daemon() {
        let is_daemon = |command: &str| {
            let (name, args) = parse_command(command.replace(' ', "\0").as_bytes(), "comm");
            is_daemon_command(&name, &args)
        };
        assert!(is_daemon("node --disable-warning=DEP0040 /usr/lib/node_modules/.bin/paseo daemon run --home /home/me/.paseo"));
        assert!(is_daemon("/usr/bin/paseo-bun daemon run"));
        assert!(is_daemon("/home/me/.local/opt/hexu/v1/paseo-daemon"));
        // They can have a daemon among their children.
        assert!(!is_daemon("/usr/bin/konsole"));
        assert!(!is_daemon("tmux new-session -s paseo"));
    }

    #[test]
    fn ids_inherited_from_the_daemon_do_not_name_an_owner() {
        let stale = "PASEO_AGENT_ID=old";
        let known = HashMap::from([
            (10, process(1, 0, 0, stale, "paseo-bun daemon run")),
            (11, process(10, 0, 0, stale, "language-server")),
            (
                12,
                process(
                    10,
                    0,
                    0,
                    "PASEO_AGENT_ID=old PASEO_TERMINAL_ID=t PASEO_WORKSPACE_ID=w",
                    "zsh",
                ),
            ),
            (13, process(10, 0, 0, "PASEO_AGENT_ID=new", "claude")),
        ]);
        let owners = find_owners(&known);
        assert_eq!(owners[&11], Some(Owner::Paseo));
        assert_eq!(
            owners[&12],
            Some(Owner::Terminal {
                workspace: Some("w".into())
            })
        );
        assert_eq!(owners[&13], agent("new"));
    }

    #[test]
    fn cpu_counts_short_lived_children_once() {
        let mut sampler = Sampler::new(PathBuf::from("/nonexistent"));
        sampler.ticks_per_second = 100.0;
        let env = "PASEO_AGENT_ID=a";
        let first = HashMap::from([
            (20, process(1, 100, 0, env, "cargo")),
            (21, process(20, 60, 0, env, "rustc")),
        ]);
        advance(&mut sampler, first, None);
        // 21 ran for 40 more ticks and ended. Another child came and went in between with 100.
        let second = HashMap::from([(20, process(1, 110, 200, env, "cargo"))]);
        let snapshot = advance(&mut sampler, second, Some(1));
        assert_eq!(snapshot.processes.len(), 1);
        assert_eq!(snapshot.processes[0].cpu, 150.0);
    }

    #[test]
    fn a_chain_that_ends_at_once_is_not_counted_again() {
        let mut sampler = Sampler::new(PathBuf::from("/nonexistent"));
        sampler.ticks_per_second = 100.0;
        let env = "PASEO_AGENT_ID=a";
        let first = HashMap::from([
            (20, process(1, 0, 0, env, "claude")),
            (21, process(20, 10, 0, env, "cargo")),
            (22, process(21, 900, 0, env, "rustc")),
        ]);
        advance(&mut sampler, first, None);
        let second = HashMap::from([(20, process(1, 0, 930, env, "claude"))]);
        let snapshot = advance(&mut sampler, second, Some(1));
        assert_eq!(snapshot.processes[0].cpu, 20.0);
    }

    fn advance(
        sampler: &mut Sampler,
        current: HashMap<u32, Known>,
        seconds: Option<u64>,
    ) -> ProcessSnapshot {
        let owners = find_owners(&current);
        sampler.advance(current, &owners, seconds.map(Duration::from_secs), true)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn live_samples_read_idle_files_in_turns_and_history_skips_them() {
        let root = std::env::temp_dir().join(format!("hexu-ui-open-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let watch = |pid: u32, fd: u32| {
            let dir = root.join(format!("{pid}/fd"));
            std::fs::create_dir_all(&dir).expect("a folder");
            std::os::unix::fs::symlink("anon_inode:inotify", dir.join(fd.to_string())).expect("a file");
        };
        let mut sampler = Sampler::new(root.clone());
        let mut sample = |busy: u64| {
            let idle = process(1, 5, 0, "PASEO_AGENT_ID=a", "claude");
            let busy = process(1, busy, 0, "PASEO_AGENT_ID=a", "claude");
            advance(&mut sampler, HashMap::from([(10, idle), (11, busy)]), Some(2)).inotify_instances
        };
        watch(10, 3);
        watch(11, 3);
        assert_eq!(sample(5), 2, "a new process is read at once");
        watch(11, 4);
        assert_eq!(sample(6), 3, "and so is a busy one");
        watch(10, 4);
        let seen: Vec<u64> = (0..OPEN_FILES_EVERY).map(|_| sample(6)).collect();
        assert_eq!(seen, [3, 3, 4, 4, 4], "an idle one when its turn comes");
        sampler.ticks_per_second = 100.0;
        let next = HashMap::from([
            (10, process(1, 105, 0, "PASEO_AGENT_ID=a", "claude")),
            (11, process(1, 106, 0, "PASEO_AGENT_ID=a", "claude")),
        ]);
        let owners = find_owners(&next);
        let history = sampler.advance(next.clone(), &owners, Some(Duration::from_secs(2)), false);
        assert_eq!(history.inotify_instances, 0);
        assert_eq!(history.processes[0].cpu, 50.0);
        assert_eq!(advance(&mut sampler, next, Some(2)).inotify_instances, 4);
        std::fs::remove_dir_all(&root).expect("the folder goes");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn watches_are_counted_when_their_turn_comes_or_files_are_opened() {
        let root = std::env::temp_dir().join(format!("hexu-ui-watches-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (fd, info) = (root.join("10/fd"), root.join("10/fdinfo"));
        for dir in [&fd, &info] {
            std::fs::create_dir_all(dir).expect("a folder");
        }
        let watch = |name: &str, watches: usize| {
            let _ = std::os::unix::fs::symlink("anon_inode:inotify", fd.join(name));
            std::fs::write(info.join(name), "pos:\t0\n".to_owned() + &"inotify wd:1\n".repeat(watches)).expect("a file");
        };
        let mut sampler = Sampler::new(root.clone());
        let mut time = 0;
        let mut sample = || {
            time += 1;
            let busy = process(1, time, 0, "PASEO_AGENT_ID=a", "claude");
            advance(&mut sampler, HashMap::from([(10, busy)]), Some(2)).inotify_watches
        };
        watch("3", 2);
        assert_eq!(sample(), 2);
        watch("3", 5);
        // Process 10 has its turn in the fifth sample.
        assert_eq!([sample(), sample(), sample(), sample()], [2, 2, 2, 5]);
        watch("4", 1);
        assert_eq!(sample(), 6, "a new instance is counted at once");
        std::fs::remove_dir_all(&root).expect("the folder goes");
    }

    #[test]
    fn disk_use_counts_ended_children_once() {
        let mut sampler = Sampler::new(PathBuf::from("/nonexistent"));
        let with_disk = |parent, read, written| Known {
            disk: Some(DiskUse { read, written }),
            ..process(parent, 0, 0, "PASEO_AGENT_ID=a", "cargo")
        };
        let first = HashMap::from([(20, with_disk(1, 100, 0)), (21, with_disk(20, 0, 600))]);
        let snapshot = advance(&mut sampler, first, None);
        assert!(snapshot.processes.iter().all(|p| p.disk == DiskUse::default()));
        // 21 wrote 400 more bytes and ended, which moved all of its 1000 to its parent. 22 is new.
        let second = HashMap::from([(20, with_disk(1, 300, 1000)), (22, with_disk(20, 0, 50))]);
        let snapshot = advance(&mut sampler, second, Some(2));
        let disk: Vec<_> = snapshot.processes.iter().map(|p| p.disk).collect();
        let expected = [(100, 200), (0, 25)].map(|(read, written)| DiskUse { read, written });
        assert_eq!(disk, expected);
        // Newly readable process has no rate yet.
        let unread = HashMap::from([(20, process(1, 0, 0, "PASEO_AGENT_ID=a", "cargo"))]);
        advance(&mut sampler, unread, Some(1));
        let third = HashMap::from([(20, with_disk(1, 300, 9000))]);
        let snapshot = advance(&mut sampler, third, Some(1));
        assert_eq!(snapshot.processes[0].disk, DiskUse::default());
    }

    #[test]
    fn disk_counters_leave_out_cached_reads_and_cancelled_writes() {
        let io = "rchar: 9\nwchar: 8\nsyscr: 7\nsyscw: 6\nread_bytes: 4096\nwrite_bytes: 8192\ncancelled_write_bytes: 1\n";
        let expected = DiskUse {
            read: 4096,
            written: 8192,
        };
        assert_eq!(parse_io(io), Some(expected));
        assert_eq!(parse_io(""), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_file_system_of_a_path_has_a_size() {
        let space = disk_space(Path::new("/")).expect("the root is mounted");
        assert!(space.total > 0 && space.free <= space.total);
        assert_eq!(disk_space(Path::new("/nonexistent/path")), None);
    }

    #[test]
    fn a_terminal_is_idle_while_its_shell_has_no_child() {
        let root = std::env::temp_dir().join(format!("hexu-ui-idle-terminal-{}", std::process::id()));
        let idle = |processes: &[(u32, u32, &str, &str, Option<&str>)]| {
            let _ = std::fs::remove_dir_all(&root);
            for (pid, parent, comm, cmdline, terminal) in processes {
                let dir = root.join(pid.to_string());
                std::fs::create_dir_all(&dir).expect("a folder");
                let stat = format!("{pid} ({comm}) S {parent}{}", " 0".repeat(20));
                std::fs::write(dir.join("stat"), stat).expect("stat");
                std::fs::write(dir.join("cmdline"), cmdline.replace(' ', "\0") + "\0").expect("cmdline");
                if let Some(terminal) = terminal {
                    let environ = format!("HOME=/\0PASEO_TERMINAL_ID={terminal}\0");
                    std::fs::write(dir.join("environ"), environ).expect("environ");
                }
            }
            terminal_is_idle(&root, "t1")
        };
        let shell = (10, 1, "zsh", "-zsh", Some("t1"));
        assert!(idle(&[shell]));
        assert!(idle(&[(10, 1, "bash", "/bin/bash -l", Some("t1"))]));
        // Work in another terminal, and a process that left the shell.
        assert!(idle(&[shell, (20, 1, "zsh", "zsh", Some("t2")), (21, 20, "vim", "vim", Some("t2"))]));
        assert!(idle(&[shell, (11, 1, "ssh-agent", "ssh-agent", Some("t1"))]));

        assert!(!idle(&[shell, (11, 10, "cargo", "cargo build", Some("t1"))]));
        assert!(!idle(&[shell, (11, 10, "sudo", "sudo pacman -Syu", None)]), "an unreadable environment");
        assert!(!idle(&[(10, 1, "vim", "vim", Some("t1"))]), "a program instead of the shell");
        assert!(!idle(&[(10, 1, "bash", "bash build.sh", Some("t1"))]), "a script");
        assert!(!idle(&[(20, 1, "zsh", "zsh", Some("t2"))]), "a terminal that is not found");
        std::fs::remove_dir_all(&root).expect("the folder goes");
        assert!(!terminal_is_idle(&root, "t1"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn long_running_leaves_out_agents_and_their_helpers() {
        const NOW: i64 = 100_000;
        let info = |pid: u32, parent: u32, hours: f64, owner: Owner, command: &str| {
            let (name, args) = command.split_once(' ').unwrap_or((command, ""));
            ProcessInfo {
                live_cwd: None,
                pid,
                parent,
                started: u64::from(pid) * 10,
                started_at: NOW - (hours * 3600.0) as i64,
                name: name.into(),
                args: args.into(),
                owner,
                cpu: 0.0,
                memory: 0,
                disk: DiskUse::default(),
                net: NetUse::default(),
                gpu: 0.0,
                vram: 0,
                listening_ports: Vec::new(),
                active_connections: Vec::new(),
                open_scratch_paths: Vec::new(),
                threads: 0,
                open_fds: 0,
            }
        };
        let of = |id: &str| Owner::Agent { id: id.into(), cwd: None, workspace: None };
        let terminal = Owner::Terminal { workspace: None };
        let snapshot = ProcessSnapshot {
            processes: vec![
                info(10, 1, 20.0, Owner::Paseo, "paseo daemon run"),
                info(20, 10, 9.0, of("a"), "claude"),
                info(21, 20, 8.999, of("a"), "node playwright-mcp"),
                // The browser of an MCP server came later than the server.
                info(22, 21, 5.0, of("a"), "chrome"),
                info(23, 22, 5.0, of("a"), "chrome --type=gpu"),
                info(24, 20, 2.0, of("a"), "zsh -c eval"),
                info(25, 24, 2.0, of("a"), "bun serve.ts"),
                info(26, 20, 0.9, of("a"), "zsh -c cargo"),
                // Codex starts these when it needs them.
                info(27, 20, 6.0, of("a"), "node bin/rea mcp"),
                info(28, 20, 1.5, of("a"), "zsh -c 'tail -f mcp.log'"),
                info(30, 10, 9.0, of("b"), "codex"),
                info(31, 30, 8.0, of("b"), "codex-linux-sandbox --policy"),
                info(32, 31, 8.0, of("b"), "bwrap --as-pid-1"),
                info(33, 32, 8.0, of("b"), "codex-linux-sandbox --launcher"),
                info(34, 33, 8.0, of("b"), "blender -b"),
                info(40, 1, 7.0, of("gone"), "dbus-daemon --nofork"),
                info(41, 1, 6.0, of("gone"), "dbus-daemon --nofork"),
                info(50, 10, 9.0, terminal, "zsh"),
            ],
            ..ProcessSnapshot::default()
        };
        let found = snapshot.long_running(NOW);
        let found: Vec<_> = found
            .iter()
            .map(|e| {
                let hours = (NOW - e.started_at) / 3600;
                (e.agent_id.as_str(), e.name.as_str(), e.pids.clone(), hours, e.has_children)
            })
            .collect();
        assert_eq!(
            found,
            [
                ("b", "blender", vec![32], 8, true),
                ("gone", "dbus-daemon", vec![40, 41], 7, false),
                ("a", "chrome", vec![22], 5, true),
                ("a", "bun", vec![24], 2, true),
                ("a", "zsh", vec![28], 1, false),
            ]
        );
    }

    #[test]
    fn a_real_process_is_found_and_ended() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("PASEO_AGENT_ID", "test-agent")
            .spawn()
            .expect("sleep starts");
        let mut monitor = ProcessMonitor::default();
        // The child is a copy of this test until it has become `sleep`, which has its name before its
        // environment.
        let deadline = Instant::now() + Duration::from_secs(5);
        let found = loop {
            monitor.snapshot = Sampler::new(PathBuf::from("/proc")).sample(true);
            let found = monitor
                .snapshot
                .processes
                .iter()
                .find(|p| p.pid == child.id() && p.name == "sleep")
                .cloned();
            let is_ready = found.as_ref().is_some_and(|p| Some(&p.owner) == agent("test-agent").as_ref());
            if is_ready || Instant::now() > deadline {
                break found;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let result = monitor.end_tree(child.id());
        if result.is_err() {
            let _ = child.kill();
        }
        let status = child.wait().expect("the child ends");
        let found = found.expect("the sampler sees the child");
        assert_eq!(Some(found.owner), agent("test-agent"));
        assert_eq!(found.args, "30");
        let age = jiff::Timestamp::now().as_second() - found.started_at;
        assert!((-2..60).contains(&age), "{age}");
        result.expect("the child can be ended");
        assert!(!status.success());
        assert!(monitor.snapshot.processes.iter().all(|p| p.pid != found.pid));
    }

    #[test]
    fn samples_that_nobody_reads_do_not_pile_up() {
        let mut monitor = ProcessMonitor::default();
        monitor.set_active(true, true, &egui::Context::default());
        let samples = monitor.samples.as_ref().expect("the sampler runs");
        assert_eq!(samples.capacity(), Some(1));
        monitor.set_active(false, false, &egui::Context::default());
    }

    #[test]
    fn parses_listening_tcp_sockets_from_proc_net() {
        let sample = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1A6F 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 123456 1 00000000
   1: 0100007F:0BB8 00000000:0000 01 00000000:00000000 00:00000000 00000000  1000        0 654321 1 00000000
";
        let mut map = HashMap::new();
        parse_listening_tcp(sample, &mut map);
        assert_eq!(map.get(&123456), Some(&6767));
        assert!(!map.contains_key(&654321));
    }

    #[test]
    fn agent_foreground_process_unwraps_shell_and_excludes_helpers_and_mcp() {
        let info = |pid: u32, parent: u32, started_at: i64, owner: Owner, cmd: &str| {
            let (name, args) = cmd.split_once(' ').unwrap_or((cmd, ""));
            ProcessInfo {
                live_cwd: None,
                pid,
                parent,
                started: 0,
                started_at,
                name: name.into(),
                args: args.into(),
                owner,
                cpu: 0.0,
                memory: 0,
                disk: DiskUse::default(),
                net: NetUse::default(),
                gpu: 0.0,
                vram: 0,
                listening_ports: Vec::new(),
                active_connections: Vec::new(),
                open_scratch_paths: Vec::new(),
                threads: 0,
                open_fds: 0,
            }
        };
        let of = |id: &str| Owner::Agent { id: id.into(), cwd: None, workspace: None };
        let snapshot = ProcessSnapshot {
            processes: vec![
                info(10, 1, 1000, Owner::Paseo, "paseo"),
                info(20, 10, 1001, of("a"), "codex"),
                info(21, 20, 1002, of("a"), "codex-code-mode-host"),
                info(22, 20, 1003, of("a"), "playwright-mcp --port 9"),
                // Pre-turn command (started at 1050, before turn start 1100)
                info(23, 20, 1050, of("a"), "old-task"),
                // Current-turn shell wrapper -> cargo test --locked
                info(24, 20, 1105, of("a"), "bash -lc cargo test --locked"),
                info(25, 24, 1105, of("a"), "cargo test --locked"),
            ],
            ..ProcessSnapshot::default()
        };

        let found = snapshot
            .agent_foreground_process("a", Some(1100))
            .expect("should find unwrapped foreground command");
        assert_eq!(found.pid, 25);
        assert_eq!(found.name, "cargo");
        assert_eq!(found.args, "test --locked");
        assert_eq!(found.command_line(), "cargo test --locked");
        assert_eq!(found.started_at, 1105);

        // Without child process, wrapper `bash -lc ...` still yields readable command_line.
        let wrapper_only = ForegroundProcess {
            pid: 24,
            name: "bash".into(),
            args: "-lc cargo test --locked".into(),
            started_at: 1105,
        };
        assert_eq!(wrapper_only.command_line(), "cargo test --locked");

        // No matching processes for another agent -> None.
        assert!(snapshot.agent_foreground_process("other", Some(1100)).is_none());
    }
}
