//! Multi-filesystem, kernel storage I/O, and Git worktree telemetry.
//!
//! Reads unprivileged Linux `/sys/fs/*`, `/sys/block/*`, and `/proc/*` pseudo-files directly
//! without spawning subprocesses, and stays completely idle (zero threads, zero syscalls) while
//! the Resources Filesystem/Suggestions views are not shown.

#[cfg(not(target_arch = "wasm32"))]
use crate::paseo_tables;
use crate::places::{self, Places};
use crate::sidebar_tree::normalize_folder_path;
use crate::state::{AppState, ConnectionState};
use crossbeam_channel::{Receiver, Sender};
#[cfg(not(target_arch = "wasm32"))]
use rusqlite::{Connection, OpenFlags};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use crate::time::{Duration, Instant};
use std::time::{SystemTime, UNIX_EPOCH};

const FAST_INTERVAL: Duration = Duration::from_secs(2);
const SLOW_INTERVAL: Duration = Duration::from_secs(10);
const WARM_UP: Duration = Duration::from_millis(500);
const WORKTREE_INTERVAL: Duration = Duration::from_secs(60);
const SLOW_MOUNT_THRESHOLD: Duration = Duration::from_millis(250);
const SLOW_MOUNT_BACKOFF: Duration = Duration::from_secs(60);
pub const SPARKLINE_COUNT: usize = 24;
pub const FS_GRAPH_HISTORY_LEN: usize = 60;
const STALE_SECS: i64 = 7 * 86_400;
const ACTIVE_SECS: i64 = 86_400;

/// Health level for a filesystem or kernel storage subsystem.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum HealthLevel {
    #[default]
    Ok,
    Warn,
    Crit,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FsHealth {
    pub level: HealthLevel,
    pub label: String,
    pub reason: String,
}

impl FsHealth {
    pub fn ok(label: impl Into<String>, reason: impl Into<String>) -> Self {
        Self { level: HealthLevel::Ok, label: label.into(), reason: reason.into() }
    }

    pub fn warn(label: impl Into<String>, reason: impl Into<String>) -> Self {
        Self { level: HealthLevel::Warn, label: label.into(), reason: reason.into() }
    }

    pub fn crit(label: impl Into<String>, reason: impl Into<String>) -> Self {
        Self { level: HealthLevel::Crit, label: label.into(), reason: reason.into() }
    }

    /// Whether it is about the free space and nothing else.
    pub fn is_about_space(&self) -> bool {
        self.label == FULL || self.label == TIGHT
    }
}

const FULL: &str = "Full";
const TIGHT: &str = "Tight";

/// A single bar in a commit / TXG latency sparkline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SparkBar {
    /// `0.0..=1.0` normalized logarithmic bar height.
    pub height: f32,
    pub level: Option<HealthLevel>,
    pub ms: Option<u64>,
    pub latest: bool,
}

/// Builds `max_bars` logarithmic sparkline bars (thresholds: 150 ms warn, 500 ms crit).
pub fn sparkline_bars(samples: &[u64], max_bars: usize) -> Vec<SparkBar> {
    let take = samples.len().min(max_bars);
    let tail = &samples[samples.len() - take..];
    let pad = max_bars.saturating_sub(take);
    let scale = tail.iter().copied().max().unwrap_or(0).max(500) as f64;
    let denom = (1.0 + scale).log10();
    let mut out = Vec::with_capacity(max_bars);
    for _ in 0..pad {
        out.push(SparkBar { height: 0.12, level: None, ms: None, latest: false });
    }
    for (idx, &ms) in tail.iter().enumerate() {
        let norm = if denom > 0.0 { ((1.0 + ms as f64).log10() / denom) as f32 } else { 0.0 };
        let level = if ms >= 500 {
            HealthLevel::Crit
        } else if ms >= 150 {
            HealthLevel::Warn
        } else {
            HealthLevel::Ok
        };
        out.push(SparkBar {
            height: norm.clamp(0.15, 1.0),
            level: Some(level),
            ms: Some(ms),
            latest: idx + 1 == tail.len(),
        });
    }
    out
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PsiIo {
    pub some_avg10: f32,
    pub some_avg60: f32,
    pub some_avg300: f32,
    pub full_avg10: f32,
    pub full_avg60: f32,
    pub full_avg300: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KernelMem {
    pub dirty_bytes: u64,
    pub writeback_bytes: u64,
    pub slab_reclaimable_bytes: u64,
    pub slab_unreclaimable_bytes: u64,
    pub swap_total_bytes: u64,
    pub swap_used_bytes: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SwapZramStats {
    pub swap_total_bytes: u64,
    pub swap_used_bytes: u64,
    pub swap_in_bps: u64,
    pub swap_out_bps: u64,
    pub oom_kills: u64,
    pub oom_kills_delta: u64,
    pub zram_orig_bytes: u64,
    pub zram_compr_bytes: u64,
    pub zram_mem_used_bytes: u64,
}

impl SwapZramStats {
    pub fn zram_ratio(&self) -> Option<f32> {
        (self.zram_orig_bytes > 0 && self.zram_compr_bytes > 0)
            .then(|| (self.zram_orig_bytes as f64 / self.zram_compr_bytes as f64) as f32)
    }

    pub fn swap_used_pct(&self) -> f32 {
        if self.swap_total_bytes == 0 {
            0.0
        } else {
            (self.swap_used_bytes as f64 / self.swap_total_bytes as f64 * 100.0) as f32
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NvmeHealth {
    pub ctrl: String,
    pub model: String,
    pub temp_c: Option<i32>,
    pub temp_warn_c: Option<i32>,
    pub temp_crit_c: Option<i32>,
    pub temp_alarm: bool,
    pub link_speed: String,
    pub link_width: String,
}

impl NvmeHealth {
    pub fn link_label(&self) -> String {
        if !self.link_speed.is_empty() && !self.link_width.is_empty() {
            let short = self
                .link_speed
                .split_whitespace()
                .take(2)
                .collect::<Vec<_>>()
                .join(" ");
            format!("{short} x{}", self.link_width)
        } else {
            String::new()
        }
    }

    pub fn is_crit(&self) -> bool {
        if self.temp_alarm {
            return true;
        }
        let crit = self.temp_crit_c.unwrap_or(80);
        self.temp_c.is_some_and(|t| t >= crit)
    }

    pub fn is_warn(&self) -> bool {
        let warn = self.temp_warn_c.unwrap_or(70);
        self.temp_c.is_some_and(|t| t >= warn)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InotifyStats {
    pub max_user_watches: u64,
    pub max_user_instances: u64,
    /// Number of inotify fd instances held by tracked agent/hexu processes.
    pub tracked_instances: u64,
    /// Total inotify watches held by tracked agent/hexu processes.
    pub tracked_watches: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetIfaceRate {
    pub name: String,
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub rx_errs: u64,
    pub tx_errs: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetStats {
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub ifaces: Vec<NetIfaceRate>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VfsStats {
    pub dentries: u64,
    pub dentries_unused: u64,
    pub inodes: u64,
    pub inodes_unused: u64,
    pub open_files: u64,
    pub max_files: u64,
    pub inotify: InotifyStats,
}

/// Raw cumulative block device counters from `/sys/class/block/<dev>/{size,stat,inflight}`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct RawBlockDevice {
    name: String,
    size_bytes: u64,
    read_bytes: u64,
    write_bytes: u64,
    io_ticks_ms: u64,
    read_inflight: u64,
    write_inflight: u64,
    discard_ios: u64,
}

/// Block device rates between consecutive samples.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceRate {
    pub name: String,
    pub short_name: String,
    pub size_bytes: u64,
    pub busy_pct: Option<f32>,
    pub read_bps: u64,
    pub write_bps: u64,
    pub read_inflight: u64,
    pub write_inflight: u64,
    pub queue_depth: u64,
    pub temp_c: Option<i32>,
    pub link_label: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct KernelStorage {
    pub psi_io: Option<PsiIo>,
    pub psi_cpu: Option<PsiIo>,
    pub psi_mem: Option<PsiIo>,
    pub mem: KernelMem,
    pub swap: SwapZramStats,
    pub vfs: VfsStats,
    pub net: NetStats,
    pub nvme: Vec<NvmeHealth>,
    pub devices: Vec<DeviceRate>,
}

impl KernelStorage {
    /// Whether they have figures that only Linux gives.
    pub fn is_linux(&self) -> bool {
        self.psi_io.is_some() || self.vfs.inotify.max_user_watches > 0
    }

    /// Whether the caches of the kernel and the block devices are unknown. The daemon of another
    /// computer does not send them.
    pub fn is_partial(&self) -> bool {
        self.vfs.dentries == 0 && self.devices.is_empty()
    }
}

/// Filesystem capacity and inode counts, where available.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FsSpace {
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub avail_bytes: u64,
    pub total_inodes: u64,
    pub used_inodes: u64,
}

impl FsSpace {
    pub fn used_pct(&self) -> f32 {
        if self.total_bytes == 0 {
            0.0
        } else {
            (self.used_bytes as f64 / self.total_bytes as f64 * 100.0) as f32
        }
    }

    pub fn inode_pct(&self) -> Option<f32> {
        (self.total_inodes > 0)
            .then(|| (self.used_inodes as f64 / self.total_inodes as f64 * 100.0) as f32)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BtrfsAllocation {
    pub profile: String,
    pub used: u64,
    pub total: u64,
    pub reserved: u64,
    pub may_use: u64,
    pub pinned: u64,
    pub disk_used: u64,
    pub disk_total: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BtrfsSizeClasses {
    pub small: u64,
    pub medium: u64,
    pub large: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BtrfsCommits {
    pub count: u64,
    pub cur_ms: u64,
    pub last_ms: u64,
    pub max_ms: u64,
    pub total_ms: u64,
    pub rate_per_min: Option<f32>,
    pub history: Vec<u64>,
}

impl BtrfsCommits {
    pub fn avg_ms(&self) -> u64 {
        if self.count == 0 { 0 } else { self.total_ms / self.count }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BtrfsDiscard {
    pub bytes: u64,
    pub extents: u64,
    pub saved_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BtrfsStats {
    pub uuid: String,
    pub label: String,
    pub devices: usize,
    pub missing_devices: usize,
    pub device_kind: String,
    pub device_errors: u64,
    pub device_rates: Vec<DeviceRate>,
    pub total_device_bytes: u64,
    pub allocated_bytes: u64,
    pub unallocated_bytes: u64,
    pub exclusive_op: String,
    pub generation: u64,
    pub gen_rate_per_min: Option<f32>,
    pub nodesize: u64,
    pub checksum: String,
    pub read_policy: String,
    pub features: Vec<String>,
    pub metadata: BtrfsAllocation,
    pub data: BtrfsAllocation,
    pub data_size_classes: BtrfsSizeClasses,
    pub system_disk_total: u64,
    pub global_rsv_size: u64,
    pub global_rsv_reserved: u64,
    pub commits: BtrfsCommits,
    pub discard: BtrfsDiscard,
}

impl BtrfsStats {
    pub fn meta_util_pct(&self) -> f32 {
        if self.metadata.total == 0 {
            0.0
        } else {
            (self.metadata.used as f64 / self.metadata.total as f64 * 100.0) as f32
        }
    }

    pub fn meta_overcommit_frac(&self) -> f32 {
        if self.metadata.total == 0 {
            0.0
        } else {
            let extra = self.metadata.may_use.saturating_add(self.metadata.reserved);
            (extra as f64 / self.metadata.total as f64).clamp(0.0, 1.0) as f32
        }
    }

    pub fn meta_pinned_frac(&self) -> f32 {
        if self.metadata.total == 0 {
            0.0
        } else {
            (self.metadata.pinned as f64 / self.metadata.total as f64).clamp(0.0, 1.0) as f32
        }
    }

    pub fn pool_util_pct(&self) -> f32 {
        if self.total_device_bytes == 0 {
            0.0
        } else {
            (self.allocated_bytes as f64 / self.total_device_bytes as f64 * 100.0) as f32
        }
    }

    pub fn data_chunk_util_pct(&self) -> f32 {
        if self.data.total == 0 {
            0.0
        } else {
            (self.data.used as f64 / self.data.total as f64 * 100.0) as f32
        }
    }

    pub fn rsv_pct(&self) -> u32 {
        if self.global_rsv_size == 0 {
            100
        } else {
            ((self.global_rsv_reserved as f64 / self.global_rsv_size as f64) * 100.0).round() as u32
        }
    }

    pub fn meta_ratio_label(&self) -> Option<String> {
        if self.metadata.total == 0 || self.metadata.disk_total == 0 {
            return None;
        }
        let ratio = self.metadata.disk_total as f64 / self.metadata.total as f64;
        if ratio >= 1.5 {
            Some(format!("{}x", ratio.round() as u64))
        } else {
            Some("1x".to_owned())
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Jbd2Stats {
    pub transactions: u64,
    pub avg_commit_ms: u64,
    pub max_commit_ms: u64,
    pub running_ms: u64,
    pub flushing_ms: u64,
    pub logging_ms: u64,
    pub handles_per_tx: u64,
    pub blocks_per_tx: u64,
    pub rate_per_min: Option<f32>,
    pub history: Vec<u64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ext4Stats {
    pub device: String,
    pub errors_count: u64,
    pub warning_count: u64,
    pub last_error_msg: String,
    pub lifetime_write_bytes: u64,
    pub session_write_bytes: u64,
    pub delayed_alloc_blocks: u64,
    pub extent_cache_hits: u64,
    pub extent_cache_misses: u64,
    pub jbd2: Option<Jbd2Stats>,
}

impl Ext4Stats {
    pub fn extent_hit_pct(&self) -> Option<f32> {
        let total = self.extent_cache_hits.saturating_add(self.extent_cache_misses);
        (total > 0).then(|| (self.extent_cache_hits as f64 / total as f64 * 100.0) as f32)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct XfsStats {
    pub device: String,
    pub log_head_lsn: String,
    pub log_tail_lsn: String,
    pub log_writes: u64,
    pub log_blocks: u64,
    pub log_force: u64,
    pub log_force_sleep: u64,
    pub inode_found: u64,
    pub inode_missed: u64,
    pub dir_lookups: u64,
}

impl XfsStats {
    pub fn inode_hit_pct(&self) -> Option<f32> {
        let total = self.inode_found.saturating_add(self.inode_missed);
        (total > 0).then(|| (self.inode_found as f64 / total as f64 * 100.0) as f32)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ZfsStats {
    pub pool: String,
    pub state: String,
    pub arc_size: u64,
    pub arc_c_max: u64,
    pub arc_hit_pct: f32,
    pub arc_meta_used: u64,
    pub arc_meta_limit: u64,
    pub read_bps: u64,
    pub write_bps: u64,
    pub wait_queue: u64,
    pub run_queue: u64,
    pub last_txg_ms: Option<u64>,
    pub txg_history: Vec<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct F2fsStats {
    pub device: String,
    pub lifetime_write_bytes: u64,
    pub dirty_segments: u64,
    pub free_segments: u64,
    pub ovp_segments: u64,
    pub moved_blocks_fg: u64,
    pub moved_blocks_bg: u64,
    pub discard_plist_util: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BcachefsStats {
    pub uuid: String,
    pub devices: usize,
    pub btree_cache_bytes: u64,
    pub dirty_data_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NfsStats {
    pub server_export: String,
    pub version: String,
    pub rsize: u64,
    pub wsize: u64,
    pub read_bps: u64,
    pub write_bps: u64,
    pub ops_per_sec: f32,
    pub avg_read_rtt_ms: Option<f32>,
    pub avg_write_rtt_ms: Option<f32>,
    pub avg_commit_rtt_ms: Option<f32>,
    pub retransmits: u64,
    pub timeouts: u64,
    pub errors: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FsDetail {
    Btrfs(BtrfsStats),
    Ext4(Ext4Stats),
    Xfs(XfsStats),
    Zfs(ZfsStats),
    F2fs(F2fsStats),
    Bcachefs(BcachefsStats),
    Nfs(NfsStats),
    Generic,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MountedFs {
    pub id: String,
    pub mount_point: String,
    pub extra_mounts: Vec<String>,
    pub fstype: String,
    pub source: String,
    pub options: Vec<String>,
    pub read_only: bool,
    pub space: Option<FsSpace>,
    pub device_rate: Option<DeviceRate>,
    pub health: FsHealth,
    pub detail: FsDetail,
}

impl MountedFs {
    pub fn is_rich(&self) -> bool {
        !matches!(self.detail, FsDetail::Generic)
    }
}

/// How a Git worktree was linked back to a hexu workspace, agent, or subagent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorktreeLink {
    Workspace {
        id: String,
        title: String,
        active: bool,
        reason: String,
    },
    Agent {
        id: String,
        title: String,
        workspace_id: Option<String>,
        active: bool,
        reason: String,
    },
    Subagent {
        parent_agent_id: String,
        subagent_id: String,
        title: String,
        workspace_id: Option<String>,
        active: bool,
        reason: String,
    },
}

impl WorktreeLink {
    pub fn badge_label(&self) -> &str {
        match self {
            Self::Workspace { title, .. }
            | Self::Agent { title, .. }
            | Self::Subagent { title, .. } => title.as_str(),
        }
    }

    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Workspace { active: true, .. } => "workspace",
            Self::Workspace { active: false, .. } => "archived workspace",
            Self::Agent { active: true, .. } => "agent",
            Self::Agent { active: false, .. } => "archived agent",
            Self::Subagent { active: true, .. } => "subagent",
            Self::Subagent { active: false, .. } => "archived subagent",
        }
    }

    pub fn reason(&self) -> &str {
        match self {
            Self::Workspace { reason, .. }
            | Self::Agent { reason, .. }
            | Self::Subagent { reason, .. } => reason.as_str(),
        }
    }

    pub const fn is_active(&self) -> bool {
        match self {
            Self::Workspace { active, .. }
            | Self::Agent { active, .. }
            | Self::Subagent { active, .. } => *active,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorktreeEntry {
    pub name: String,
    pub path: String,
    pub branch: String,
    pub origin: String,
    pub exists: bool,
    pub locked: bool,
    pub files: u64,
    pub index_bytes: u64,
    pub mtime_secs: i64,
    pub link: Option<WorktreeLink>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoWorktrees {
    pub name: String,
    pub path: String,
    pub live: usize,
    pub ghost: usize,
    pub prunable: usize,
    pub locked: usize,
    pub linked_count: usize,
    pub tracked_files: u64,
    pub index_bytes: u64,
    pub loose_objects: u64,
    pub pack_count: usize,
    pub pack_bytes: u64,
    pub worktrees: Vec<WorktreeEntry>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorktreeSummary {
    pub repos_count: usize,
    pub live: usize,
    pub ghost: usize,
    pub prunable: usize,
    pub locked: usize,
    pub linked: usize,
    pub stale_7d: usize,
    pub active_24h: usize,
    pub detached: usize,
    pub tracked_files: u64,
    pub index_bytes: u64,
    pub loose_objects: u64,
    pub pack_count: usize,
    pub pack_bytes: u64,
    pub origins: Vec<(String, usize)>,
    pub repos: Vec<RepoWorktrees>,
    pub duration_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FsSnapshot {
    pub filesystems: Vec<MountedFs>,
    pub kernel: KernelStorage,
    pub overall_health: FsHealth,
    pub worktrees: Option<WorktreeSummary>,
    pub sampled_secs: i64,
}

/// Result of a user-triggered `git worktree prune`.
#[derive(Clone, Debug)]
pub struct PruneResult {
    pub pruned: usize,
    pub errors: Vec<String>,
}

/// User-triggered `git gc --auto` result.
#[derive(Clone, Debug)]
pub struct GitGcResult {
    pub repo_name: String,
    pub ok: bool,
    pub error: Option<String>,
}

/// Active hexu metadata passed cheaply to the background worktree linker.
#[derive(Clone, Debug, Default)]
pub struct WorktreeContext {
    pub places: Places,
    pub server_id: Option<String>,
    pub workspaces: Vec<ActiveWorkspaceMeta>,
    pub agents: Vec<ActiveAgentMeta>,
    /// Live working directories of tracked processes (`(cwd, agent_or_ws_title, agent_id, ws_id)`).
    pub active_process_cwds: Vec<(String, String, Option<String>, Option<String>)>,
}

#[derive(Clone, Debug)]
pub struct ActiveWorkspaceMeta {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub project_root: Option<String>,
    pub branch: Option<String>,
    pub worktree_slug: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ActiveAgentMeta {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub workspace_id: Option<String>,
}

impl WorktreeContext {
    pub fn from_state(state: &AppState) -> Self {
        let server_id = match &state.connection {
            ConnectionState::Connected(info) => Some(info.server_id.clone()),
            _ => None,
        };
        let workspaces = state
            .workspaces
            .values()
            .map(|w| ActiveWorkspaceMeta {
                id: w.id.clone(),
                title: w.title_across_projects().to_owned(),
                cwd: normalize_folder_path(w.directory()),
                project_root: w.project_root_path.as_deref().map(normalize_folder_path),
                branch: w.branch.clone(),
                worktree_slug: w.worktree_slug.clone(),
            })
            .collect();
        let agents = state
            .agents
            .values()
            .map(|a| ActiveAgentMeta {
                id: a.snapshot.id.clone(),
                title: a.snapshot.display_title().to_owned(),
                cwd: normalize_folder_path(&a.snapshot.cwd),
                workspace_id: a.snapshot.workspace_id.clone(),
            })
            .collect();
        let active_process_cwds = state
            .processes
            .snapshot
            .processes
            .iter()
            .filter_map(|p| {
                let cwd = p.live_cwd.as_deref()?;
                let norm = normalize_folder_path(cwd);
                if norm.is_empty() {
                    return None;
                }
                match &p.owner {
                    crate::processes::Owner::Agent { id, .. } => {
                        let entry = state.agents.get(id);
                        let title = entry
                            .map(|a| a.snapshot.display_title().to_owned())
                            .unwrap_or_else(|| p.name.clone());
                        let ws_id = entry.and_then(|a| a.snapshot.workspace_id.clone());
                        Some((norm, title, Some(id.clone()), ws_id))
                    }
                    crate::processes::Owner::Terminal { workspace: Some(ws) }
                    | crate::processes::Owner::Script { workspace: Some(ws), .. } => {
                        let title = state
                            .workspaces
                            .get(ws)
                            .map(|w| w.title_across_projects().to_owned())
                            .unwrap_or_else(|| p.name.clone());
                        Some((norm, title, None, Some(ws.clone())))
                    }
                    _ => None,
                }
            })
            .collect();
        Self { places: places::places(state), server_id, workspaces, agents, active_process_cwds }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SampleMode {
    #[default]
    Idle,
    /// Slow background cadence for Suggestions health checks.
    Slow,
    /// Live sampling for the Resources summary.
    Summary,
    /// Live 2s cadence while the Filesystem tab is visible.
    Live,
}

#[derive(Default)]
struct Signal {
    state: Mutex<SignalState>,
    changed: Condvar,
}

#[derive(Default)]
struct SignalState {
    mode: SampleMode,
    worktree_ctx: Option<WorktreeContext>,
    refresh_seq: u64,
}

/// One point in the live kernel storage performance graph history.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FsPerfSample {
    pub read_bps: u64,
    pub write_bps: u64,
    pub max_busy_pct: f32,
    pub psi_some10: f32,
    pub psi_full10: f32,
    pub psi_cpu10: f32,
    pub psi_mem10: f32,
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub dirty_bytes: u64,
    pub writeback_bytes: u64,
    /// Peak FS commit/TXG stall duration in ms observed on this sample (>= 500ms marks a stall).
    pub commit_stall_ms: u64,
    /// OOM kills since the previous sample.
    pub oom_delta: u64,
}

impl FsPerfSample {
    pub const fn is_stall(&self) -> bool {
        self.commit_stall_ms >= 500
            || self.psi_full10 >= 15.0
            || self.psi_some10 >= 40.0
            || self.oom_delta > 0
    }

    fn merge_max(self, other: Self) -> Self {
        Self {
            read_bps: self.read_bps.max(other.read_bps),
            write_bps: self.write_bps.max(other.write_bps),
            max_busy_pct: self.max_busy_pct.max(other.max_busy_pct),
            psi_some10: self.psi_some10.max(other.psi_some10),
            psi_full10: self.psi_full10.max(other.psi_full10),
            psi_cpu10: self.psi_cpu10.max(other.psi_cpu10),
            psi_mem10: self.psi_mem10.max(other.psi_mem10),
            rx_bps: self.rx_bps.max(other.rx_bps),
            tx_bps: self.tx_bps.max(other.tx_bps),
            dirty_bytes: self.dirty_bytes.max(other.dirty_bytes),
            writeback_bytes: self.writeback_bytes.max(other.writeback_bytes),
            commit_stall_ms: self.commit_stall_ms.max(other.commit_stall_ms),
            oom_delta: self.oom_delta.saturating_add(other.oom_delta),
        }
    }
}

/// Background sampler for filesystem, kernel I/O, and Git worktree telemetry.
#[derive(Default)]
pub struct FsMonitor {
    pub snapshot: FsSnapshot,
    /// Fine 2-minute ring buffer (60 samples × ~2s).
    pub history: VecDeque<FsPerfSample>,
    /// Coarse 15-minute ring buffer (60 downsampled buckets × ~15s).
    pub history_15m: VecDeque<FsPerfSample>,
    coarse_acc: Option<FsPerfSample>,
    coarse_count: u8,
    pub revision: u64,
    signal: Arc<Signal>,
    samples: Option<Receiver<FsSnapshot>>,
    prune_rx: Option<Receiver<PruneResult>>,
    gc_rx: Option<Receiver<GitGcResult>>,
    gc_repo: Option<String>,
    mode: SampleMode,
    last_ctx_push: Option<Instant>,
}

impl FsMonitor {
    #[inline]
    pub const fn is_active(&self) -> bool {
        !matches!(self.mode, SampleMode::Idle)
    }

    /// Updates sampling mode. Spawns the worker lazily only when first activated.
    pub fn set_mode(&mut self, mode: SampleMode, state: &AppState, ctx: &egui::Context) {
        let mode_changed = self.mode != mode;
        let tracks_worktrees = matches!(mode, SampleMode::Slow | SampleMode::Live);
        let refresh_ctx = tracks_worktrees
            && self
                .last_ctx_push
                .is_none_or(|at| at.elapsed() >= WORKTREE_INTERVAL);
        if !mode_changed && !refresh_ctx {
            return;
        }
        self.mode = mode;
        {
            let mut guard = self.signal.state.lock().unwrap_or_else(PoisonError::into_inner);
            guard.mode = mode;
            if !tracks_worktrees {
                guard.worktree_ctx = None;
            } else if mode_changed || refresh_ctx {
                guard.worktree_ctx = Some(WorktreeContext::from_state(state));
                self.last_ctx_push = Some(Instant::now());
            }
        }
        self.signal.changed.notify_one();

        if mode != SampleMode::Idle && self.samples.is_none() {
            let (tx, rx) = crossbeam_channel::bounded(1);
            let untaken = rx.clone();
            let (signal, ctx) = (Arc::clone(&self.signal), ctx.clone());
            let spawned = std::thread::Builder::new()
                .name("hexu-fs".into())
                .spawn(move || run_fs_sampler(&signal, &tx, &untaken, &ctx));
            match spawned {
                Ok(_) => self.samples = Some(rx),
                Err(error) => log::warn!("cannot start filesystem sampler: {error}"),
            }
        }
    }

    /// Triggers an immediate FS + worktree refresh.
    pub fn request_refresh(&mut self, wt_ctx: WorktreeContext) {
        let mut guard = self.signal.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.worktree_ctx = Some(wt_ctx);
        guard.refresh_seq = guard.refresh_seq.wrapping_add(1);
        self.last_ctx_push = Some(Instant::now());
        drop(guard);
        self.signal.changed.notify_one();
    }

    /// Runs `git worktree prune` on all repos with unlocked ghost worktrees on a background thread.
    pub fn start_prune(&mut self, ctx: &egui::Context) {
        if self.prune_rx.is_some() {
            return;
        }
        let repos: Vec<(String, String, usize)> = self
            .snapshot
            .worktrees
            .as_ref()
            .map(|wt| {
                wt.repos
                    .iter()
                    .filter(|r| r.prunable > 0)
                    .map(|r| (r.name.clone(), r.path.clone(), r.prunable))
                    .collect()
            })
            .unwrap_or_default();
        if repos.is_empty() {
            return;
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new().name("hexu-wt-prune".into()).spawn(move || {
            let result = prune_repos(&repos);
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        if spawned.is_ok() {
            self.prune_rx = Some(rx);
        }
    }

    pub fn is_pruning(&self) -> bool {
        self.prune_rx.is_some()
    }

    pub fn poll_prune(&mut self) -> Option<PruneResult> {
        let rx = self.prune_rx.as_ref()?;
        match rx.try_recv() {
            Ok(result) => {
                self.prune_rx = None;
                Some(result)
            }
            Err(crossbeam_channel::TryRecvError::Empty) => None,
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                self.prune_rx = None;
                None
            }
        }
    }

    /// Runs `git gc --auto` off-thread for `repo_path`.
    pub fn start_git_gc(&mut self, repo_name: String, repo_path: String, ctx: &egui::Context) {
        if self.gc_rx.is_some() {
            return;
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        let ctx = ctx.clone();
        let name_copy = repo_name.clone();
        let path_copy = repo_path.clone();
        let spawned = std::thread::Builder::new().name("hexu-git-gc".into()).spawn(move || {
            let res = match crate::host::command("git", &[])
                .args(["-C", &path_copy, "gc", "--auto"])
                .output()
            {
                Ok(out) if out.status.success() => GitGcResult {
                    repo_name: name_copy,
                    ok: true,
                    error: None,
                },
                Ok(out) => {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    let line = stderr.lines().next().unwrap_or("git gc failed").trim();
                    GitGcResult {
                        repo_name: name_copy,
                        ok: false,
                        error: Some(line.to_owned()),
                    }
                }
                Err(err) => GitGcResult {
                    repo_name: name_copy,
                    ok: false,
                    error: Some(err.to_string()),
                },
            };
            let _ = tx.send(res);
            ctx.request_repaint();
        });
        if spawned.is_ok() {
            self.gc_rx = Some(rx);
            self.gc_repo = Some(repo_path);
        }
    }

    pub fn gc_running_repo(&self) -> Option<&str> {
        self.gc_repo.as_deref()
    }

    pub fn poll_gc(&mut self) -> Option<GitGcResult> {
        let rx = self.gc_rx.as_ref()?;
        match rx.try_recv() {
            Ok(result) => {
                self.gc_rx = None;
                self.gc_repo = None;
                Some(result)
            }
            Err(crossbeam_channel::TryRecvError::Empty) => None,
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                self.gc_rx = None;
                self.gc_repo = None;
                None
            }
        }
    }

    #[inline]
    pub fn has_pending(&self) -> bool {
        self.samples.as_ref().is_some_and(|rx| !rx.is_empty())
            || self.prune_rx.as_ref().is_some_and(|rx| !rx.is_empty())
            || self.gc_rx.as_ref().is_some_and(|rx| !rx.is_empty())
    }

    /// Applies a snapshot received from a remote daemon RPC and updates both 2m & 15m graph rings.
    pub fn apply_remote(&mut self, latest: FsSnapshot) {
        self.record_sample(latest);
    }

    /// Clears cached snapshots and history (e.g. when switching hosts).
    pub fn clear(&mut self) {
        self.snapshot = FsSnapshot::default();
        self.history.clear();
        self.history_15m.clear();
        self.coarse_acc = None;
        self.coarse_count = 0;
        self.revision += 1;
    }

    fn record_sample(&mut self, latest: FsSnapshot) {
        let read_bps: u64 = latest.kernel.devices.iter().map(|d| d.read_bps).sum();
        let write_bps: u64 = latest.kernel.devices.iter().map(|d| d.write_bps).sum();
        let max_busy_pct: f32 = latest
            .kernel
            .devices
            .iter()
            .filter_map(|d| d.busy_pct)
            .fold(0.0, f32::max);
        let commit_stall_ms = latest
            .filesystems
            .iter()
            .map(|fs| match &fs.detail {
                FsDetail::Btrfs(b) => b.commits.cur_ms.max(b.commits.last_ms),
                FsDetail::Ext4(e) => e.jbd2.as_ref().map_or(0, |j| j.avg_commit_ms),
                FsDetail::Zfs(z) => z.last_txg_ms.unwrap_or(0),
                _ => 0,
            })
            .max()
            .unwrap_or(0);
        let sample = FsPerfSample {
            read_bps,
            write_bps,
            max_busy_pct,
            psi_some10: latest.kernel.psi_io.map_or(0.0, |p| p.some_avg10),
            psi_full10: latest.kernel.psi_io.map_or(0.0, |p| p.full_avg10),
            psi_cpu10: latest.kernel.psi_cpu.map_or(0.0, |p| p.some_avg10),
            psi_mem10: latest.kernel.psi_mem.map_or(0.0, |p| p.some_avg10),
            rx_bps: latest.kernel.net.rx_bps,
            tx_bps: latest.kernel.net.tx_bps,
            dirty_bytes: latest.kernel.mem.dirty_bytes,
            writeback_bytes: latest.kernel.mem.writeback_bytes,
            commit_stall_ms,
            oom_delta: latest.kernel.swap.oom_kills_delta,
        };
        if self.history.len() == FS_GRAPH_HISTORY_LEN {
            self.history.pop_front();
        }
        self.history.push_back(sample);

        // Downsample every 8 fine samples (~15s) into the 15-minute coarse ring (preserving peaks/stalls).
        self.coarse_acc = Some(match self.coarse_acc {
            Some(acc) => acc.merge_max(sample),
            None => sample,
        });
        self.coarse_count = self.coarse_count.saturating_add(1);
        if self.coarse_count >= 8 {
            if let Some(bucket) = self.coarse_acc.take() {
                if self.history_15m.len() == FS_GRAPH_HISTORY_LEN {
                    self.history_15m.pop_front();
                }
                self.history_15m.push_back(bucket);
            }
            self.coarse_count = 0;
        }

        self.snapshot = latest;
        self.revision += 1;
    }

    pub fn poll(&mut self) -> bool {
        let Some(latest) = self.samples.as_ref().and_then(|rx| rx.try_iter().last()) else {
            return false;
        };
        if self.mode == SampleMode::Idle {
            return false;
        }
        self.record_sample(latest);
        true
    }
}

fn prune_repos(repos: &[(String, String, usize)]) -> PruneResult {
    let mut pruned = 0usize;
    let mut errors = Vec::new();
    for (name, path, expected) in repos {
        match crate::host::command("git", &[])
            .args(["-C", path, "worktree", "prune"])
            .output()
        {
            Ok(out) if out.status.success() => {
                pruned += expected;
            }
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let line = stderr.lines().next().unwrap_or("prune failed").trim();
                errors.push(format!("{name}: {line}"));
            }
            Err(err) => errors.push(format!("{name}: {err}")),
        }
    }
    PruneResult { pruned, errors }
}

fn scan_worktrees(wt_ctx: WorktreeContext) -> Option<Receiver<WorktreeSummary>> {
    let (tx, rx) = crossbeam_channel::bounded(1);
    let spawned = std::thread::Builder::new().name("hexu-worktrees".into()).spawn(move || {
        crate::perf::lower_worker_thread_priority();
        let home = std::env::home_dir().unwrap_or_default();
        let _ = tx.send(collect_worktrees(&home, &wt_ctx));
    });
    match spawned {
        Ok(_) => Some(rx),
        Err(error) => {
            log::warn!("cannot start the worktree scan: {error}");
            None
        }
    }
}

fn run_fs_sampler(
    signal: &Signal,
    samples: &Sender<FsSnapshot>,
    untaken: &Receiver<FsSnapshot>,
    ctx: &egui::Context,
) {
    crate::perf::lower_worker_thread_priority();
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut collector = FsCollector::new(PathBuf::from("/proc"), PathBuf::from("/sys"));
    #[cfg(any(target_os = "macos", windows))]
    let mut collector = PortableFsCollector::new();
    let mut last_wt_scan: Option<Instant> = None;
    let mut last_refresh_seq = 0u64;
    let mut cached_worktrees: Option<WorktreeSummary> = None;
    // On a busy disk it takes longer than many samples, so it runs beside them.
    let mut scan: Option<Receiver<WorktreeSummary>> = None;
    let mut warm = false;

    loop {
        let (mode, wt_ctx, force_refresh) = {
            let guard = signal.state.lock().unwrap_or_else(PoisonError::into_inner);
            let guard = signal
                .changed
                .wait_while(guard, |s| s.mode == SampleMode::Idle)
                .unwrap_or_else(PoisonError::into_inner);
            let forced = guard.refresh_seq != last_refresh_seq;
            if forced {
                last_refresh_seq = guard.refresh_seq;
            }
            (guard.mode, guard.worktree_ctx.clone(), forced)
        };

        match scan.as_ref().map(Receiver::try_recv) {
            Some(Ok(found)) => {
                cached_worktrees = Some(found);
                scan = None;
            }
            Some(Err(crossbeam_channel::TryRecvError::Disconnected)) => scan = None,
            Some(Err(crossbeam_channel::TryRecvError::Empty)) | None => {}
        }
        let need_wt = force_refresh || last_wt_scan.is_none_or(|at| at.elapsed() >= WORKTREE_INTERVAL);
        if need_wt && scan.is_none() && let Some(wt_ctx) = wt_ctx {
            scan = scan_worktrees(wt_ctx);
            last_wt_scan = Some(Instant::now());
        }

        #[cfg(not(any(target_os = "macos", windows)))]
        let mut snapshot = collector.sample();
        #[cfg(any(target_os = "macos", windows))]
        let mut snapshot = collector.sample();
        snapshot.worktrees = cached_worktrees.clone();

        // Recheck mode before pushing to prevent stale repaints after a mid-sample pause.
        let still_active = signal
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .mode
            != SampleMode::Idle;
        if still_active {
            // Bounded(1) with replace-stale semantics: polls can never accumulate.
            let _ = untaken.try_recv();
            if samples.try_send(snapshot).is_ok() {
                ctx.request_repaint();
            }
        }

        let pause = if !warm {
            warm = true;
            WARM_UP
        } else if matches!(mode, SampleMode::Live | SampleMode::Summary) {
            FAST_INTERVAL
        } else {
            SLOW_INTERVAL
        };

        let guard = signal.state.lock().unwrap_or_else(PoisonError::into_inner);
        let target_seq = last_refresh_seq;
        let _ = signal
            .changed
            .wait_timeout_while(guard, pause, |s| {
                s.mode == mode && s.refresh_seq == target_seq
            })
            .unwrap_or_else(PoisonError::into_inner);
        let cur_mode = signal.state.lock().unwrap_or_else(PoisonError::into_inner).mode;
        if cur_mode == SampleMode::Idle {
            warm = false;
        }
    }
}

#[cfg(any(target_os = "macos", windows))]
struct PortableFsCollector {
    disks: sysinfo::Disks,
    networks: sysinfo::Networks,
    system: sysinfo::System,
    sampled_at: Option<Instant>,
}

#[cfg(any(target_os = "macos", windows))]
impl PortableFsCollector {
    fn new() -> Self {
        Self {
            disks: sysinfo::Disks::new(),
            networks: sysinfo::Networks::new(),
            system: sysinfo::System::new(),
            sampled_at: None,
        }
    }

    fn sample(&mut self) -> FsSnapshot {
        let now = Instant::now();
        let seconds = self
            .sampled_at
            .replace(now)
            .map(|prev| now.duration_since(prev))
            .filter(|dt| *dt <= SLOW_INTERVAL * 2)
            .map(|dt| dt.as_secs_f64().max(0.001));

        self.disks.refresh(true);
        self.networks.refresh(true);
        self.system.refresh_memory();

        let mut seen_devices = HashSet::new();
        let mut devices = Vec::new();
        let mut filesystems = self
            .disks
            .list()
            .iter()
            .map(|disk| {
                let mount_point = disk.mount_point().to_string_lossy().into_owned();
                let source = disk.name().to_string_lossy().into_owned();
                let total = disk.total_space();
                let free = disk.available_space();
                #[cfg(target_os = "macos")]
                let inodes = stat_fs(&mount_point)
                    .map(|st| (st.total_inodes, st.used_inodes))
                    .unwrap_or((0, 0));
                #[cfg(not(target_os = "macos"))]
                let inodes = (0, 0);
                let space = (total > 0).then(|| FsSpace {
                    total_bytes: total,
                    used_bytes: total.saturating_sub(free),
                    avail_bytes: free,
                    total_inodes: inodes.0,
                    used_inodes: inodes.1,
                });
                let usage = disk.usage();
                let (read_bps, write_bps) = seconds.map_or((0, 0), |s| {
                    (
                        (usage.read_bytes as f64 / s) as u64,
                        (usage.written_bytes as f64 / s) as u64,
                    )
                });
                let dev_name = if !source.is_empty() {
                    source
                        .rsplit(['/', '\\'])
                        .next()
                        .unwrap_or(&source)
                        .to_owned()
                } else {
                    mount_point.clone()
                };
                let dev_rate = DeviceRate {
                    name: dev_name.clone(),
                    short_name: dev_name.clone(),
                    size_bytes: total,
                    busy_pct: None,
                    read_bps,
                    write_bps,
                    read_inflight: 0,
                    write_inflight: 0,
                    queue_depth: 0,
                    temp_c: None,
                    link_label: match disk.kind() {
                        sysinfo::DiskKind::SSD => "SSD".to_owned(),
                        sysinfo::DiskKind::HDD => "HDD".to_owned(),
                        sysinfo::DiskKind::Unknown(_) => String::new(),
                    },
                };
                if !dev_name.is_empty() && seen_devices.insert(dev_name) {
                    devices.push(dev_rate.clone());
                }
                let health = classify_space_health(space.as_ref()).unwrap_or_else(|| {
                    if space.is_some() {
                        FsHealth::ok("Space available", "")
                    } else {
                        FsHealth::ok("Capacity unavailable", "")
                    }
                });
                MountedFs {
                    id: mount_point.clone(),
                    mount_point,
                    extra_mounts: Vec::new(),
                    fstype: disk.file_system().to_string_lossy().into_owned(),
                    source,
                    options: Vec::new(),
                    read_only: disk.is_read_only(),
                    space,
                    device_rate: Some(dev_rate),
                    health,
                    detail: FsDetail::Generic,
                }
            })
            .collect::<Vec<_>>();
        filesystems.sort_by(|a, b| a.mount_point.cmp(&b.mount_point));
        devices.sort_by(|a, b| a.name.cmp(&b.name));

        let mut ifaces = Vec::new();
        let (mut total_rx, mut total_tx) = (0u64, 0u64);
        for (name, data) in self.networks.list() {
            if name == "lo" || name == "lo0" {
                continue;
            }
            let (rx_bps, tx_bps) = seconds.map_or((0, 0), |s| {
                (
                    (data.received() as f64 / s) as u64,
                    (data.transmitted() as f64 / s) as u64,
                )
            });
            total_rx = total_rx.saturating_add(rx_bps);
            total_tx = total_tx.saturating_add(tx_bps);
            ifaces.push(NetIfaceRate {
                name: name.clone(),
                rx_bps,
                tx_bps,
                rx_errs: data.total_errors_on_received(),
                tx_errs: data.total_errors_on_transmitted(),
            });
        }
        ifaces.sort_by(|a, b| {
            (b.rx_bps + b.tx_bps)
                .cmp(&(a.rx_bps + a.tx_bps))
                .then_with(|| a.name.cmp(&b.name))
        });

        let swap_total_bytes = self.system.total_swap();
        let swap_used_bytes = self.system.used_swap();
        let overall_health = filesystems
            .iter()
            .max_by_key(|fs| fs.health.level)
            .map_or_else(FsHealth::default, |fs| fs.health.clone());
        FsSnapshot {
            filesystems,
            kernel: KernelStorage {
                mem: KernelMem {
                    swap_total_bytes,
                    swap_used_bytes,
                    ..KernelMem::default()
                },
                swap: SwapZramStats {
                    swap_total_bytes,
                    swap_used_bytes,
                    ..SwapZramStats::default()
                },
                net: NetStats {
                    rx_bps: total_rx,
                    tx_bps: total_tx,
                    ifaces,
                },
                devices,
                ..KernelStorage::default()
            },
            overall_health,
            sampled_secs: crate::time::SystemTime::now()
                .duration_since(crate::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs() as i64),
            ..FsSnapshot::default()
        }
    }
}

// ---------------------------------------------------------------------------
// Multi-FS + Kernel collector
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct CounterSample {
    count: u64,
    at_ms: u64,
}

#[derive(Clone, Copy, Debug)]
struct NfsPrev {
    read_bytes: u64,
    write_bytes: u64,
    total_ops: u64,
    at_ms: u64,
}

#[derive(Clone, Copy, Debug)]
struct ZfsIoPrev {
    read_bytes: u64,
    write_bytes: u64,
    at_ms: u64,
}

struct FsCollector {
    proc_root: PathBuf,
    sys_root: PathBuf,
    prev_devices: HashMap<String, (RawBlockDevice, u64)>,
    btrfs_commits: HashMap<String, CounterSample>,
    btrfs_gens: HashMap<String, CounterSample>,
    btrfs_history: HashMap<String, Vec<u64>>,
    jbd2_prev: HashMap<String, CounterSample>,
    jbd2_history: HashMap<String, Vec<u64>>,
    nfs_prev: HashMap<String, NfsPrev>,
    zfs_prev: HashMap<String, ZfsIoPrev>,
    zfs_txg_history: HashMap<String, Vec<u64>>,
    prev_vmstat: Option<(u64, u64, u64, u64)>,
    prev_net: HashMap<String, (u64, u64, u64)>,
    /// Mount points whose `statvfs` exceeded `SLOW_MOUNT_THRESHOLD`, skipped until backoff expires.
    slow_mounts: HashMap<String, Instant>,
    started: Instant,
}

impl FsCollector {
    fn new(proc_root: PathBuf, sys_root: PathBuf) -> Self {
        Self {
            proc_root,
            sys_root,
            prev_devices: HashMap::new(),
            btrfs_commits: HashMap::new(),
            btrfs_gens: HashMap::new(),
            btrfs_history: HashMap::new(),
            jbd2_prev: HashMap::new(),
            jbd2_history: HashMap::new(),
            nfs_prev: HashMap::new(),
            zfs_prev: HashMap::new(),
            zfs_txg_history: HashMap::new(),
            prev_vmstat: None,
            prev_net: HashMap::new(),
            slow_mounts: HashMap::new(),
            started: Instant::now(),
        }
    }

    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn sample(&mut self) -> FsSnapshot {
        let now_ms = self.now_ms();
        let sampled_secs = crate::time::SystemTime::now()
            .duration_since(crate::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);

        let psi_io = parse_psi_io(&read_text(&self.proc_root.join("pressure/io")));
        let psi_cpu = parse_psi_io(&read_text(&self.proc_root.join("pressure/cpu")));
        let psi_mem = parse_psi_io(&read_text(&self.proc_root.join("pressure/memory")));
        let mem = parse_kernel_mem(&read_text(&self.proc_root.join("meminfo")));
        let swap = self.collect_swap_zram(&mem, now_ms);
        let vfs = collect_vfs(&self.proc_root);
        let net = self.collect_net_io(now_ms);
        let nvme = collect_nvme_health(&self.sys_root);
        let nvme_by_ctrl: HashMap<&str, &NvmeHealth> =
            nvme.iter().map(|n| (n.ctrl.as_str(), n)).collect();

        let mountinfo_text = if crate::host::is_flatpak() {
            // The mounts of the sandbox are its own.
            let list = crate::host::command("cat", &[]).arg("/proc/self/mountinfo").output();
            list.map(|out| String::from_utf8_lossy(&out.stdout).into_owned()).unwrap_or_default()
        } else {
            read_text(&self.proc_root.join("self/mountinfo"))
        };
        let mounts = parse_mountinfo(&mountinfo_text);
        let has_nfs = mounts.iter().any(|m| m.fstype.starts_with("nfs"));
        let has_zfs = mounts.iter().any(|m| m.fstype == "zfs");
        let has_xfs = mounts.iter().any(|m| m.fstype == "xfs");
        let nfs_map = if has_nfs {
            parse_mountstats(&read_text(&self.proc_root.join("self/mountstats")))
        } else {
            HashMap::new()
        };
        let zfs_arc = if has_zfs {
            parse_zfs_arcstats(&read_text(&self.proc_root.join("spl/kstat/zfs/arcstats")))
        } else {
            None
        };
        let xfs_global = if has_xfs {
            parse_xfs_stats(&read_text(&self.sys_root.join("fs/xfs/stats/stats")))
        } else {
            None
        };

        // Discover mounted Btrfs pools by UUID.
        let btrfs_uuids = list_btrfs_uuids(&self.sys_root.join("fs/btrfs"));
        let mut btrfs_by_dev: HashMap<String, String> = HashMap::new();
        for uuid in &btrfs_uuids {
            let dev_dir = self.sys_root.join("fs/btrfs").join(uuid).join("devices");
            if let Ok(entries) = std::fs::read_dir(&dev_dir) {
                for entry in entries.flatten() {
                    if let Some(name) = entry.file_name().to_str() {
                        btrfs_by_dev.insert(name.to_owned(), uuid.clone());
                    }
                }
            }
        }

        // Deduplicate mounts into logical filesystems.
        let grouped = group_mounts(&mounts, &btrfs_by_dev);
        let mut filesystems = Vec::with_capacity(grouped.len());
        let mut seen_devices: BTreeMap<String, DeviceRate> = BTreeMap::new();
        let mut seen_btrfs_uuids: HashSet<String> = HashSet::new();

        for group in grouped {
            let dev_name = device_basename(&group.source);
            let space = if is_safe_local_statvfs_fs(&group.fstype) {
                // The root of a Flatpak is its own too, but it has a folder of the computer's.
                let is_hidden_root = crate::host::is_flatpak() && group.mount_point == "/";
                self.stat_fs_guarded(if is_hidden_root { "/run/host/usr" } else { &group.mount_point })
            } else {
                None
            };

            let (detail, pool_devices) = match group.fstype.as_str() {
                "btrfs" => {
                    let uuid = dev_name
                        .as_deref()
                        .and_then(|d| btrfs_by_dev.get(d).cloned())
                        .or_else(|| {
                            btrfs_uuids
                                .iter()
                                .find(|u| !seen_btrfs_uuids.contains(*u))
                                .cloned()
                        });
                    if let Some(uuid) = uuid {
                        seen_btrfs_uuids.insert(uuid.clone());
                        if let Some(stats) = self.collect_btrfs(&uuid, now_ms) {
                            let rates = stats.device_rates.clone();
                            (FsDetail::Btrfs(stats), rates)
                        } else {
                            (FsDetail::Generic, Vec::new())
                        }
                    } else {
                        (FsDetail::Generic, Vec::new())
                    }
                }
                "ext4" => {
                    if let Some(dev) = dev_name.as_deref() {
                        let stats = self.collect_ext4(dev, now_ms);
                        (FsDetail::Ext4(stats), Vec::new())
                    } else {
                        (FsDetail::Generic, Vec::new())
                    }
                }
                "xfs" => {
                    if let Some(dev) = dev_name.as_deref() {
                        let stats = self.collect_xfs(dev, xfs_global.as_ref());
                        (FsDetail::Xfs(stats), Vec::new())
                    } else {
                        (FsDetail::Generic, Vec::new())
                    }
                }
                "zfs" => {
                    let pool = group.source.split('/').next().unwrap_or(&group.source);
                    let stats = self.collect_zfs(pool, zfs_arc.as_ref(), now_ms);
                    (FsDetail::Zfs(stats), Vec::new())
                }
                "f2fs" => {
                    if let Some(dev) = dev_name.as_deref() {
                        let stats = self.collect_f2fs(dev);
                        (FsDetail::F2fs(stats), Vec::new())
                    } else {
                        (FsDetail::Generic, Vec::new())
                    }
                }
                "bcachefs" => {
                    if let Some(stats) = self.collect_bcachefs(&group.source) {
                        (FsDetail::Bcachefs(stats), Vec::new())
                    } else {
                        (FsDetail::Generic, Vec::new())
                    }
                }
                "nfs" | "nfs4" => {
                    let stats = self.collect_nfs(
                        &group.mount_point,
                        &group.source,
                        &group.options,
                        nfs_map.get(&group.mount_point),
                        now_ms,
                    );
                    (FsDetail::Nfs(stats), Vec::new())
                }
                _ => (FsDetail::Generic, Vec::new()),
            };

            for rate in &pool_devices {
                seen_devices.entry(rate.name.clone()).or_insert_with(|| rate.clone());
            }

            let device_rate = if !pool_devices.is_empty() {
                None
            } else if let Some(dev) = dev_name.as_deref() {
                let rate = self.sample_block_device(dev, now_ms);
                if let Some(r) = &rate {
                    seen_devices.entry(r.name.clone()).or_insert_with(|| r.clone());
                }
                rate
            } else {
                None
            };

            let health = classify_fs_health(&detail, space.as_ref(), psi_io.as_ref());
            let id = format!("{}:{}", group.fstype, group.mount_point);
            filesystems.push(MountedFs {
                id,
                mount_point: group.mount_point,
                extra_mounts: group.extra_mounts,
                fstype: group.fstype,
                source: group.source,
                options: group.options,
                read_only: group.read_only,
                space,
                device_rate,
                health,
                detail,
            });
        }

        // Include unmounted, swap, and zram whole block devices in /sys/block.
        if let Ok(entries) = std::fs::read_dir(self.sys_root.join("block")) {
            for entry in entries.flatten() {
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if name.starts_with("loop") || name.starts_with("ram") {
                    continue;
                }
                // Skip whole disk if one of its partitions is already tracked (e.g. nvme0n1 vs nvme0n1p2).
                let has_partition = seen_devices
                    .keys()
                    .any(|k| k == &name || k.starts_with(&format!("{name}p")) || (name.starts_with("sd") && k.starts_with(&name)));
                if has_partition {
                    continue;
                }
                if let Some(rate) = self.sample_block_device(&name, now_ms)
                    && (rate.size_bytes > 0 || rate.read_bps > 0 || rate.write_bps > 0)
                {
                    seen_devices.insert(name, rate);
                }
            }
        }

        filesystems.sort_by(|a, b| {
            fs_sort_rank(a)
                .cmp(&fs_sort_rank(b))
                .then_with(|| a.mount_point.cmp(&b.mount_point))
        });

        // Attach NVMe thermals & PCIe link speed to matching block device rates.
        for dev in seen_devices.values_mut() {
            if let Some(nh) = nvme_by_ctrl.get(dev.short_name.as_str()) {
                dev.temp_c = nh.temp_c;
                dev.link_label = nh.link_label();
            }
        }
        for fs in &mut filesystems {
            if let FsDetail::Btrfs(b) = &mut fs.detail {
                for dev in &mut b.device_rates {
                    if let Some(nh) = nvme_by_ctrl.get(dev.short_name.as_str()) {
                        dev.temp_c = nh.temp_c;
                        dev.link_label = nh.link_label();
                    }
                }
            } else if let Some(dev) = &mut fs.device_rate
                && let Some(nh) = nvme_by_ctrl.get(dev.short_name.as_str())
            {
                dev.temp_c = nh.temp_c;
                dev.link_label = nh.link_label();
            }
        }

        let overall_health = compute_overall_health(
            &filesystems,
            psi_io.as_ref(),
            psi_mem.as_ref(),
            &nvme,
            &swap,
        );
        let kernel = KernelStorage {
            psi_io,
            psi_cpu,
            psi_mem,
            mem,
            swap,
            vfs,
            net,
            nvme,
            devices: seen_devices.into_values().collect(),
        };

        FsSnapshot { filesystems, kernel, overall_health, worktrees: None, sampled_secs }
    }

    fn collect_swap_zram(&mut self, mem: &KernelMem, now_ms: u64) -> SwapZramStats {
        let (pswpin, pswpout, oom_kill) = parse_vmstat(&read_text(&self.proc_root.join("vmstat")));
        let (mut swap_in_bps, mut swap_out_bps, mut oom_delta) = (0u64, 0u64, 0u64);
        if let Some((old_in, old_out, old_oom, old_ms)) = self.prev_vmstat.replace((pswpin, pswpout, oom_kill, now_ms)) {
            let dt_ms = now_ms.saturating_sub(old_ms);
            if dt_ms > 0 {
                if pswpin >= old_in {
                    swap_in_bps = ((pswpin - old_in) as f64 * 4096.0 * 1000.0 / dt_ms as f64) as u64;
                }
                if pswpout >= old_out {
                    swap_out_bps = ((pswpout - old_out) as f64 * 4096.0 * 1000.0 / dt_ms as f64) as u64;
                }
            }
            oom_delta = oom_kill.saturating_sub(old_oom);
        }
        let (zram_orig_bytes, zram_compr_bytes, zram_mem_used_bytes) =
            collect_zram_totals(&self.sys_root.join("block"));
        SwapZramStats {
            swap_total_bytes: mem.swap_total_bytes,
            swap_used_bytes: mem.swap_used_bytes,
            swap_in_bps,
            swap_out_bps,
            oom_kills: oom_kill,
            oom_kills_delta: oom_delta,
            zram_orig_bytes,
            zram_compr_bytes,
            zram_mem_used_bytes,
        }
    }

    fn collect_net_io(&mut self, now_ms: u64) -> NetStats {
        let raw = parse_net_dev(&read_text(&self.proc_root.join("net/dev")));
        let mut ifaces = Vec::with_capacity(raw.len());
        let (mut total_rx, mut total_tx) = (0u64, 0u64);
        for (name, rx_bytes, tx_bytes, rx_errs, tx_errs) in raw {
            let (mut rx_bps, mut tx_bps) = (0u64, 0u64);
            if let Some((old_rx, old_tx, old_ms)) = self.prev_net.insert(name.clone(), (rx_bytes, tx_bytes, now_ms)) {
                let dt_ms = now_ms.saturating_sub(old_ms);
                if dt_ms > 0 {
                    if rx_bytes >= old_rx {
                        rx_bps = ((rx_bytes - old_rx) as f64 * 1000.0 / dt_ms as f64) as u64;
                    }
                    if tx_bytes >= old_tx {
                        tx_bps = ((tx_bytes - old_tx) as f64 * 1000.0 / dt_ms as f64) as u64;
                    }
                }
            }
            total_rx = total_rx.saturating_add(rx_bps);
            total_tx = total_tx.saturating_add(tx_bps);
            ifaces.push(NetIfaceRate { name, rx_bps, tx_bps, rx_errs, tx_errs });
        }
        ifaces.sort_by(|a, b| (b.rx_bps + b.tx_bps).cmp(&(a.rx_bps + a.tx_bps)).then_with(|| a.name.cmp(&b.name)));
        NetStats { rx_bps: total_rx, tx_bps: total_tx, ifaces }
    }

    fn stat_fs_guarded(&mut self, mount_point: &str) -> Option<FsSpace> {
        if let Some(until) = self.slow_mounts.get(mount_point)
            && Instant::now() < *until
        {
            return None;
        }
        let t0 = Instant::now();
        let space = stat_fs(mount_point);
        if t0.elapsed() >= SLOW_MOUNT_THRESHOLD {
            self.slow_mounts
                .insert(mount_point.to_owned(), Instant::now() + SLOW_MOUNT_BACKOFF);
        }
        space
    }

    fn sample_block_device(&mut self, name: &str, now_ms: u64) -> Option<DeviceRate> {
        let path = self.sys_root.join("class/block").join(name);
        let raw = read_block_device(&path, name)?;
        Some(self.compute_device_rate(raw, now_ms))
    }

    fn compute_device_rate(&mut self, raw: RawBlockDevice, now_ms: u64) -> DeviceRate {
        let prev = self.prev_devices.insert(raw.name.clone(), (raw.clone(), now_ms));
        let (mut busy_pct, mut read_bps, mut write_bps) = (None, 0u64, 0u64);
        if let Some((old, old_ms)) = prev {
            let dt_ms = now_ms.saturating_sub(old_ms);
            if dt_ms > 0 {
                if raw.io_ticks_ms >= old.io_ticks_ms {
                    let dticks = raw.io_ticks_ms - old.io_ticks_ms;
                    busy_pct = Some(((100.0 * dticks as f64) / dt_ms as f64).clamp(0.0, 100.0) as f32);
                }
                if raw.read_bytes >= old.read_bytes {
                    read_bps = ((raw.read_bytes - old.read_bytes) as f64 * 1000.0 / dt_ms as f64) as u64;
                }
                if raw.write_bytes >= old.write_bytes {
                    write_bps = ((raw.write_bytes - old.write_bytes) as f64 * 1000.0 / dt_ms as f64) as u64;
                }
            }
        }
        DeviceRate {
            short_name: short_dev_name(&raw.name),
            name: raw.name,
            size_bytes: raw.size_bytes,
            busy_pct,
            read_bps,
            write_bps,
            read_inflight: raw.read_inflight,
            write_inflight: raw.write_inflight,
            queue_depth: raw.read_inflight.saturating_add(raw.write_inflight),
            temp_c: None,
            link_label: String::new(),
        }
    }

    fn collect_btrfs(&mut self, uuid: &str, now_ms: u64) -> Option<BtrfsStats> {
        let fs_dir = self.sys_root.join("fs/btrfs").join(uuid);
        let alloc = fs_dir.join("allocation");
        if !alloc.is_dir() {
            return None;
        }
        let meta_dir = alloc.join("metadata");
        let data_dir = alloc.join("data");
        let sys_dir = alloc.join("system");

        let mut dev_names = Vec::new();
        let mut device_rates = Vec::new();
        let mut total_device_bytes = 0u64;
        if let Ok(entries) = std::fs::read_dir(fs_dir.join("devices")) {
            let mut sorted: Vec<_> = entries.flatten().collect();
            sorted.sort_by_key(|e| e.file_name());
            for entry in sorted {
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                dev_names.push(name.clone());
                if let Some(raw) = read_block_device(&entry.path(), &name) {
                    total_device_bytes = total_device_bytes.saturating_add(raw.size_bytes);
                    device_rates.push(self.compute_device_rate(raw, now_ms));
                }
            }
        }

        let mut missing_devices = 0usize;
        let mut device_errors = 0u64;
        let mut devinfo_count = 0usize;
        if let Ok(entries) = std::fs::read_dir(fs_dir.join("devinfo")) {
            for entry in entries.flatten() {
                if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                devinfo_count += 1;
                let p = entry.path();
                if read_u64(&p.join("missing")) > 0 {
                    missing_devices += 1;
                }
                for val in parse_kv_u64(&read_text(&p.join("error_stats"))).values() {
                    device_errors = device_errors.saturating_add(*val);
                }
            }
        }

        let data_disk_total = read_u64(&data_dir.join("disk_total"));
        let meta_disk_total = read_u64(&meta_dir.join("disk_total"));
        let sys_disk_total = read_u64(&sys_dir.join("disk_total"));
        let allocated_bytes = data_disk_total
            .saturating_add(meta_disk_total)
            .saturating_add(sys_disk_total);
        let unallocated_bytes = total_device_bytes.saturating_sub(allocated_bytes);

        let commits_kv = parse_kv_u64(&read_text(&fs_dir.join("commit_stats")));
        let commit_count = commits_kv.get("commits").copied().unwrap_or(0);
        let cur_ms = commits_kv.get("cur_commit_ms").copied().unwrap_or(0);
        let last_ms = commits_kv.get("last_commit_ms").copied().unwrap_or(0);
        let max_ms = commits_kv.get("max_commit_ms").copied().unwrap_or(0);
        let total_ms = commits_kv.get("total_commit_ms").copied().unwrap_or(0);

        let commit_rate = rate_per_min(
            self.btrfs_commits.insert(uuid.to_owned(), CounterSample { count: commit_count, at_ms: now_ms }),
            CounterSample { count: commit_count, at_ms: now_ms },
        );
        let generation = read_u64(&fs_dir.join("generation"));
        let gen_rate = rate_per_min(
            self.btrfs_gens.insert(uuid.to_owned(), CounterSample { count: generation, at_ms: now_ms }),
            CounterSample { count: generation, at_ms: now_ms },
        );

        let latency = cur_ms.max(last_ms);
        let history = self.btrfs_history.entry(uuid.to_owned()).or_default();
        history.push(latency);
        if history.len() > SPARKLINE_COUNT {
            let drop_n = history.len() - SPARKLINE_COUNT;
            history.drain(..drop_n);
        }

        let size_classes_kv = parse_kv_u64(&read_text(&data_dir.join("size_classes")));
        let discard_dir = fs_dir.join("discard");
        let exclusive_op = {
            let s = read_text(&fs_dir.join("exclusive_operation"));
            if s.is_empty() { "none".to_owned() } else { s }
        };
        let mut features = Vec::new();
        if let Ok(entries) = std::fs::read_dir(fs_dir.join("features")) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    features.push(name.to_owned());
                }
            }
            features.sort();
        }
        let checksum = read_text(&fs_dir.join("checksum"))
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned();
        let read_policy = parse_selected_bracket(&read_text(&fs_dir.join("read_policy")));

        Some(BtrfsStats {
            uuid: uuid.to_owned(),
            label: read_text(&fs_dir.join("label")),
            devices: dev_names.len().max(devinfo_count),
            missing_devices,
            device_kind: device_kind(&dev_names),
            device_errors,
            device_rates,
            total_device_bytes,
            allocated_bytes,
            unallocated_bytes,
            exclusive_op,
            generation,
            gen_rate_per_min: gen_rate,
            nodesize: read_u64(&fs_dir.join("nodesize")),
            checksum,
            read_policy,
            features,
            metadata: BtrfsAllocation {
                profile: detect_btrfs_profile(&meta_dir),
                used: read_u64(&meta_dir.join("bytes_used")),
                total: read_u64(&meta_dir.join("total_bytes")),
                reserved: read_u64(&meta_dir.join("bytes_reserved")),
                may_use: read_u64(&meta_dir.join("bytes_may_use")),
                pinned: read_u64(&meta_dir.join("bytes_pinned")),
                disk_used: read_u64(&meta_dir.join("disk_used")),
                disk_total: meta_disk_total,
            },
            data: BtrfsAllocation {
                profile: detect_btrfs_profile(&data_dir),
                used: read_u64(&data_dir.join("bytes_used")),
                total: read_u64(&data_dir.join("total_bytes")),
                reserved: 0,
                may_use: 0,
                pinned: 0,
                disk_used: read_u64(&data_dir.join("disk_used")),
                disk_total: data_disk_total,
            },
            data_size_classes: BtrfsSizeClasses {
                small: size_classes_kv.get("small").copied().unwrap_or(0),
                medium: size_classes_kv.get("medium").copied().unwrap_or(0),
                large: size_classes_kv.get("large").copied().unwrap_or(0),
            },
            system_disk_total: sys_disk_total,
            global_rsv_size: read_u64(&alloc.join("global_rsv_size")),
            global_rsv_reserved: read_u64(&alloc.join("global_rsv_reserved")),
            commits: BtrfsCommits {
                count: commit_count,
                cur_ms,
                last_ms,
                max_ms,
                total_ms,
                rate_per_min: commit_rate,
                history: history.clone(),
            },
            discard: BtrfsDiscard {
                bytes: read_u64(&discard_dir.join("discardable_bytes")),
                extents: read_u64(&discard_dir.join("discardable_extents")),
                saved_bytes: read_u64(&discard_dir.join("discard_bytes_saved")),
            },
        })
    }

    fn collect_ext4(&mut self, dev: &str, now_ms: u64) -> Ext4Stats {
        let dir = self.sys_root.join("fs/ext4").join(dev);
        let jbd2_text = find_jbd2_info(&self.proc_root.join("fs/jbd2"), dev);
        let jbd2 = jbd2_text.as_deref().and_then(parse_jbd2_info).map(|mut j| {
            j.rate_per_min = rate_per_min(
                self.jbd2_prev.insert(dev.to_owned(), CounterSample { count: j.transactions, at_ms: now_ms }),
                CounterSample { count: j.transactions, at_ms: now_ms },
            );
            let hist = self.jbd2_history.entry(dev.to_owned()).or_default();
            hist.push(j.avg_commit_ms);
            if hist.len() > SPARKLINE_COUNT {
                let drop_n = hist.len() - SPARKLINE_COUNT;
                hist.drain(..drop_n);
            }
            j.history = hist.clone();
            j
        });
        Ext4Stats {
            device: dev.to_owned(),
            errors_count: read_u64(&dir.join("errors_count")),
            warning_count: read_u64(&dir.join("warning_count")),
            last_error_msg: read_text(&dir.join("last_error_msg")),
            lifetime_write_bytes: read_u64(&dir.join("lifetime_write_kbytes")).saturating_mul(1024),
            session_write_bytes: read_u64(&dir.join("session_write_kbytes")).saturating_mul(1024),
            delayed_alloc_blocks: read_u64(&dir.join("delayed_allocation_blocks")),
            extent_cache_hits: read_u64(&dir.join("extent_cache_hits")),
            extent_cache_misses: read_u64(&dir.join("extent_cache_misses")),
            jbd2,
        }
    }

    fn collect_xfs(&self, dev: &str, global: Option<&XfsGlobalStats>) -> XfsStats {
        let log_dir = self.sys_root.join("fs/xfs").join(dev).join("log");
        let g = global.copied().unwrap_or_default();
        XfsStats {
            device: dev.to_owned(),
            log_head_lsn: read_text(&log_dir.join("log_head_lsn")),
            log_tail_lsn: read_text(&log_dir.join("log_tail_lsn")),
            log_writes: g.log_writes,
            log_blocks: g.log_blocks,
            log_force: g.log_force,
            log_force_sleep: g.log_force_sleep,
            inode_found: g.inode_found,
            inode_missed: g.inode_missed,
            dir_lookups: g.dir_lookups,
        }
    }

    fn collect_zfs(&mut self, pool: &str, arc: Option<&ZfsArcStats>, now_ms: u64) -> ZfsStats {
        let pool_dir = self.proc_root.join("spl/kstat/zfs").join(pool);
        let state = {
            let s = read_text(&pool_dir.join("state"));
            if s.is_empty() { "ONLINE".to_owned() } else { s }
        };
        let io = parse_zfs_pool_io(&read_text(&pool_dir.join("io")));
        let (mut read_bps, mut write_bps) = (0u64, 0u64);
        if let Some(io) = io {
            let cur = ZfsIoPrev { read_bytes: io.nread, write_bytes: io.nwritten, at_ms: now_ms };
            if let Some(old) = self.zfs_prev.insert(pool.to_owned(), cur) {
                let dt_ms = now_ms.saturating_sub(old.at_ms);
                if dt_ms > 0 {
                    if cur.read_bytes >= old.read_bytes {
                        read_bps = ((cur.read_bytes - old.read_bytes) as f64 * 1000.0 / dt_ms as f64) as u64;
                    }
                    if cur.write_bytes >= old.write_bytes {
                        write_bps = ((cur.write_bytes - old.write_bytes) as f64 * 1000.0 / dt_ms as f64) as u64;
                    }
                }
            }
        }
        let last_txg_ms = parse_zfs_last_txg_ms(&read_text(&pool_dir.join("txgs")));
        let hist = self.zfs_txg_history.entry(pool.to_owned()).or_default();
        if let Some(ms) = last_txg_ms {
            hist.push(ms);
            if hist.len() > SPARKLINE_COUNT {
                let drop_n = hist.len() - SPARKLINE_COUNT;
                hist.drain(..drop_n);
            }
        }
        let arc = arc.copied().unwrap_or_default();
        let total = arc.hits.saturating_add(arc.misses);
        let arc_hit_pct = if total > 0 {
            (arc.hits as f64 / total as f64 * 100.0) as f32
        } else {
            0.0
        };
        ZfsStats {
            pool: pool.to_owned(),
            state,
            arc_size: arc.size,
            arc_c_max: arc.c_max,
            arc_hit_pct,
            arc_meta_used: arc.meta_used,
            arc_meta_limit: arc.meta_limit,
            read_bps,
            write_bps,
            wait_queue: io.map_or(0, |v| v.wcnt),
            run_queue: io.map_or(0, |v| v.rcnt),
            last_txg_ms,
            txg_history: hist.clone(),
        }
    }

    fn collect_f2fs(&self, dev: &str) -> F2fsStats {
        let dir = self.sys_root.join("fs/f2fs").join(dev);
        F2fsStats {
            device: dev.to_owned(),
            lifetime_write_bytes: read_u64(&dir.join("lifetime_write_kbytes")).saturating_mul(1024),
            dirty_segments: read_u64(&dir.join("dirty_segments")),
            free_segments: read_u64(&dir.join("free_segments")),
            ovp_segments: read_u64(&dir.join("ovp_segments")),
            moved_blocks_fg: read_u64(&dir.join("moved_blocks_foreground")),
            moved_blocks_bg: read_u64(&dir.join("moved_blocks_background")),
            discard_plist_util: read_u64(&dir.join("discard_plist_util")),
        }
    }

    fn collect_bcachefs(&self, source: &str) -> Option<BcachefsStats> {
        let base = self.sys_root.join("fs/bcachefs");
        let entries = std::fs::read_dir(&base).ok()?;
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let Some(uuid) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let dir = entry.path();
            let mut devs = 0usize;
            if let Ok(sub) = std::fs::read_dir(&dir) {
                for s in sub.flatten() {
                    if s.file_name().to_str().is_some_and(|n| n.starts_with("dev-")) {
                        devs += 1;
                    }
                }
            }
            // Match by UUID if present in source, else take first available.
            if source.contains(&uuid) || devs > 0 {
                return Some(BcachefsStats {
                    uuid,
                    devices: devs,
                    btree_cache_bytes: read_u64(&dir.join("btree_cache_size")),
                    dirty_data_bytes: read_u64(&dir.join("dirty_data")),
                });
            }
        }
        None
    }

    fn collect_nfs(
        &mut self,
        mount_point: &str,
        source: &str,
        options: &[String],
        raw: Option<&RawNfsMount>,
        now_ms: u64,
    ) -> NfsStats {
        let mut version = String::new();
        let mut rsize = 0u64;
        let mut wsize = 0u64;
        for opt in options {
            if let Some(v) = opt.strip_prefix("vers=") {
                version = format!("v{v}");
            } else if let Some(v) = opt.strip_prefix("rsize=") {
                rsize = v.parse().unwrap_or(0);
            } else if let Some(v) = opt.strip_prefix("wsize=") {
                wsize = v.parse().unwrap_or(0);
            }
        }
        let mut stats = NfsStats {
            server_export: source.to_owned(),
            version,
            rsize,
            wsize,
            ..NfsStats::default()
        };
        let Some(raw) = raw else {
            return stats;
        };
        let cur = NfsPrev {
            read_bytes: raw.server_read_bytes,
            write_bytes: raw.server_write_bytes,
            total_ops: raw.total_ops,
            at_ms: now_ms,
        };
        if let Some(old) = self.nfs_prev.insert(mount_point.to_owned(), cur) {
            let dt_ms = now_ms.saturating_sub(old.at_ms);
            if dt_ms > 0 {
                if cur.read_bytes >= old.read_bytes {
                    stats.read_bps = ((cur.read_bytes - old.read_bytes) as f64 * 1000.0 / dt_ms as f64) as u64;
                }
                if cur.write_bytes >= old.write_bytes {
                    stats.write_bps = ((cur.write_bytes - old.write_bytes) as f64 * 1000.0 / dt_ms as f64) as u64;
                }
                if cur.total_ops >= old.total_ops {
                    stats.ops_per_sec = ((cur.total_ops - old.total_ops) as f64 * 1000.0 / dt_ms as f64) as f32;
                }
            }
        }
        stats.avg_read_rtt_ms = raw.read_op.avg_rtt_ms();
        stats.avg_write_rtt_ms = raw.write_op.avg_rtt_ms();
        stats.avg_commit_rtt_ms = raw.commit_op.avg_rtt_ms();
        stats.retransmits = raw.retransmits;
        stats.timeouts = raw.timeouts;
        stats.errors = raw.errors;
        stats
    }
}

fn fs_sort_rank(fs: &MountedFs) -> (u8, u8) {
    let primary = if fs.mount_point == "/" || fs.extra_mounts.iter().any(|m| m == "/home") {
        0
    } else if fs.mount_point == "/home" {
        1
    } else {
        2
    };
    let kind = match fs.detail {
        FsDetail::Btrfs(_) => 0,
        FsDetail::Zfs(_) | FsDetail::Ext4(_) | FsDetail::Xfs(_) | FsDetail::F2fs(_) | FsDetail::Bcachefs(_) => 1,
        FsDetail::Generic if fs.fstype != "tmpfs" => 2,
        FsDetail::Nfs(_) => 3,
        FsDetail::Generic => 4,
    };
    (primary, kind)
}

pub fn compute_overall_health(
    filesystems: &[MountedFs],
    psi_io: Option<&PsiIo>,
    psi_mem: Option<&PsiIo>,
    nvme: &[NvmeHealth],
    swap: &SwapZramStats,
) -> FsHealth {
    let mut worst = FsHealth::ok("Calm", "No disk or filesystem needs attention");
    for fs in filesystems {
        if fs.health.level > worst.level {
            let FsHealth { level, label, reason } = fs.health.clone();
            worst = FsHealth { level, label, reason: format!("{} · {reason}", fs.mount_point) };
        }
    }
    for dev in nvme {
        let h = if dev.is_crit() {
            Some(FsHealth::crit(
                "NVMe hot",
                format!("{} at {}°C", dev.ctrl, dev.temp_c.unwrap_or(0)),
            ))
        } else if dev.is_warn() {
            Some(FsHealth::warn(
                "NVMe warm",
                format!("{} at {}°C", dev.ctrl, dev.temp_c.unwrap_or(0)),
            ))
        } else {
            None
        };
        if let Some(h) = h && h.level > worst.level {
            worst = h;
        }
    }
    if swap.oom_kills_delta > 0 {
        let h = FsHealth::crit("OOM kill", format!("{} kernel OOM kill(s)", swap.oom_kills_delta));
        if h.level > worst.level {
            worst = h;
        }
    }
    if let Some(psi) = psi_io {
        let psi_health = if psi.full_avg10 >= 15.0 || psi.some_avg10 >= 40.0 {
            Some(FsHealth::crit(
                "Stalling",
                format!("Some tasks waited for the disk {:.0}% of the time, all {:.0}%", psi.some_avg10, psi.full_avg10),
            ))
        } else if psi.full_avg10 >= 5.0 || psi.some_avg10 >= 15.0 {
            Some(FsHealth::warn(
                "Waiting",
                format!("Some tasks waited for the disk {:.0}% of the time, all {:.0}%", psi.some_avg10, psi.full_avg10),
            ))
        } else {
            None
        };
        if let Some(h) = psi_health && h.level > worst.level {
            worst = h;
        }
    }
    if let Some(psi) = psi_mem {
        let mem_h = if psi.full_avg10 >= 10.0 || psi.some_avg10 >= 30.0 {
            Some(FsHealth::crit(
                "Mem stall",
                format!("Memory PSI some {:.1}% full {:.1}%", psi.some_avg10, psi.full_avg10),
            ))
        } else if psi.full_avg10 >= 2.0 || psi.some_avg10 >= 10.0 {
            Some(FsHealth::warn(
                "Mem tight",
                format!("Memory PSI some {:.1}% full {:.1}%", psi.some_avg10, psi.full_avg10),
            ))
        } else {
            None
        };
        if let Some(h) = mem_h && h.level > worst.level {
            worst = h;
        }
    }
    worst
}

pub fn classify_fs_health(
    detail: &FsDetail,
    space: Option<&FsSpace>,
    psi: Option<&PsiIo>,
) -> FsHealth {
    match detail {
        FsDetail::Btrfs(b) => classify_btrfs_health(b, psi),
        FsDetail::Ext4(e) => {
            if e.errors_count > 0 {
                return FsHealth::crit("FS errors", format!("{} ext4 errors recorded", e.errors_count));
            }
            if let Some(j) = &e.jbd2 && j.avg_commit_ms >= 500 {
                return FsHealth::crit("Slow journal", format!("JBD2 avg commit {} ms", j.avg_commit_ms));
            }
            if let Some(h) = classify_space_health(space) {
                return h;
            }
            if e.warning_count > 0 {
                return FsHealth::warn("Warnings", format!("{} ext4 warnings", e.warning_count));
            }
            if let Some(j) = &e.jbd2 && j.avg_commit_ms >= 150 {
                return FsHealth::warn("Journal busy", format!("JBD2 avg commit {} ms", j.avg_commit_ms));
            }
            FsHealth::ok("Calm", "No ext4 errors")
        }
        FsDetail::Zfs(z) => {
            if z.state != "ONLINE" {
                return FsHealth::crit(&z.state, format!("ZFS pool {} is {}", z.pool, z.state));
            }
            if let Some(ms) = z.last_txg_ms && ms >= 500 {
                return FsHealth::crit("TXG stall", format!("Last TXG sync {ms} ms"));
            }
            if let Some(h) = classify_space_health(space) {
                return h;
            }
            if z.arc_size > 0 && z.arc_hit_pct < 70.0 {
                return FsHealth::warn("ARC cold", format!("ARC hit ratio {:.0}%", z.arc_hit_pct));
            }
            FsHealth::ok("Calm", "The ZFS pool is online")
        }
        FsDetail::F2fs(f) => {
            if let Some(h) = classify_space_health(space) {
                return h;
            }
            let total_seg = f.dirty_segments.saturating_add(f.free_segments);
            if total_seg > 0 && f.free_segments * 10 < total_seg {
                return FsHealth::warn("GC tight", format!("{} free segments", f.free_segments));
            }
            FsHealth::ok("Calm", "Enough free segments")
        }
        FsDetail::Nfs(n) => {
            if n.timeouts > 0 {
                return FsHealth::crit("RPC timeout", format!("{} NFS timeouts", n.timeouts));
            }
            if n.retransmits > 0 {
                return FsHealth::warn("Retransmits", format!("{} RPC retransmits", n.retransmits));
            }
            FsHealth::ok("Online", "The NFS server answers")
        }
        FsDetail::Xfs(_) | FsDetail::Bcachefs(_) | FsDetail::Generic => {
            classify_space_health(space).unwrap_or_else(|| FsHealth::ok("Calm", "Enough free space"))
        }
    }
}

fn classify_space_health(space: Option<&FsSpace>) -> Option<FsHealth> {
    let space = space?;
    let pct = space.used_pct();
    if pct >= 95.0 {
        return Some(FsHealth::crit(FULL, format!("{pct:.0}% space used")));
    }
    if let Some(ipct) = space.inode_pct() && ipct >= 90.0 {
        return Some(FsHealth::crit("Inodes full", format!("{ipct:.0}% inodes used")));
    }
    if pct >= 85.0 {
        return Some(FsHealth::warn(TIGHT, format!("{pct:.0}% space used")));
    }
    if let Some(ipct) = space.inode_pct() && ipct >= 80.0 {
        return Some(FsHealth::warn("Inodes high", format!("{ipct:.0}% inodes used")));
    }
    None
}

pub fn classify_btrfs_health(b: &BtrfsStats, psi: Option<&PsiIo>) -> FsHealth {
    let cur_ms = b.commits.cur_ms;
    let last_ms = b.commits.last_ms;
    let rsv_ratio = if b.global_rsv_size > 0 {
        b.global_rsv_reserved as f64 / b.global_rsv_size as f64
    } else {
        1.0
    };
    let unalloc_ratio = if b.total_device_bytes > 0 {
        b.unallocated_bytes as f64 / b.total_device_bytes as f64
    } else {
        1.0
    };
    let meta_eff_ratio = if b.metadata.total > 0 {
        (b.metadata.used + b.metadata.reserved + b.metadata.may_use) as f64 / b.metadata.total as f64
    } else {
        0.0
    };
    let meta_used_ratio = if b.metadata.total > 0 {
        b.metadata.used as f64 / b.metadata.total as f64
    } else {
        0.0
    };
    let psi_some = psi.map_or(0.0, |p| p.some_avg10);
    let psi_full = psi.map_or(0.0, |p| p.full_avg10);

    if b.device_errors > 0 {
        return FsHealth::crit("Device errors", format!("{} device I/O or checksum errors", b.device_errors));
    }
    if b.missing_devices > 0 {
        return FsHealth::crit("Degraded", format!("{} missing", crate::display::plural(b.missing_devices, "pool device")));
    }
    if cur_ms >= 500 || last_ms >= 500 {
        return FsHealth::crit("Thrashing", format!("Commit latency {}", format_duration_ms(cur_ms.max(last_ms))));
    }
    if rsv_ratio < 0.80 {
        return FsHealth::crit("Reserve low", format!("Global metadata reserve at {:.0}%", rsv_ratio * 100.0));
    }
    if unalloc_ratio < 0.10 {
        return FsHealth::crit("Pool full", format!("Only {:.0}% of the pool unallocated", unalloc_ratio * 100.0));
    }
    if meta_eff_ratio >= 0.90 {
        return FsHealth::crit("Metadata full", format!("Effective metadata pressure {:.0}%", meta_eff_ratio * 100.0));
    }
    if psi_full >= 15.0 || psi_some >= 40.0 {
        return FsHealth::crit("Stalling", format!("Some tasks waited for the disk {psi_some:.0}% of the time, all {psi_full:.0}%"));
    }

    if !b.exclusive_op.is_empty() && b.exclusive_op != "none" {
        return FsHealth::warn(&b.exclusive_op, format!("Exclusive op: {}", b.exclusive_op));
    }
    if cur_ms >= 150 || last_ms >= 150 {
        return FsHealth::warn("Busy", format!("Commit latency {}", format_duration_ms(cur_ms.max(last_ms))));
    }
    if psi_full >= 5.0 || psi_some >= 15.0 {
        return FsHealth::warn("Waiting", format!("Some tasks waited for the disk {psi_some:.0}% of the time, all {psi_full:.0}%"));
    }
    if b.commits.rate_per_min.is_some_and(|r| r >= 15.0) {
        return FsHealth::warn("Busy", format!("{:.1} commits/min", b.commits.rate_per_min.unwrap_or(0.0)));
    }
    if unalloc_ratio < 0.20 {
        return FsHealth::warn("Pool tight", format!("{:.0}% of the pool unallocated", unalloc_ratio * 100.0));
    }
    if meta_used_ratio >= 0.80 {
        return FsHealth::warn("Metadata filling", format!("Metadata chunks {:.0}% full", meta_used_ratio * 100.0));
    }
    if b.discard.extents >= 150_000 {
        return FsHealth::warn("Trim queue", format!("{} discardable extents", format_compact_count(b.discard.extents)));
    }

    FsHealth::ok("Calm", "Metadata and commits are fine")
}

// ---------------------------------------------------------------------------
// Low-level Linux parsers (pure functions for easy unit testing)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct MountEntry {
    dev: String,
    mount_point: String,
    fstype: String,
    source: String,
    options: Vec<String>,
    read_only: bool,
}

#[derive(Clone, Debug)]
struct GroupedMount {
    mount_point: String,
    extra_mounts: Vec<String>,
    fstype: String,
    source: String,
    options: Vec<String>,
    read_only: bool,
}

fn unescape_mount_path(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len()
            && let Ok(val) = u8::from_str_radix(&s[i + 1..i + 4], 8)
        {
            out.push(val as char);
            i += 4;
            continue;
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_ignored_fs(fstype: &str, mount_point: &str) -> bool {
    const IGNORED: &[&str] = &[
        "proc", "sysfs", "devtmpfs", "devpts", "tmpfs_cred", "cgroup", "cgroup2",
        "pstore", "bpf", "securityfs", "tracefs", "debugfs", "configfs", "fusectl",
        "autofs", "mqueue", "hugetlbfs", "efivarfs", "binfmt_misc", "rpc_pipefs",
        "nsfs", "ramfs", "selinuxfs", "fuse.portal", "fuse.gvfsd-fuse",
        "fuse.xdg-document-portal", "overlay", "squashfs",
    ];
    if IGNORED.contains(&fstype) {
        return true;
    }
    if fstype.starts_with("fuse.") && mount_point.starts_with("/tmp/.mount_") {
        return true;
    }
    if fstype == "tmpfs"
        && (mount_point.starts_with("/run/credentials/")
            || mount_point.starts_with("/run/systemd/")
            || mount_point.starts_with("/run/lock"))
    {
        return true;
    }
    false
}

fn is_network_fs(fstype: &str) -> bool {
    matches!(fstype, "nfs" | "nfs4" | "cifs" | "smb3" | "fuse.sshfs" | "glusterfs" | "ceph")
}

/// Only call `statvfs` on local kernel-backed filesystems so network, FUSE, or 9p mounts can
/// never stall sampling.
fn is_safe_local_statvfs_fs(fstype: &str) -> bool {
    matches!(
        fstype,
        "btrfs"
            | "ext4"
            | "ext3"
            | "ext2"
            | "xfs"
            | "zfs"
            | "f2fs"
            | "bcachefs"
            | "vfat"
            | "exfat"
            | "ntfs3"
            | "tmpfs"
    )
}

fn parse_mountinfo(text: &str) -> Vec<MountEntry> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let lparts: Vec<&str> = left.split(' ').collect();
        let rparts: Vec<&str> = right.split(' ').collect();
        if lparts.len() < 6 || rparts.len() < 3 {
            continue;
        }
        let dev = lparts[2].to_owned();
        let mount_point = unescape_mount_path(lparts[4]);
        let mount_opts = lparts[5];
        let fstype = rparts[0].to_owned();
        let source = unescape_mount_path(rparts[1]);
        let super_opts = rparts[2];

        if is_ignored_fs(&fstype, &mount_point) {
            continue;
        }
        let mut options = Vec::new();
        let mut read_only = false;
        for opt in mount_opts.split(',').chain(super_opts.split(',')) {
            if opt == "ro" {
                read_only = true;
            }
            if !opt.is_empty() && !options.iter().any(|o| o == opt) {
                options.push(opt.to_owned());
            }
        }
        out.push(MountEntry { dev, mount_point, fstype, source, options, read_only });
    }
    out
}

fn group_mounts(mounts: &[MountEntry], btrfs_by_dev: &HashMap<String, String>) -> Vec<GroupedMount> {
    let mut groups: Vec<GroupedMount> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();

    for m in mounts {
        let key = if m.fstype == "btrfs" {
            device_basename(&m.source)
                .and_then(|d| btrfs_by_dev.get(&d).cloned())
                .map(|uuid| format!("btrfs:{uuid}"))
                .unwrap_or_else(|| format!("btrfs:{}", m.dev))
        } else if m.fstype == "zfs" || is_network_fs(&m.fstype) {
            format!("{}:{}", m.fstype, m.mount_point)
        } else {
            format!("{}:{}", m.fstype, m.dev)
        };

        if let Some(&idx) = index_by_key.get(&key) {
            let g = &mut groups[idx];
            if m.mount_point == "/" && g.mount_point != "/" {
                let prev = std::mem::replace(&mut g.mount_point, m.mount_point.clone());
                g.extra_mounts.push(prev);
            } else if m.mount_point != g.mount_point
                && !g.extra_mounts.iter().any(|x| x == &m.mount_point)
            {
                g.extra_mounts.push(m.mount_point.clone());
            }
        } else {
            index_by_key.insert(key, groups.len());
            groups.push(GroupedMount {
                mount_point: m.mount_point.clone(),
                extra_mounts: Vec::new(),
                fstype: m.fstype.clone(),
                source: m.source.clone(),
                options: m.options.clone(),
                read_only: m.read_only,
            });
        }
    }
    groups
}

fn device_basename(source: &str) -> Option<String> {
    let rest = source.strip_prefix("/dev/")?;
    // Resolve /dev/mapper or symlinks when present.
    if let Ok(real) = std::fs::canonicalize(source)
        && let Some(name) = real.file_name().and_then(|n| n.to_str())
    {
        return Some(name.to_owned());
    }
    rest.rsplit('/').next().filter(|s| !s.is_empty()).map(str::to_owned)
}

fn stat_fs(mount_point: &str) -> Option<FsSpace> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::ffi::OsStrExt as _;
        let cpath = std::ffi::CString::new(Path::new(mount_point).as_os_str().as_bytes()).ok()?;
        let mut st = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: `cpath` is NUL-terminated and `st` is initialized by `statvfs` on success.
        let st = unsafe {
            if libc::statvfs(cpath.as_ptr(), st.as_mut_ptr()) != 0 {
                return None;
            }
            st.assume_init()
        };
        let frsize = st.f_frsize as u64;
        let total = (st.f_blocks as u64).saturating_mul(frsize);
        let free = (st.f_bfree as u64).saturating_mul(frsize);
        let avail = (st.f_bavail as u64).saturating_mul(frsize);
        let total_inodes = st.f_files as u64;
        let used_inodes = total_inodes.saturating_sub(st.f_ffree as u64);
        Some(FsSpace {
            total_bytes: total,
            used_bytes: total.saturating_sub(free),
            avail_bytes: avail,
            total_inodes,
            used_inodes,
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = mount_point;
        None
    }
}

fn read_text(path: &Path) -> String {
    std::fs::read_to_string(path).map(|s| s.trim().to_owned()).unwrap_or_default()
}

fn read_u64(path: &Path) -> u64 {
    read_text(path).parse().unwrap_or(0)
}

fn parse_kv_u64(text: &str) -> HashMap<String, u64> {
    let mut out = HashMap::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(k), Some(v)) = (parts.next(), parts.next())
            && let Ok(num) = v.parse::<u64>()
        {
            out.insert(k.to_owned(), num);
        }
    }
    out
}

fn parse_selected_bracket(text: &str) -> String {
    if let Some(start) = text.find('[')
        && let Some(end) = text[start + 1..].find(']')
    {
        return text[start + 1..start + 1 + end].to_owned();
    }
    text.split_whitespace().next().unwrap_or_default().to_owned()
}

fn detect_btrfs_profile(alloc_dir: &Path) -> String {
    let mut names = Vec::new();
    if let Ok(entries) = std::fs::read_dir(alloc_dir) {
        let mut sorted: Vec<_> = entries.flatten().collect();
        sorted.sort_by_key(|e| e.file_name());
        for entry in sorted {
            if entry.file_type().is_ok_and(|t| t.is_dir())
                && let Some(name) = entry.file_name().to_str()
            {
                let nice = match name.to_ascii_lowercase().as_str() {
                    "single" => "single".to_owned(),
                    "dup" => "DUP".to_owned(),
                    "raid0" => "RAID0".to_owned(),
                    "raid1" => "RAID1".to_owned(),
                    "raid1c3" => "RAID1C3".to_owned(),
                    "raid1c4" => "RAID1C4".to_owned(),
                    "raid5" => "RAID5".to_owned(),
                    "raid6" => "RAID6".to_owned(),
                    "raid10" => "RAID10".to_owned(),
                    other => other.to_ascii_uppercase(),
                };
                names.push(nice);
            }
        }
    }
    if names.is_empty() { "unknown".to_owned() } else { names.join("+") }
}

fn device_kind(names: &[String]) -> String {
    if names.is_empty() {
        return "dev".to_owned();
    }
    let mut kinds = HashSet::new();
    for name in names {
        let k = if name.starts_with("nvme") {
            "NVMe"
        } else if name.starts_with("sd") {
            "SATA"
        } else if name.starts_with("vd") {
            "virtio"
        } else if name.starts_with("mmcblk") {
            "MMC"
        } else {
            "dev"
        };
        kinds.insert(k);
    }
    if kinds.len() == 1 {
        kinds.into_iter().next().unwrap().to_owned()
    } else {
        "dev".to_owned()
    }
}

fn short_dev_name(name: &str) -> String {
    if let Some(idx) = name.find("n1p") {
        return name[..idx].to_owned();
    }
    if let Some((base, rest)) = name.rsplit_once('p')
        && !base.is_empty()
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return base.to_owned();
    }
    name.to_owned()
}

fn list_btrfs_uuids(btrfs_root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(btrfs_root) {
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if name == "features" {
                continue;
            }
            if entry.path().join("allocation").is_dir() {
                out.push(name);
            }
        }
    }
    out.sort();
    out
}

fn read_block_device(dir: &Path, name: &str) -> Option<RawBlockDevice> {
    let stat_text = read_text(&dir.join("stat"));
    if stat_text.is_empty() && !dir.join("size").exists() {
        return None;
    }
    let size_bytes = read_u64(&dir.join("size")).saturating_mul(512);
    let vals: Vec<u64> = stat_text
        .split_whitespace()
        .map(|s| s.parse().unwrap_or(0))
        .collect();
    let s = |i: usize| vals.get(i).copied().unwrap_or(0);
    let inflight_text = read_text(&dir.join("inflight"));
    let inf: Vec<u64> = inflight_text
        .split_whitespace()
        .filter_map(|p| p.parse().ok())
        .collect();
    let (read_inflight, write_inflight) = if inf.len() >= 2 {
        (inf[0], inf[1])
    } else if inf.len() == 1 {
        (inf[0], 0)
    } else {
        (s(8), 0)
    };
    Some(RawBlockDevice {
        name: name.to_owned(),
        size_bytes,
        read_bytes: s(2).saturating_mul(512),
        write_bytes: s(6).saturating_mul(512),
        io_ticks_ms: s(9),
        read_inflight,
        write_inflight,
        discard_ios: s(11),
    })
}

fn rate_per_min(prev: Option<CounterSample>, cur: CounterSample) -> Option<f32> {
    let prev = prev?;
    let dt = cur.at_ms.checked_sub(prev.at_ms)?;
    let dc = cur.count.checked_sub(prev.count)?;
    if dt == 0 {
        return None;
    }
    Some((dc as f64 * 60_000.0 / dt as f64) as f32)
}

fn parse_psi_io(text: &str) -> Option<PsiIo> {
    if text.is_empty() {
        return None;
    }
    let mut psi = PsiIo::default();
    let mut found = false;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(kind) = parts.next() else { continue };
        if kind != "some" && kind != "full" {
            continue;
        }
        for tok in parts {
            let Some((k, v)) = tok.split_once('=') else { continue };
            let Ok(num) = v.parse::<f32>() else { continue };
            match (kind, k) {
                ("some", "avg10") => { psi.some_avg10 = num; found = true; }
                ("some", "avg60") => { psi.some_avg60 = num; found = true; }
                ("some", "avg300") => { psi.some_avg300 = num; found = true; }
                ("full", "avg10") => { psi.full_avg10 = num; found = true; }
                ("full", "avg60") => { psi.full_avg60 = num; found = true; }
                ("full", "avg300") => { psi.full_avg300 = num; found = true; }
                _ => {}
            }
        }
    }
    found.then_some(psi)
}

fn parse_kernel_mem(text: &str) -> KernelMem {
    let mut mem = KernelMem::default();
    let mut swap_free = 0u64;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(k), Some(v)) = (parts.next(), parts.next()) else { continue };
        let Ok(kib) = v.parse::<u64>() else { continue };
        let bytes = kib.saturating_mul(1024);
        match k {
            "Dirty:" => mem.dirty_bytes = bytes,
            "Writeback:" => mem.writeback_bytes = bytes,
            "SReclaimable:" => mem.slab_reclaimable_bytes = bytes,
            "SUnreclaim:" => mem.slab_unreclaimable_bytes = bytes,
            "SwapTotal:" => mem.swap_total_bytes = bytes,
            "SwapFree:" => swap_free = bytes,
            _ => {}
        }
    }
    mem.swap_used_bytes = mem.swap_total_bytes.saturating_sub(swap_free);
    mem
}

fn parse_vmstat(text: &str) -> (u64, u64, u64) {
    let (mut pswpin, mut pswpout, mut oom_kill) = (0u64, 0u64, 0u64);
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(k), Some(v)) = (parts.next(), parts.next()) else { continue };
        let Ok(val) = v.parse::<u64>() else { continue };
        match k {
            "pswpin" => pswpin = val,
            "pswpout" => pswpout = val,
            "oom_kill" => oom_kill = val,
            _ => {}
        }
    }
    (pswpin, pswpout, oom_kill)
}

fn parse_zram_mm_stat(text: &str) -> Option<(u64, u64, u64)> {
    let vals: Vec<u64> = text.split_whitespace().filter_map(|s| s.parse().ok()).collect();
    if vals.len() < 3 {
        return None;
    }
    Some((vals[0], vals[1], vals[2]))
}

fn collect_zram_totals(block_dir: &Path) -> (u64, u64, u64) {
    let (mut orig, mut compr, mut used) = (0u64, 0u64, 0u64);
    if let Ok(entries) = std::fs::read_dir(block_dir) {
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
            if !name.starts_with("zram") {
                continue;
            }
            if let Some((o, c, u)) = parse_zram_mm_stat(&read_text(&entry.path().join("mm_stat"))) {
                orig = orig.saturating_add(o);
                compr = compr.saturating_add(c);
                used = used.saturating_add(u);
            }
        }
    }
    (orig, compr, used)
}

fn parse_net_dev(text: &str) -> Vec<(String, u64, u64, u64, u64)> {
    let mut out = Vec::new();
    for line in text.lines().skip(2) {
        let Some((iface, rest)) = line.split_once(':') else { continue };
        let name = iface.trim();
        if name.is_empty() || name == "lo" {
            continue;
        }
        let nums: Vec<u64> = rest.split_whitespace().filter_map(|s| s.parse().ok()).collect();
        if nums.len() < 11 {
            continue;
        }
        // rx_bytes (0), rx_errs (2), tx_bytes (8), tx_errs (10)
        out.push((name.to_owned(), nums[0], nums[8], nums[2], nums[10]));
    }
    out
}

fn collect_nvme_health(sys_root: &Path) -> Vec<NvmeHealth> {
    let nvme_root = sys_root.join("class/nvme");
    let Ok(entries) = std::fs::read_dir(&nvme_root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut sorted: Vec<_> = entries.flatten().collect();
    sorted.sort_by_key(|e| e.file_name());
    for entry in sorted {
        let Some(ctrl) = entry.file_name().to_str().map(str::to_owned) else { continue };
        let dir = entry.path();
        let model = read_text(&dir.join("model"));
        let dev_dir = dir.join("device");
        let link_speed = read_text(&dev_dir.join("current_link_speed"));
        let link_width = read_text(&dev_dir.join("current_link_width"));
        let (mut temp_c, mut temp_warn_c, mut temp_crit_c, mut temp_alarm) = (None, None, None, false);
        if let Ok(sub) = std::fs::read_dir(&dir) {
            for s in sub.flatten() {
                if s.file_name().to_str().is_some_and(|n| n.starts_with("hwmon")) {
                    let hp = s.path();
                    if let Ok(mc) = read_text(&hp.join("temp1_input")).parse::<i64>() {
                        temp_c = Some((mc / 1000) as i32);
                    }
                    if let Ok(mc) = read_text(&hp.join("temp1_max")).parse::<i64>() {
                        temp_warn_c = Some((mc / 1000) as i32);
                    }
                    if let Ok(mc) = read_text(&hp.join("temp1_crit")).parse::<i64>() {
                        temp_crit_c = Some((mc / 1000) as i32);
                    }
                    temp_alarm = read_u64(&hp.join("temp1_alarm")) > 0;
                    break;
                }
            }
        }
        out.push(NvmeHealth {
            ctrl,
            model,
            temp_c,
            temp_warn_c,
            temp_crit_c,
            temp_alarm,
            link_speed,
            link_width,
        });
    }
    out
}

fn collect_vfs(proc_root: &Path) -> VfsStats {
    let parse_nums = |rel: &str| -> Vec<u64> {
        read_text(&proc_root.join(rel))
            .split_whitespace()
            .filter_map(|s| s.parse().ok())
            .collect()
    };
    let dentry = parse_nums("sys/fs/dentry-state");
    let inode = parse_nums("sys/fs/inode-nr");
    let files = parse_nums("sys/fs/file-nr");
    let inotify = InotifyStats {
        max_user_watches: read_u64(&proc_root.join("sys/fs/inotify/max_user_watches")),
        max_user_instances: read_u64(&proc_root.join("sys/fs/inotify/max_user_instances")),
        tracked_instances: 0,
        tracked_watches: 0,
    };
    VfsStats {
        dentries: dentry.first().copied().unwrap_or(0),
        dentries_unused: dentry.get(1).copied().unwrap_or(0),
        inodes: inode.first().copied().unwrap_or(0),
        inodes_unused: inode.get(1).copied().unwrap_or(0),
        open_files: files.first().copied().unwrap_or(0),
        max_files: files.get(2).copied().unwrap_or(0),
        inotify,
    }
}

fn find_jbd2_info(jbd2_dir: &Path, dev: &str) -> Option<String> {
    let prefix = format!("{dev}-");
    let entries = std::fs::read_dir(jbd2_dir).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(s) = name.to_str()
            && (s == dev || s.starts_with(&prefix))
        {
            let text = read_text(&entry.path().join("info"));
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}

fn parse_jbd2_info(text: &str) -> Option<Jbd2Stats> {
    let mut stats = Jbd2Stats::default();
    let mut found = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some((num, _)) = trimmed.split_once(" transactions")
            && let Ok(tx) = num.trim().parse::<u64>()
        {
            stats.transactions = tx;
            found = true;
        } else if let Some(rest) = trimmed.strip_prefix("running:") {
            stats.running_ms = parse_first_u64(rest);
        } else if let Some(rest) = trimmed.strip_prefix("flushing:") {
            stats.flushing_ms = parse_first_u64(rest);
        } else if let Some(rest) = trimmed.strip_prefix("logging:") {
            stats.logging_ms = parse_first_u64(rest);
        } else if let Some(rest) = trimmed.strip_prefix("average:") {
            let ms = parse_first_u64(rest);
            if ms > 0 {
                stats.avg_commit_ms = ms;
            }
        } else if let Some(rest) = trimmed.strip_prefix("max:") {
            stats.max_commit_ms = parse_first_u64(rest);
        } else if let Some(rest) = trimmed.strip_prefix("handles:") {
            stats.handles_per_tx = parse_first_u64(rest);
        } else if let Some(rest) = trimmed.strip_prefix("blocks:") {
            stats.blocks_per_tx = parse_first_u64(rest);
        }
    }
    if stats.avg_commit_ms == 0 {
        stats.avg_commit_ms = stats.flushing_ms.saturating_add(stats.logging_ms);
    }
    found.then_some(stats)
}

fn parse_first_u64(s: &str) -> u64 {
    s.split(|c: char| !c.is_ascii_digit())
        .find(|p| !p.is_empty())
        .and_then(|p| p.parse().ok())
        .unwrap_or(0)
}

#[derive(Clone, Copy, Default)]
struct XfsGlobalStats {
    log_writes: u64,
    log_blocks: u64,
    log_force: u64,
    log_force_sleep: u64,
    inode_found: u64,
    inode_missed: u64,
    dir_lookups: u64,
}

fn parse_xfs_stats(text: &str) -> Option<XfsGlobalStats> {
    if text.is_empty() {
        return None;
    }
    let mut g = XfsGlobalStats::default();
    let mut found = false;
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let n = |i: usize| parts.get(i).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        match parts.first().copied() {
            Some("log") => {
                g.log_writes = n(1);
                g.log_blocks = n(2);
                g.log_force = n(4);
                g.log_force_sleep = n(5);
                found = true;
            }
            Some("ig") => {
                g.inode_found = n(2);
                g.inode_missed = n(1);
                found = true;
            }
            Some("dir") => {
                g.dir_lookups = n(1);
                found = true;
            }
            _ => {}
        }
    }
    found.then_some(g)
}

#[derive(Clone, Copy, Default)]
struct ZfsArcStats {
    size: u64,
    c_max: u64,
    hits: u64,
    misses: u64,
    meta_used: u64,
    meta_limit: u64,
}

fn parse_zfs_arcstats(text: &str) -> Option<ZfsArcStats> {
    if text.is_empty() {
        return None;
    }
    let mut arc = ZfsArcStats::default();
    let mut found = false;
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 3 {
            continue;
        }
        let Ok(val) = parts[2].parse::<u64>() else { continue };
        match parts[0] {
            "size" => { arc.size = val; found = true; }
            "c_max" => { arc.c_max = val; found = true; }
            "hits" => { arc.hits = val; found = true; }
            "misses" => { arc.misses = val; found = true; }
            "arc_meta_used" => { arc.meta_used = val; }
            "arc_meta_limit" => { arc.meta_limit = val; }
            _ => {}
        }
    }
    found.then_some(arc)
}

#[derive(Clone, Copy, Default)]
struct ZfsPoolIo {
    nread: u64,
    nwritten: u64,
    wcnt: u64,
    rcnt: u64,
}

fn parse_zfs_pool_io(text: &str) -> Option<ZfsPoolIo> {
    // 3rd line has whitespace-separated columns: nread nwritten reads writes wtime wlentime wupdate rtime rlentime rupdate wcnt rcnt
    let data = text.lines().nth(2)?;
    let vals: Vec<u64> = data.split_whitespace().filter_map(|s| s.parse().ok()).collect();
    if vals.len() < 12 {
        return None;
    }
    Some(ZfsPoolIo {
        nread: vals[0],
        nwritten: vals[1],
        wcnt: vals[10],
        rcnt: vals[11],
    })
}

fn parse_zfs_last_txg_ms(text: &str) -> Option<u64> {
    // Last completed ('C') TXG row; sync time column is typically index 10 in nanoseconds.
    for line in text.lines().rev() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 11 && parts[1] == "C"
            && let Ok(ns) = parts[10].parse::<u64>()
        {
            return Some(ns / 1_000_000);
        }
    }
    None
}

#[derive(Clone, Copy, Default)]
struct NfsOpStat {
    ops: u64,
    rtt_ms: u64,
}

impl NfsOpStat {
    fn avg_rtt_ms(self) -> Option<f32> {
        (self.ops > 0).then(|| self.rtt_ms as f32 / self.ops as f32)
    }
}

#[derive(Clone, Default)]
struct RawNfsMount {
    server_read_bytes: u64,
    server_write_bytes: u64,
    total_ops: u64,
    retransmits: u64,
    timeouts: u64,
    errors: u64,
    read_op: NfsOpStat,
    write_op: NfsOpStat,
    commit_op: NfsOpStat,
}

fn parse_mountstats(text: &str) -> HashMap<String, RawNfsMount> {
    let mut out = HashMap::new();
    let mut cur_mount: Option<String> = None;
    let mut cur = RawNfsMount::default();
    let mut in_ops = false;

    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("device ") {
            if let Some(mp) = cur_mount.take() {
                out.insert(mp, std::mem::take(&mut cur));
            }
            in_ops = false;
            if let Some((_, after)) = rest.split_once(" mounted on ")
                && let Some((mp, tail)) = after.split_once(" with fstype ")
                && (tail.starts_with("nfs ") || tail.starts_with("nfs4 "))
            {
                cur_mount = Some(mp.to_owned());
            }
            continue;
        }
        if cur_mount.is_none() {
            continue;
        }
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("bytes:") {
            let nums: Vec<u64> = rest.split_whitespace().filter_map(|s| s.parse().ok()).collect();
            if nums.len() >= 6 {
                cur.server_read_bytes = nums[4];
                cur.server_write_bytes = nums[5];
            }
        } else if trimmed == "per-op statistics" {
            in_ops = true;
        } else if in_ops && let Some((op_name, rest)) = trimmed.split_once(':') {
            let nums: Vec<u64> = rest.split_whitespace().filter_map(|s| s.parse().ok()).collect();
            if nums.len() >= 9 {
                let ops = nums[0];
                let ntrans = nums[1];
                let timeouts = nums[2];
                let rtt_ms = nums[6];
                let errors = nums[8];
                cur.total_ops = cur.total_ops.saturating_add(ops);
                cur.retransmits = cur.retransmits.saturating_add(ntrans.saturating_sub(ops));
                cur.timeouts = cur.timeouts.saturating_add(timeouts);
                cur.errors = cur.errors.saturating_add(errors);
                match op_name.trim() {
                    "READ" => cur.read_op = NfsOpStat { ops, rtt_ms },
                    "WRITE" => cur.write_op = NfsOpStat { ops, rtt_ms },
                    "COMMIT" => cur.commit_op = NfsOpStat { ops, rtt_ms },
                    _ => {}
                }
            }
        }
    }
    if let Some(mp) = cur_mount {
        out.insert(mp, cur);
    }
    out
}

// ---------------------------------------------------------------------------
// Zero-walk Git Worktrees discovery & Workspace/Agent/Subagent heuristic linker
// ---------------------------------------------------------------------------

const SKIP_DIRS: &[&str] = &[
    ".git", "node_modules", "target", ".cache", ".zig-cache", "venv", ".venv",
    "__pycache__", "build", "dist", ".npm", ".cargo", ".rustup", ".local",
    ".mozilla", ".config", "Games", "Downloads", "Android",
];

const AGENT_WORKTREE_ROOTS: &[&str] = &[
    ".paseo/worktrees",
    ".codex/worktrees",
    ".claude/worktrees",
];

/// In-memory lookup tables built once per scan from active `AppState` + `paseo.db`.
#[derive(Default)]
struct WorktreeCatalog {
    /// Canonical/normalized path -> WorktreeLink (active takes precedence over archived).
    by_path: HashMap<String, WorktreeLink>,
    /// hexu worktree slug -> workspace link (only when unique).
    by_slug: HashMap<String, Option<WorktreeLink>>,
    /// (repo_root, branch) -> workspace link (only when unique in that repo).
    by_repo_branch: HashMap<(String, String), Option<WorktreeLink>>,
    /// IDs (agent_id, workspace_id, subagent_id, provider_handle) -> link for path-token matching.
    by_token: HashMap<String, WorktreeLink>,
}

impl WorktreeCatalog {
    fn build(ctx: &WorktreeContext) -> Self {
        let mut cat = Self::default();
        // 1. Active workspaces first (highest priority).
        for ws in &ctx.workspaces {
            let link = WorktreeLink::Workspace {
                id: ws.id.clone(),
                title: ws.title.clone(),
                active: true,
                reason: "Active workspace directory".to_owned(),
            };
            cat.insert_path(&ws.cwd, link.clone());
            cat.by_token.entry(ws.id.clone()).or_insert_with(|| WorktreeLink::Workspace {
                id: ws.id.clone(),
                title: ws.title.clone(),
                active: true,
                reason: "Workspace ID in path".to_owned(),
            });
            if let Some(slug) = ws.worktree_slug.as_deref().filter(|s| s.len() >= 3) {
                cat.insert_unique_slug(slug, WorktreeLink::Workspace {
                    id: ws.id.clone(),
                    title: ws.title.clone(),
                    active: true,
                    reason: format!("Worktree slug `{slug}`"),
                });
            }
            if let (Some(root), Some(branch)) = (ws.project_root.as_deref(), ws.branch.as_deref())
                && !matches!(branch, "main" | "master" | "develop" | "HEAD")
                && !branch.starts_with('@')
            {
                cat.insert_unique_branch(root, branch, WorktreeLink::Workspace {
                    id: ws.id.clone(),
                    title: ws.title.clone(),
                    active: true,
                    reason: format!("Branch `{branch}`"),
                });
            }
        }
        // 2. Active agents.
        for agent in &ctx.agents {
            let link = WorktreeLink::Agent {
                id: agent.id.clone(),
                title: agent.title.clone(),
                workspace_id: agent.workspace_id.clone(),
                active: true,
                reason: "Active agent directory".to_owned(),
            };
            cat.insert_path(&agent.cwd, link);
            cat.by_token.entry(agent.id.clone()).or_insert_with(|| WorktreeLink::Agent {
                id: agent.id.clone(),
                title: agent.title.clone(),
                workspace_id: agent.workspace_id.clone(),
                active: true,
                reason: "Agent ID in path".to_owned(),
            });
        }
        // 2b. Live process working directories (catches child tools working in a worktree).
        for (cwd, title, agent_id, ws_id) in &ctx.active_process_cwds {
            let link = if let Some(aid) = agent_id {
                WorktreeLink::Agent {
                    id: aid.clone(),
                    title: title.clone(),
                    workspace_id: ws_id.clone(),
                    active: true,
                    reason: "Active process cwd".to_owned(),
                }
            } else if let Some(wid) = ws_id {
                WorktreeLink::Workspace {
                    id: wid.clone(),
                    title: title.clone(),
                    active: true,
                    reason: "Active process cwd".to_owned(),
                }
            } else {
                continue;
            };
            cat.insert_path(cwd, link);
        }
        // 3. Historical workspaces, agents, subagents, and provider handles from paseo.db.
        cat.load_from_db(ctx.server_id.as_deref());
        cat
    }

    fn insert_path(&mut self, raw_path: &str, link: WorktreeLink) {
        let norm = normalize_folder_path(raw_path);
        if norm.is_empty() {
            return;
        }
        self.by_path.entry(norm.clone()).or_insert_with(|| link.clone());
        if let Ok(canon) = std::fs::canonicalize(&norm)
            && let Some(s) = canon.to_str()
            && s != norm
        {
            self.by_path.entry(s.to_owned()).or_insert(link);
        }
    }

    fn insert_unique_slug(&mut self, slug: &str, link: WorktreeLink) {
        self.by_slug
            .entry(slug.to_owned())
            .and_modify(|slot| *slot = None)
            .or_insert(Some(link));
    }

    fn insert_unique_branch(&mut self, repo_root: &str, branch: &str, link: WorktreeLink) {
        let key = (normalize_folder_path(repo_root), branch.to_owned());
        self.by_repo_branch
            .entry(key)
            .and_modify(|slot| *slot = None)
            .or_insert(Some(link));
    }

    #[cfg(target_arch = "wasm32")]
    fn load_from_db(&mut self, _server_id: Option<&str>) {}

    #[cfg(not(target_arch = "wasm32"))]
    fn load_from_db(&mut self, server_id: Option<&str>) {
        let Some(home) = places::paseo_home() else { return };
        if let Some(expected) = server_id {
            let actual = std::fs::read_to_string(home.join("server-id")).unwrap_or_default();
            if actual.trim() != expected {
                return;
            }
        }
        let db_path = home.join("paseo.db");
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let Ok(db) = Connection::open_with_flags(&db_path, flags) else { return };
        let _ = db.busy_timeout(Duration::from_millis(500));
        crate::timeline_cache::configure_read_only_db(&db, 32_768, false);
        self.read_db(&db);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn read_db(&mut self, db: &Connection) {
        if let Err(error) = paseo_tables::create_views(db) {
            log::warn!("cannot read the agents of the daemon: {error}");
        }
        let tx = db.unchecked_transaction().ok();
        let conn: &Connection = tx.as_deref().unwrap_or(db);

        // Archived / historical workspaces.
        if let Ok(mut stmt) = conn.prepare(
            "SELECT id, cwd,
                    coalesce(json_extract(record, '$.title'), json_extract(record, '$.displayName'), id),
                    json_extract(record, '$.worktreeRoot'),
                    json_extract(record, '$.mainRepoRoot'),
                    json_extract(record, '$.branch'),
                    coalesce(json_extract(record, '$.archivedAt'), '') <> ''
             FROM paseo_workspaces",
        ) && let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, bool>(6)?,
            ))
        }) {
            for row in rows.flatten() {
                let (id, cwd, title, wt_root, main_root, branch, archived) = row;
                let active = !archived;
                let link = WorktreeLink::Workspace {
                    id: id.clone(),
                    title: title.clone(),
                    active,
                    reason: if active { "Workspace directory" } else { "Archived workspace directory" }.to_owned(),
                };
                self.insert_path(&cwd, link.clone());
                if let Some(wt) = wt_root.as_deref() {
                    self.insert_path(wt, link.clone());
                }
                self.by_token.entry(id.clone()).or_insert_with(|| WorktreeLink::Workspace {
                    id: id.clone(),
                    title: title.clone(),
                    active,
                    reason: "Workspace ID in path".to_owned(),
                });
                if let (Some(root), Some(br)) = (main_root.as_deref(), branch.as_deref())
                    && !matches!(br, "main" | "master" | "develop" | "HEAD")
                {
                    self.insert_unique_branch(root, br, WorktreeLink::Workspace {
                        id,
                        title,
                        active,
                        reason: format!("Branch `{br}`"),
                    });
                }
            }
        }

        // Historical agents & handles.
        let mut agent_meta: HashMap<String, (String, Option<String>)> = HashMap::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT id,
                    coalesce(nullif(json_extract(record, '$.title'), ''), id),
                    coalesce(json_extract(record, '$.cwd'), ''),
                    workspace_id
             FROM paseo_agents",
        ) && let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        }) {
            for row in rows.flatten() {
                let (id, title, cwd, ws) = row;
                let ws_opt = (!ws.is_empty()).then_some(ws);
                agent_meta.insert(id.clone(), (title.clone(), ws_opt.clone()));
                if !cwd.is_empty() {
                    self.insert_path(&cwd, WorktreeLink::Agent {
                        id: id.clone(),
                        title: title.clone(),
                        workspace_id: ws_opt.clone(),
                        active: false,
                        reason: "Agent directory".to_owned(),
                    });
                }
                self.by_token.entry(id.clone()).or_insert_with(|| WorktreeLink::Agent {
                    id,
                    title,
                    workspace_id: ws_opt,
                    active: false,
                    reason: "Agent ID in path".to_owned(),
                });
            }
        }

        // Provider handles (Claude, Codex, Antigravity, OpenCode, Cursor, etc.).
        if let Ok(mut stmt) = conn.prepare(
            "SELECT handle, provider, agent_id FROM paseo_sessions",
        ) && let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
        }) {
            for (handle, provider, agent_id) in rows.flatten() {
                if handle.len() < 8 {
                    continue;
                }
                if let Some((title, ws_opt)) = agent_meta.get(&agent_id) {
                    self.by_token.entry(handle).or_insert_with(|| WorktreeLink::Agent {
                        id: agent_id,
                        title: title.clone(),
                        workspace_id: ws_opt.clone(),
                        active: false,
                        reason: format!("{provider} handle in path"),
                    });
                }
            }
        }

        // Subagents from timeline_scopes (including their own worktree cwd when present).
        if let Ok(mut stmt) = conn.prepare(
            "SELECT agent_id, subagent_id,
                    coalesce(nullif(json_extract(descriptor, '$.title'), ''),
                             nullif(json_extract(descriptor, '$.role'), ''),
                             subagent_id),
                    coalesce(json_extract(descriptor, '$.cwd'),
                             json_extract(descriptor, '$.worktreePath'), '')
             FROM timeline_scopes
             WHERE subagent_id IS NOT NULL",
        ) && let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        }) {
            for (parent_id, sub_id, sub_title, sub_cwd) in rows.flatten() {
                let ws_opt = agent_meta.get(&parent_id).and_then(|(_, ws)| ws.clone());
                let link = WorktreeLink::Subagent {
                    parent_agent_id: parent_id,
                    subagent_id: sub_id.clone(),
                    title: sub_title,
                    workspace_id: ws_opt,
                    active: false,
                    reason: "Subagent worktree".to_owned(),
                };
                if !sub_cwd.is_empty() {
                    self.insert_path(&sub_cwd, link.clone());
                }
                if sub_id.len() >= 8 {
                    self.by_token.entry(sub_id).or_insert(link);
                }
            }
        }
        if let Some(tx) = tx {
            let _ = tx.commit();
        }
    }

    fn resolve(&self, repo_path: &str, wt_path: &str, wt_name: &str, branch: &str) -> Option<WorktreeLink> {
        let norm = normalize_folder_path(wt_path);
        // 1. Exact path match.
        if let Some(link) = self.by_path.get(&norm) {
            return Some(link.clone());
        }
        if let Ok(canon) = std::fs::canonicalize(&norm)
            && let Some(s) = canon.to_str()
            && let Some(link) = self.by_path.get(s)
        {
            return Some(link.clone());
        }
        // 2. Token match in path segments or worktree name (UUID, wks_..., toolu_..., provider handle).
        for seg in norm.split('/').rev().take(4).chain(std::iter::once(wt_name)) {
            if seg.len() >= 8 && let Some(link) = self.by_token.get(seg) {
                return Some(link.clone());
            }
            // Check dash/underscore-separated IDs inside a segment (e.g. "wt-<uuid>").
            if seg.len() >= 12 {
                for (tok_len, prefix) in [(36, ""), (20, "wks_")] {
                    if prefix.is_empty() {
                        if let Some(uuid) = extract_uuid_token(seg)
                            && let Some(link) = self.by_token.get(uuid)
                        {
                            return Some(link.clone());
                        }
                    } else if let Some(idx) = seg.find(prefix)
                        && seg.len() >= idx + tok_len
                        && let Some(link) = self.by_token.get(&seg[idx..idx + tok_len])
                    {
                        return Some(link.clone());
                    }
                }
            }
        }
        // 3. Unique hexu worktree slug match.
        if let Some(Some(link)) = self.by_slug.get(wt_name) {
            return Some(link.clone());
        }
        if let Some(last) = norm.rsplit('/').next()
            && let Some(Some(link)) = self.by_slug.get(last)
        {
            return Some(link.clone());
        }
        // 4. Unique branch match inside the same repo.
        if !branch.is_empty() && !branch.starts_with('@') {
            let key = (normalize_folder_path(repo_path), branch.to_owned());
            if let Some(Some(link)) = self.by_repo_branch.get(&key) {
                return Some(link.clone());
            }
        }
        None
    }
}

pub(crate) fn extract_uuid_token(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    if bytes.len() < 36 {
        return None;
    }
    for i in 0..=bytes.len() - 36 {
        let slice = &bytes[i..i + 36];
        if slice[8] == b'-'
            && slice[13] == b'-'
            && slice[18] == b'-'
            && slice[23] == b'-'
            && slice
                .iter()
                .enumerate()
                .all(|(k, &b)| matches!(k, 8 | 13 | 18 | 23) || b.is_ascii_hexdigit())
        {
            return std::str::from_utf8(slice).ok();
        }
    }
    None
}

fn resolve_gitfile_parent(gitfile: &Path) -> Option<(String, String)> {
    let text = read_text(gitfile);
    let line = text.lines().next()?;
    let gd_raw = line.strip_prefix("gitdir:")?.trim();
    if gd_raw.is_empty() {
        return None;
    }
    let gd = if Path::new(gd_raw).is_absolute() {
        PathBuf::from(gd_raw)
    } else {
        gitfile.parent()?.join(gd_raw)
    };
    let wt_parent = gd.parent()?;
    if wt_parent.file_name().and_then(|n| n.to_str()) != Some("worktrees") || !wt_parent.is_dir() {
        return None;
    }
    let git_dir = wt_parent.parent()?;
    let repo_dir = if git_dir.file_name().and_then(|n| n.to_str()) == Some(".git") {
        git_dir.parent()?
    } else {
        git_dir
    };
    let repo = std::fs::canonicalize(repo_dir).unwrap_or_else(|_| repo_dir.to_path_buf());
    let wt = std::fs::canonicalize(wt_parent).unwrap_or_else(|_| wt_parent.to_path_buf());
    Some((repo.to_str()?.to_owned(), wt.to_str()?.to_owned()))
}

fn discover_worktree_repos(home: &Path, places: &Places, shared: &[PathBuf]) -> BTreeMap<String, String> {
    let mut repos: BTreeMap<String, String> = BTreeMap::new();
    let mut add_repo = |repo: &Path, wt_dir: &Path| {
        if !wt_dir.is_dir() {
            return;
        }
        let rp = std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
        let wp = std::fs::canonicalize(wt_dir).unwrap_or_else(|_| wt_dir.to_path_buf());
        if let (Some(r), Some(w)) = (rp.to_str(), wp.to_str()) {
            repos.entry(r.to_owned()).or_insert_with(|| w.to_owned());
        }
    };

    // 1. All projects and folders that the server knows, without a walk.
    let projects: BTreeSet<&str> = places.values().map(String::as_str).collect();
    for project in projects {
        let p = Path::new(project);
        let dot_wt = p.join(".git/worktrees");
        if dot_wt.is_dir() {
            add_repo(p, &dot_wt);
        } else if p.join("worktrees").is_dir() && p.join("HEAD").is_file() {
            add_repo(p, &p.join("worktrees"));
        }
    }

    // 2. Shallow scans of agent worktree roots following `.git` back-pointers.
    let mut roots: Vec<PathBuf> = AGENT_WORKTREE_ROOTS.iter().map(|r| home.join(r)).collect();
    // Subscription homes: ~/.paseo/{subscriptions,paseo-subscriptions}/data/homes/*/worktrees and antigravity worktrees.
    for rel in [
        ".paseo/subscriptions/data/homes",
        ".paseo/paseo-subscriptions/data/homes",
    ] {
        let subs_homes = home.join(rel);
        if let Ok(entries) = std::fs::read_dir(&subs_homes) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.join("worktrees").is_dir() {
                    roots.push(p.join("worktrees"));
                }
                let ag_wt = p.join(".gemini/antigravity-cli/worktrees");
                if ag_wt.is_dir() {
                    roots.push(ag_wt);
                }
            }
        }
    }
    // Top-level worktrees in `/tmp` and `~/.cache` (depth 1 only).
    for folder in shared {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let gf = entry.path().join(".git");
            if gf.is_file()
                && let Some((r, w)) = resolve_gitfile_parent(&gf)
            {
                repos.entry(r).or_insert(w);
            }
        }
    }

    for base in roots {
        if !base.is_dir() {
            continue;
        }
        let mut stack = vec![(base, 0u8)];
        while let Some((cur, depth)) = stack.pop() {
            let gf = cur.join(".git");
            if gf.is_file() {
                if let Some((r, w)) = resolve_gitfile_parent(&gf) {
                    repos.entry(r).or_insert(w);
                }
                continue;
            }
            if depth >= 3 {
                continue;
            }
            if let Ok(entries) = std::fs::read_dir(&cur) {
                for entry in entries.flatten() {
                    if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                        continue;
                    }
                    if entry.file_name().to_str().is_some_and(|n| SKIP_DIRS.contains(&n)) {
                        continue;
                    }
                    stack.push((entry.path(), depth + 1));
                }
            }
        }
    }
    repos
}

/// Reads tracked file count from the 12-byte Git index header without walking files.
pub(crate) fn read_index_entries(index_path: &Path) -> u64 {
    let Ok(mut f) = std::fs::File::open(index_path) else {
        return 0;
    };
    let mut hdr = [0u8; 12];
    if f.read_exact(&mut hdr).is_ok() && &hdr[..4] == b"DIRC" {
        u64::from(u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]))
    } else {
        0
    }
}

fn read_worktree_branch(head_path: &Path) -> String {
    let text = read_text(head_path);
    if let Some(b) = text.strip_prefix("ref: refs/heads/") {
        b.to_owned()
    } else if let Some(b) = text.strip_prefix("ref: ") {
        b.to_owned()
    } else if text.len() >= 7 && text.bytes().take(7).all(|b| b.is_ascii_hexdigit()) {
        format!("@{}", &text[..7])
    } else {
        String::new()
    }
}

pub fn classify_worktree_origin(path: &str) -> &'static str {
    if path.contains("/.gemini/antigravity-cli/worktrees/") || path.contains("/homes/antigravity-") {
        "antigravity"
    } else if path.contains("/.paseo/worktrees/") {
        "paseo"
    } else if path.contains("/.codex/") || path.contains("/homes/codex-") {
        "codex"
    } else if path.contains("/.claude/") || path.contains("/homes/claude-") {
        "claude"
    } else if path.starts_with("/tmp/") || path.contains("/.scratch/") || path.contains("/.cache/") {
        "scratch"
    } else if path.contains("/Projects/") || path.contains("/projects/") {
        "projects"
    } else {
        "other"
    }
}

/// Estimates loose objects (sampling 16 hex buckets × 16) and counts packfiles with bounded IOPS.
fn scan_git_objects(git_dir: &Path) -> (u64, usize, u64) {
    let obj_dir = git_dir.join("objects");
    if !obj_dir.is_dir() {
        return (0, 0, 0);
    }
    let mut pack_count = 0usize;
    let mut pack_bytes = 0u64;
    if let Ok(entries) = std::fs::read_dir(obj_dir.join("pack")) {
        for entry in entries.flatten() {
            if entry.file_name().to_str().is_some_and(|n| n.ends_with(".pack")) {
                pack_count += 1;
                if let Ok(meta) = entry.metadata() {
                    pack_bytes = pack_bytes.saturating_add(meta.len());
                }
            }
        }
    }

    let mut hex_buckets = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&obj_dir) {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && name.len() == 2
                && name.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                && entry.file_type().is_ok_and(|t| t.is_dir())
            {
                hex_buckets.push(name.to_owned());
            }
        }
    }

    let loose = if hex_buckets.len() <= 16 {
        hex_buckets
            .iter()
            .map(|b| {
                std::fs::read_dir(obj_dir.join(b))
                    .map(|it| it.count() as u64)
                    .unwrap_or(0)
            })
            .sum()
    } else {
        let mut sampled = 0u64;
        for step in (0..256).step_by(16) {
            let bucket = format!("{step:02x}");
            if let Ok(it) = std::fs::read_dir(obj_dir.join(bucket)) {
                sampled += it.count() as u64;
            }
        }
        sampled * 16
    };
    (loose, pack_count, pack_bytes)
}

/// When a file last changed, in Unix seconds. Zero when that is unknown.
fn mtime_secs(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

/// The worktrees that the `worktrees` folder of a repository's git folder lists.
fn read_worktrees(repo_path: &str, wt_dir: &Path, catalog: &WorktreeCatalog) -> Vec<WorktreeEntry> {
    let Ok(entries) = std::fs::read_dir(wt_dir) else { return Vec::new() };
    let mut rows = Vec::new();
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let wpath = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let raw_gitdir = read_text(&wpath.join("gitdir"));
        let checkout = if raw_gitdir.is_empty() {
            String::new()
        } else {
            // Git writes relative paths from the folder of the entry.
            let resolved = wpath.join(&raw_gitdir);
            let resolved = std::fs::canonicalize(&resolved).unwrap_or(resolved);
            let dir = if resolved.file_name().and_then(|n| n.to_str()) == Some(".git") {
                resolved.parent().unwrap_or(&resolved).to_path_buf()
            } else {
                resolved
            };
            dir.to_string_lossy().into_owned()
        };
        let exists = !checkout.is_empty() && Path::new(&checkout).exists();
        let branch = read_worktree_branch(&wpath.join("HEAD"));
        let origin = if checkout.is_empty() { "other" } else { classify_worktree_origin(&checkout) };
        let link = catalog.resolve(repo_path, &checkout, &name, &branch);

        let idx_path = wpath.join("index");
        let (mtime_secs, index_bytes, files) = if let Ok(meta) = std::fs::metadata(&idx_path) {
            let count = if exists { read_index_entries(&idx_path) } else { 0 };
            (mtime_secs(&meta), meta.len(), count)
        } else {
            (std::fs::metadata(&wpath).map_or(0, |meta| mtime_secs(&meta)), 0, 0)
        };

        rows.push(WorktreeEntry {
            name,
            path: checkout,
            branch,
            origin: origin.to_owned(),
            exists,
            locked: wpath.join("locked").exists(),
            files,
            index_bytes,
            mtime_secs,
            link,
        });
    }
    rows
}

/// The checkout at `main` whose git folder is `git_dir`, then the worktrees linked to it.
pub(crate) fn repo_worktrees(main: &Path, git_dir: &Path, ctx: &WorktreeContext) -> Vec<WorktreeEntry> {
    let catalog = WorktreeCatalog::build(ctx);
    let path = main.to_string_lossy().into_owned();
    let branch = read_worktree_branch(&git_dir.join("HEAD"));
    let index = git_dir.join("index");
    let meta = std::fs::metadata(&index).ok();
    let mut rows = read_worktrees(&path, &git_dir.join("worktrees"), &catalog);
    rows.insert(0, WorktreeEntry {
        name: main.file_name().map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned()),
        origin: classify_worktree_origin(&path).to_owned(),
        exists: true,
        locked: false,
        files: read_index_entries(&index),
        index_bytes: meta.as_ref().map_or(0, std::fs::Metadata::len),
        mtime_secs: meta.as_ref().map_or(0, mtime_secs),
        link: catalog.resolve(&path, &path, "", &branch),
        branch,
        path,
    });
    rows
}

fn collect_worktrees(home: &Path, ctx: &WorktreeContext) -> WorktreeSummary {
    collect_worktrees_in(home, ctx, &["/tmp".into(), home.join(".cache")])
}

fn collect_worktrees_in(
    home: &Path,
    ctx: &WorktreeContext,
    shared: &[PathBuf],
) -> WorktreeSummary {
    let t0 = Instant::now();
    let now_secs = crate::time::SystemTime::now()
        .duration_since(crate::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let catalog = WorktreeCatalog::build(ctx);
    let repo_map = discover_worktree_repos(home, &ctx.places, shared);

    let mut summary = WorktreeSummary::default();
    let mut origin_counts: HashMap<&'static str, usize> = HashMap::new();

    for (repo_path, wt_dir) in repo_map {
        let mut wt_rows = read_worktrees(&repo_path, Path::new(&wt_dir), &catalog);
        let (mut r_live, mut r_ghost, mut r_prunable, mut r_locked, mut r_linked) = (0, 0, 0, 0, 0);
        let (mut r_files, mut r_index_bytes) = (0u64, 0u64);

        for w in &wt_rows {
            if w.link.is_some() {
                r_linked += 1;
            }
            if w.locked {
                r_locked += 1;
            }
            if w.exists {
                r_live += 1;
                r_files += w.files;
                r_index_bytes += w.index_bytes;
                *origin_counts.entry(classify_worktree_origin(&w.path)).or_default() += 1;
                if w.branch.starts_with('@') {
                    summary.detached += 1;
                }
                if w.mtime_secs > 0 {
                    let age = now_secs.saturating_sub(w.mtime_secs);
                    if age > STALE_SECS {
                        summary.stale_7d += 1;
                    } else if age <= ACTIVE_SECS {
                        summary.active_24h += 1;
                    }
                }
            } else {
                r_ghost += 1;
                if !w.locked {
                    r_prunable += 1;
                }
            }
        }

        if wt_rows.is_empty() {
            continue;
        }
        let git_dir = Path::new(&wt_dir).parent().unwrap_or_else(|| Path::new(&wt_dir));
        let (r_loose, r_packs, r_pack_bytes) = scan_git_objects(git_dir);
        wt_rows.sort_by(|a, b| {
            (!a.exists)
                .cmp(&(!b.exists))
                .then_with(|| b.files.cmp(&a.files))
                .then_with(|| b.mtime_secs.cmp(&a.mtime_secs))
                .then_with(|| a.name.cmp(&b.name))
        });

        summary.live += r_live;
        summary.ghost += r_ghost;
        summary.prunable += r_prunable;
        summary.locked += r_locked;
        summary.linked += r_linked;
        summary.tracked_files += r_files;
        summary.index_bytes += r_index_bytes;
        summary.loose_objects += r_loose;
        summary.pack_count += r_packs;
        summary.pack_bytes += r_pack_bytes;

        let repo_name = Path::new(&repo_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&repo_path)
            .to_owned();
        summary.repos.push(RepoWorktrees {
            name: repo_name,
            path: repo_path,
            live: r_live,
            ghost: r_ghost,
            prunable: r_prunable,
            locked: r_locked,
            linked_count: r_linked,
            tracked_files: r_files,
            index_bytes: r_index_bytes,
            loose_objects: r_loose,
            pack_count: r_packs,
            pack_bytes: r_pack_bytes,
            worktrees: wt_rows,
        });
    }

    summary.repos_count = summary.repos.len();
    summary.repos.sort_by(|a, b| {
        (b.live + b.ghost)
            .cmp(&(a.live + a.ghost))
            .then_with(|| b.tracked_files.cmp(&a.tracked_files))
            .then_with(|| a.name.cmp(&b.name))
    });
    let mut origins: Vec<(String, usize)> =
        origin_counts.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    origins.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    summary.origins = origins;
    summary.duration_ms = t0.elapsed().as_millis() as u64;
    summary
}

// ---------------------------------------------------------------------------
// Formatting helpers shared with UI
// ---------------------------------------------------------------------------

pub fn format_compact_count(n: u64) -> String {
    if n >= 10_000_000 {
        format!("{}M", n / 1_000_000)
    } else if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 100_000 {
        format!("{}k", n / 1_000)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn format_duration_ms(ms: u64) -> String {
    if ms >= 10_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else if ms >= 1_000 {
        format!("{:.2}s", ms as f64 / 1000.0)
    } else {
        format!("{ms} ms")
    }
}

pub fn compact_btrfs_feature(feature: &str) -> &str {
    match feature {
        "compress_zstd" => "zstd",
        "free_space_tree" => "fst",
        "skinny_metadata" => "skinny",
        "extended_iref" => "extref",
        "no_holes" => "no_holes",
        "raid1c34" => "r1c34",
        "verity" => "verity",
        "block_group_tree" => "bgt",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paseo_tables::fixtures::{self, Layout};

    #[test]
    fn mountinfo_parses_and_groups_btrfs_subvols_and_nfs() {
        let sample = "\
28 35 0:26 / /proc rw,nosuid - proc proc rw
35 2 0:32 /@ / rw,noatime shared:1 - btrfs /dev/nvme0n1p2 rw,compress=zstd:3,subvol=/@
69 35 0:32 /@home /home rw,noatime shared:121 - btrfs /dev/nvme0n1p2 rw,compress=zstd:3,subvol=/@home
184 35 259:2 / /boot rw,relatime - vfat /dev/nvme0n1p1 rw
875 64 0:117 / /data/maci rw,noatime - nfs4 192.168.0.100:/export/data/maci rw,vers=4.2,rsize=1048576,wsize=1048576
871 169 0:114 / /tmp/.mount_App ro - fuse.App App ro
";
        let mounts = parse_mountinfo(sample);
        assert_eq!(mounts.len(), 4);
        let btrfs_map = HashMap::from([("nvme0n1p2".to_owned(), "uuid-1".to_owned())]);
        let grouped = group_mounts(&mounts, &btrfs_map);
        assert_eq!(grouped.len(), 3);
        assert_eq!(grouped[0].mount_point, "/");
        assert_eq!(grouped[0].extra_mounts, vec!["/home"]);
        assert_eq!(grouped[1].fstype, "vfat");
        assert_eq!(grouped[2].fstype, "nfs4");
    }

    #[test]
    fn parses_psi_mem_jbd2_xfs_zfs_and_mountstats() {
        let psi = parse_psi_io("some avg10=12.50 avg60=4.00 avg300=1.20 total=100\nfull avg10=1.25 avg60=0.50 avg300=0.10 total=20\n").unwrap();
        assert!((psi.some_avg10 - 12.5).abs() < 0.01);
        assert!((psi.full_avg10 - 1.25).abs() < 0.01);

        let mem = parse_kernel_mem("Dirty: 1024 kB\nWriteback: 256 kB\nSReclaimable: 4096 kB\nSUnreclaim: 512 kB\n");
        assert_eq!(mem.dirty_bytes, 1024 * 1024);
        assert_eq!(mem.writeback_bytes, 256 * 1024);
        assert_eq!(mem.slab_reclaimable_bytes, 4096 * 1024);
        assert_eq!(mem.slab_unreclaimable_bytes, 512 * 1024);

        let jbd2 = parse_jbd2_info("42 transactions (42 requested), each up to 4096 blocks\naverage:\n  running: 120ms\n  flushing: 10ms\n  logging: 25ms\n  handles: 5\n  blocks: 30\n").unwrap();
        assert_eq!(jbd2.transactions, 42);
        assert_eq!(jbd2.avg_commit_ms, 35);
        assert_eq!(jbd2.handles_per_tx, 5);

        let xfs = parse_xfs_stats("ig 100 900 0 0 0 0 0\nlog 50 400 0 12 3\ndir 77 0 0 0\n").unwrap();
        assert_eq!((xfs.inode_missed, xfs.inode_found, xfs.log_writes, xfs.dir_lookups), (100, 900, 50, 77));

        let arc = parse_zfs_arcstats("name type data\nsize 4 8589934592\nc_max 4 17179869184\nhits 4 950\nmisses 4 50\n").unwrap();
        assert_eq!((arc.size, arc.hits, arc.misses), (8_589_934_592, 950, 50));

        let ms = parse_mountstats(
            "device srv:/exp mounted on /mnt/nfs with fstype nfs4 statvers=1.1\n\
             \tbytes:\t10 20 0 0 5000 8000 0 0\n\
             \tper-op statistics\n\
             \t        READ: 10 12 1 0 0 0 50 60 0\n\
             \t       WRITE: 5 5 0 0 0 0 25 30 0\n",
        );
        let nfs = &ms["/mnt/nfs"];
        assert_eq!((nfs.server_read_bytes, nfs.server_write_bytes), (5000, 8000));
        assert_eq!((nfs.retransmits, nfs.timeouts), (2, 1));
        assert_eq!(nfs.read_op.avg_rtt_ms(), Some(5.0));
    }

    #[test]
    fn btrfs_health_thresholds_match_widget() {
        let mut b = BtrfsStats {
            total_device_bytes: 1000,
            allocated_bytes: 500,
            unallocated_bytes: 500,
            global_rsv_size: 100,
            global_rsv_reserved: 100,
            metadata: BtrfsAllocation { used: 30, total: 100, ..Default::default() },
            ..Default::default()
        };
        assert_eq!(classify_btrfs_health(&b, None).level, HealthLevel::Ok);
        b.commits.last_ms = 200;
        assert_eq!(classify_btrfs_health(&b, None).level, HealthLevel::Warn);
        b.commits.last_ms = 600;
        assert_eq!(classify_btrfs_health(&b, None).level, HealthLevel::Crit);
        b.commits.last_ms = 10;
        b.device_errors = 1;
        assert_eq!(classify_btrfs_health(&b, None).label, "Device errors");
    }

    #[test]
    fn worktree_index_header_and_linking_heuristics() {
        let root = std::env::temp_dir().join(format!("hexu-wt-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("repo");
        let wt = root.join("wt-fix");
        let wt_meta = repo.join(".git/worktrees/fix-slug");
        std::fs::create_dir_all(&wt_meta).unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt_meta.join("gitdir"), format!("{}/.git\n", wt.display())).unwrap();
        std::fs::write(wt_meta.join("HEAD"), "ref: refs/heads/feat/fs-stats\n").unwrap();
        // Write 12-byte DIRC v2 header with 1234 entries.
        let mut hdr = [0u8; 12];
        hdr[..4].copy_from_slice(b"DIRC");
        hdr[4..8].copy_from_slice(&2u32.to_be_bytes());
        hdr[8..12].copy_from_slice(&1234u32.to_be_bytes());
        std::fs::write(wt_meta.join("index"), hdr).unwrap();
        assert_eq!(read_index_entries(&wt_meta.join("index")), 1234);

        let mut places = Places::new();
        places.insert(repo.to_string_lossy().into_owned(), repo.to_string_lossy().into_owned());
        let ctx = WorktreeContext {
            places,
            server_id: Some("nonexistent-server-id".into()),
            workspaces: vec![ActiveWorkspaceMeta {
                id: "wks_123".into(),
                title: "FS Stats".into(),
                cwd: wt.to_string_lossy().into_owned(),
                project_root: Some(repo.to_string_lossy().into_owned()),
                branch: Some("feat/fs-stats".into()),
                worktree_slug: Some("fix-slug".into()),
            }],
            agents: Vec::new(),
            active_process_cwds: Vec::new(),
        };
        let summary = collect_worktrees_in(&root, &ctx, &[]);
        assert_eq!(summary.live, 1);
        assert_eq!(summary.linked, 1);
        assert_eq!(summary.tracked_files, 1234);
        assert!(matches!(
            summary.repos[0].worktrees[0].link,
            Some(WorktreeLink::Workspace { ref id, active: true, .. }) if id == "wks_123"
        ));

        // A worktree in a shared folder leads to a repository that is not known.
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", wt_meta.display())).unwrap();
        let unknown = WorktreeContext { places: Places::new(), ..ctx };
        let shared = std::slice::from_ref(&root);
        assert_eq!(collect_worktrees_in(&root, &unknown, &[]).live, 0);
        assert_eq!(collect_worktrees_in(&root, &unknown, shared).live, 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sparkline_bars_pad_and_classify() {
        let bars = sparkline_bars(&[20, 200, 600], 6);
        assert_eq!(bars.len(), 6);
        assert!(bars[0].level.is_none());
        assert_eq!(bars[3].level, Some(HealthLevel::Ok));
        assert_eq!(bars[4].level, Some(HealthLevel::Warn));
        assert_eq!(bars[5].level, Some(HealthLevel::Crit));
        assert!(bars[5].latest);
    }

    #[test]
    fn slow_or_inaccessible_mounts_do_not_block_or_accumulate_polls() {
        // Network and FUSE mounts must never trigger statvfs.
        assert!(!is_safe_local_statvfs_fs("nfs4"));
        assert!(!is_safe_local_statvfs_fs("cifs"));
        assert!(!is_safe_local_statvfs_fs("fuse.rclone"));
        assert!(!is_safe_local_statvfs_fs("9p"));
        assert!(is_safe_local_statvfs_fs("btrfs"));
        assert!(is_safe_local_statvfs_fs("ext4"));

        // Inaccessible/nonexistent mount returns None cleanly.
        let mut collector = FsCollector::new(PathBuf::from("/nonexistent"), PathBuf::from("/nonexistent"));
        assert_eq!(collector.stat_fs_guarded("/nonexistent/mount/path"), None);

        // Cooled-down slow mount is skipped immediately without invoking statvfs.
        collector
            .slow_mounts
            .insert("/".to_owned(), Instant::now() + Duration::from_secs(60));
        assert_eq!(collector.stat_fs_guarded("/"), None);

        // Bounded(1) replace-stale channel never accumulates polls even if UI does not drain.
        let (tx, rx) = crossbeam_channel::bounded::<u64>(1);
        for i in 1..=10 {
            let _ = rx.try_recv();
            assert!(tx.try_send(i).is_ok());
        }
        assert_eq!(rx.len(), 1);
        assert_eq!(rx.try_recv().ok(), Some(10));
    }

    #[test]
    fn idle_fs_monitor_produces_zero_wakeups_when_resources_hidden() {
        let ctx = egui::Context::default();
        let state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            crate::theme::ThemeKind::HexuDark,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        let mut monitor = FsMonitor::default();
        assert!(!monitor.is_active());
        // Staying idle spawns no thread and queues zero samples.
        monitor.set_mode(SampleMode::Idle, &state, &ctx);
        assert!(monitor.samples.is_none());
        assert!(!monitor.has_pending());
        assert!(!monitor.poll());

        // Activate, wait for the first sample, then return to Idle.
        monitor.set_mode(SampleMode::Live, &state, &ctx);
        assert!(monitor.is_active());
        let deadline = Instant::now() + Duration::from_secs(30);
        while !monitor.poll() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let rev_before_hide = monitor.revision;
        assert!(rev_before_hide >= 1);

        // Hide Resources: transition to Idle and drain any in-flight sample.
        monitor.set_mode(SampleMode::Idle, &state, &ctx);
        assert!(!monitor.is_active());
        std::thread::sleep(Duration::from_millis(60));
        let _ = monitor.poll();

        // Measure idle wakeups over 650ms (> WARM_UP = 500ms): must be strictly zero.
        std::thread::sleep(Duration::from_millis(650));
        assert!(!monitor.has_pending(), "idle FsMonitor queued a sample while hidden");
        assert!(!monitor.poll());
        assert_eq!(monitor.revision, rev_before_hide);
    }

    #[test]
    fn parses_zram_vmstat_net_dev_and_15m_downsampling() {
        let (orig, compr, used) = parse_zram_mm_stat("21432496128 8581272034 8754356224 34359738368").unwrap();
        assert_eq!((orig, compr, used), (21_432_496_128, 8_581_272_034, 8_754_356_224));
        let swap = SwapZramStats { zram_orig_bytes: orig, zram_compr_bytes: compr, ..Default::default() };
        assert!(swap.zram_ratio().is_some_and(|r| (r - 2.497).abs() < 0.02));

        let (pin, pout, oom) = parse_vmstat("pswpin 100\npswpout 250\noom_kill 2\n");
        assert_eq!((pin, pout, oom), (100, 250, 2));

        let net = parse_net_dev(
            "Inter-| Receive\n face |bytes packets errs\n    lo: 999 1 0 0 0 0 0 0 999 1 0\n  eth0: 5000 10 1 0 0 0 0 0 8000 12 2\n",
        );
        assert_eq!(net, vec![("eth0".to_owned(), 5000, 8000, 1, 2)]);

        // Verify 15m downsampling preserves stall peaks across 8-sample buckets.
        let mut monitor = FsMonitor::default();
        for i in 0..8 {
            let mut snap = FsSnapshot::default();
            snap.kernel.net.rx_bps = if i == 3 { 50_000_000 } else { 1_000 };
            if i == 5 {
                snap.kernel.swap.oom_kills_delta = 1;
            }
            monitor.apply_remote(snap);
        }
        assert_eq!(monitor.history.len(), 8);
        assert_eq!(monitor.history_15m.len(), 1);
        assert_eq!(monitor.history_15m[0].rx_bps, 50_000_000);
        assert!(monitor.history_15m[0].is_stall());
    }

    #[test]
    fn every_layout_of_the_tables_links_the_same_paths() {
        for layout in fixtures::WITH_DATA.into_iter().chain([Layout::Empty]) {
            let home = fixtures::home(layout);
            let mut catalog = WorktreeCatalog::default();
            catalog.read_db(&crate::scratch::History::connect(&home.file).unwrap());
            let mut links: Vec<_> = catalog.by_path.iter().chain(&catalog.by_token).map(|(at, link)| {
                let (id, title) = match link {
                    WorktreeLink::Workspace { id, title, .. }
                    | WorktreeLink::Agent { id, title, .. } => (id, title),
                    other => panic!("{other:?}"),
                };
                format!("{at} {id} {title}")
            }).collect();
            links.sort();
            if layout == Layout::Empty {
                assert!(links.is_empty());
                continue;
            }
            assert_eq!(
                links,
                [
                    "/w/app w1 app",
                    "/w/app-tree w1 app",
                    "/w/lib b Task b",
                    "a a Task a",
                    "b b Task b",
                    "previous-session-b1 b Task b",
                    "shared-session-0001 a Task a",
                    "w1 w1 app",
                ],
                "{layout:?}"
            );
        }
    }
}
