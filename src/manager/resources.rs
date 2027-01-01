use super::*;
use crate::ask::DatabaseCompactMode;
use crate::folder_sizes::{FolderSize, workspace_folders};
use crate::processes::{DiskUse, NetUse, Owner, ProcessInfo, qos::Priority};
use crate::ui::widgets::{ButtonKind, TextButton, confirm_dialog};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

const DEFAULT_OVERVIEW_LIMIT: usize = 5;
const DEFAULT_PAGE_LIMIT: usize = 20;
const MAX_PAGE_LIMIT: usize = 50;

const ALL_SECTIONS: &[&str] = &[
    "overview",
    "processes",
    "agents",
    "workspaces",
    "folders",
    "filesystems",
    "kernel",
    "worktrees",
    "units",
    "scratch",
    "agent_data",
    "suggestions",
    "ports",
    "port_forwards",
    "gpus",
    "cgroups",
];

#[derive(Default)]
pub(crate) struct Resources {
    until: Option<Instant>,
    pending: Option<Removal>,
    job: Option<crossbeam_channel::Receiver<Result<String, String>>>,
    outcome: Option<String>,
}

impl Resources {
    pub(crate) fn sampling(&self) -> bool {
        self.until.is_some_and(|deadline| Instant::now() < deadline)
    }

    pub(crate) fn confirming(&self) -> bool {
        self.pending.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SortBy {
    Cpu,
    Memory,
    Gpu,
    Disk,
    Network,
    Agent,
    Workspace,
    Name,
}

impl SortBy {
    fn parse(raw: Option<&str>) -> Result<Self, &'static str> {
        match raw {
            None | Some("cpu") => Ok(Self::Cpu),
            Some("memory") => Ok(Self::Memory),
            Some("gpu") => Ok(Self::Gpu),
            Some("disk") => Ok(Self::Disk),
            Some("network") => Ok(Self::Network),
            Some("agent") => Ok(Self::Agent),
            Some("workspace") => Ok(Self::Workspace),
            Some("name") => Ok(Self::Name),
            Some(_) => Err("Unknown sortBy field."),
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Memory => "memory",
            Self::Gpu => "gpu",
            Self::Disk => "disk",
            Self::Network => "network",
            Self::Agent => "agent",
            Self::Workspace => "workspace",
            Self::Name => "name",
        }
    }

    const fn default_order(self) -> SortOrder {
        match self {
            Self::Name | Self::Agent | Self::Workspace => SortOrder::Asc,
            Self::Cpu | Self::Memory | Self::Gpu | Self::Disk | Self::Network => SortOrder::Desc,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SortOrder {
    Asc,
    Desc,
}

impl SortOrder {
    fn parse(raw: Option<&str>, sort_by: SortBy) -> Result<Self, &'static str> {
        match raw {
            None => Ok(sort_by.default_order()),
            Some("asc") => Ok(Self::Asc),
            Some("desc") => Ok(Self::Desc),
            Some(_) => Err("Unknown sortOrder. Use asc or desc."),
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Asc => "asc",
            Self::Desc => "desc",
        }
    }
}

struct Query {
    section: &'static str,
    sort_by: SortBy,
    sort_order: SortOrder,
    query: Option<String>,
    agent_id: Option<String>,
    workspace_id: Option<String>,
    offset: usize,
    limit: usize,
}

impl Query {
    fn parse(action: &str, p: &Value) -> Result<Self, &'static str> {
        let is_summary = action == "summary";
        let section = match p["section"].as_str() {
            Some(s) => ALL_SECTIONS
                .iter()
                .copied()
                .find(|&known| known == s)
                .ok_or("Unknown Resources section.")?,
            None => "overview",
        };
        let sort_by = SortBy::parse(p["sortBy"].as_str())?;
        let sort_order = SortOrder::parse(p["sortOrder"].as_str(), sort_by)?;
        let query = p["query"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let agent_id = p["agentId"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);
        let workspace_id = p["workspaceId"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);
        let offset = if let Some(n) = p["offset"].as_u64() {
            n as usize
        } else if let Some(cursor) = p["cursor"].as_str() {
            cursor.parse::<usize>().map_err(|_| "Invalid cursor.")?
        } else {
            0
        };
        let default_limit = if is_summary && section == "overview" {
            DEFAULT_OVERVIEW_LIMIT
        } else {
            DEFAULT_PAGE_LIMIT
        };
        let limit = p["limit"]
            .as_u64()
            .unwrap_or(default_limit as u64)
            .clamp(1, MAX_PAGE_LIMIT as u64) as usize;
        Ok(Self {
            section,
            sort_by,
            sort_order,
            query,
            agent_id,
            workspace_id,
            offset,
            limit,
        })
    }

    fn matches_text(&self, fields: &[&str]) -> bool {
        let Some(needle) = &self.query else {
            return true;
        };
        fields
            .iter()
            .any(|field| field.to_lowercase().contains(needle))
    }

    fn matches_owner(&self, agent: Option<&str>, workspace: Option<&str>) -> bool {
        if let Some(target) = self.agent_id.as_deref()
            && agent != Some(target)
        {
            return false;
        }
        if let Some(target) = self.workspace_id.as_deref()
            && workspace != Some(target)
        {
            return false;
        }
        true
    }
}

struct PageMeta {
    offset: usize,
    limit: usize,
    total: usize,
    has_more: bool,
    next_cursor: Option<String>,
}

fn paginate<T>(items: Vec<T>, offset: usize, limit: usize) -> (Vec<T>, PageMeta) {
    let total = items.len();
    let page: Vec<T> = items.into_iter().skip(offset).take(limit).collect();
    let end = offset.saturating_add(page.len());
    let has_more = end < total;
    let next_cursor = has_more.then(|| end.to_string());
    (
        page,
        PageMeta {
            offset,
            limit,
            total,
            has_more,
            next_cursor,
        },
    )
}

fn iso_unix(secs: Option<i64>) -> Option<String> {
    secs.filter(|&s| s > 0)
        .and_then(|s| jiff::Timestamp::from_second(s).ok())
        .map(|ts| ts.to_string())
}

fn availability_label(ok: bool) -> &'static str {
    if ok { "available" } else { "unavailable" }
}

fn cmp_opt_f32(a: Option<f32>, b: Option<f32>, order: SortOrder) -> Ordering {
    match (a, b) {
        (Some(x), Some(y)) => {
            let ord = x.total_cmp(&y);
            if order == SortOrder::Desc { ord.reverse() } else { ord }
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn cmp_opt_u64(a: Option<u64>, b: Option<u64>, order: SortOrder) -> Ordering {
    match (a, b) {
        (Some(x), Some(y)) => {
            let ord = x.cmp(&y);
            if order == SortOrder::Desc { ord.reverse() } else { ord }
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn cmp_opt_str(a: Option<&str>, b: Option<&str>, order: SortOrder) -> Ordering {
    match (a, b) {
        (Some(x), Some(y)) => {
            let ord = x.to_lowercase().cmp(&y.to_lowercase());
            if order == SortOrder::Desc { ord.reverse() } else { ord }
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn cmp_str(a: &str, b: &str, order: SortOrder) -> Ordering {
    let ord = a.to_lowercase().cmp(&b.to_lowercase());
    if order == SortOrder::Desc { ord.reverse() } else { ord }
}

#[derive(Clone, Copy)]
struct Availability {
    cpu: bool,
    memory: bool,
    gpu: bool,
    vram: bool,
    disk_io: bool,
    disk_space: bool,
    net_io: bool,
    system_net: bool,
    database: &'static str,
    filesystem: bool,
    worktrees: bool,
    units: bool,
    scratch: bool,
    agent_data: bool,
    folders: bool,
    qos: bool,
}

impl Availability {
    fn to_json(self) -> Value {
        json!({
            "cpu": availability_label(self.cpu),
            "memory": availability_label(self.memory),
            "gpu": availability_label(self.gpu),
            "vram": availability_label(self.vram),
            "disk": availability_label(self.disk_io),
            "diskSpace": availability_label(self.disk_space),
            "network": availability_label(self.net_io),
            "systemNetwork": availability_label(self.system_net),
            "database": self.database,
            "filesystem": availability_label(self.filesystem),
            "worktrees": availability_label(self.worktrees),
            "units": availability_label(self.units),
            "scratch": availability_label(self.scratch),
            "agentData": availability_label(self.agent_data),
            "folders": availability_label(self.folders),
            "qos": availability_label(self.qos),
        })
    }
}

struct AttributedProcess<'a> {
    info: &'a ProcessInfo,
    agent_id: Option<String>,
    archived_agent_id: Option<String>,
    archived_agent_label: Option<String>,
    workspace_id: Option<String>,
    cwd: Option<String>,
    owner_kind: &'static str,
    descendant_count: usize,
    protected: bool,
}

#[derive(Default)]
struct RollupStats {
    cpu: f32,
    memory: u64,
    disk: DiskUse,
    net: NetUse,
    gpu: f32,
    vram: u64,
    process_count: usize,
    root_process_count: usize,
    descendant_process_count: usize,
    pids: HashSet<u32>,
}

impl RollupStats {
    fn add(&mut self, p: &ProcessInfo) {
        self.cpu += p.cpu;
        self.memory = self.memory.saturating_add(p.memory);
        self.disk = self.disk + p.disk;
        self.net = self.net + p.net;
        self.gpu += p.gpu;
        self.vram = self.vram.saturating_add(p.vram);
        self.process_count += 1;
        self.pids.insert(p.pid);
    }

    fn finalize_roots(&mut self, by_pid: &HashMap<u32, &ProcessInfo>) {
        let mut roots = 0usize;
        for &pid in &self.pids {
            let parent_in_set = by_pid
                .get(&pid)
                .is_some_and(|p| p.parent != p.pid && self.pids.contains(&p.parent));
            if !parent_in_set {
                roots += 1;
            }
        }
        self.root_process_count = roots;
        self.descendant_process_count = self.process_count.saturating_sub(roots);
    }
}

struct AgentRollup {
    agent_id: String,
    title: String,
    status: String,
    priority: Priority,
    focused: bool,
    archived: bool,
    cwd: Option<String>,
    workspace_id: Option<String>,
    workspace_name: Option<String>,
    parent_agent_id: Option<String>,
    session_disk_bytes: Option<u64>,
    session_net_bytes: Option<u64>,
    stats: RollupStats,
}

impl AgentRollup {
    fn sort_cmp(&self, other: &Self, q: &Query, avail: Availability) -> Ordering {
        let ord = match q.sort_by {
            SortBy::Cpu => cmp_opt_f32(
                avail.cpu.then_some(self.stats.cpu),
                avail.cpu.then_some(other.stats.cpu),
                q.sort_order,
            ),
            SortBy::Memory => cmp_opt_u64(
                avail.memory.then_some(self.stats.memory),
                avail.memory.then_some(other.stats.memory),
                q.sort_order,
            ),
            SortBy::Gpu => cmp_opt_f32(
                avail.gpu.then_some(self.stats.gpu),
                avail.gpu.then_some(other.stats.gpu),
                q.sort_order,
            ),
            SortBy::Disk => cmp_opt_u64(
                avail.disk_io.then_some(self.stats.disk.total()),
                avail.disk_io.then_some(other.stats.disk.total()),
                q.sort_order,
            ),
            SortBy::Network => cmp_opt_u64(
                avail.net_io.then_some(self.stats.net.total()),
                avail.net_io.then_some(other.stats.net.total()),
                q.sort_order,
            ),
            SortBy::Workspace => cmp_opt_str(
                self.workspace_name.as_deref().or(self.workspace_id.as_deref()),
                other.workspace_name.as_deref().or(other.workspace_id.as_deref()),
                q.sort_order,
            ),
            SortBy::Agent => cmp_str(&self.agent_id, &other.agent_id, q.sort_order),
            SortBy::Name => cmp_str(&self.title, &other.title, q.sort_order),
        };
        ord.then_with(|| self.agent_id.cmp(&other.agent_id))
    }

    fn to_json(&self, avail: Availability) -> Value {
        json!({
            "agentId": self.agent_id,
            "title": self.title,
            "status": self.status,
            "priority": self.priority,
            "focused": self.focused,
            "archived": self.archived,
            "cwd": self.cwd,
            "workspaceId": self.workspace_id,
            "workspaceName": self.workspace_name,
            "parentAgentId": self.parent_agent_id,
            "processCount": self.stats.process_count,
            "rootProcessCount": self.stats.root_process_count,
            "descendantProcessCount": self.stats.descendant_process_count,
            "cpu": avail.cpu.then_some(round_tenth(self.stats.cpu)),
            "memory": avail.memory.then_some(self.stats.memory),
            "disk": avail.disk_io.then(|| disk_json(self.stats.disk)),
            "network": avail.net_io.then(|| net_json(self.stats.net)),
            "gpu": avail.gpu.then_some(round_tenth(self.stats.gpu)),
            "vram": avail.vram.then_some(self.stats.vram),
            "sessionDiskBytes": self.session_disk_bytes,
            "sessionNetBytes": self.session_net_bytes,
        })
    }
}

struct WorkspaceRollup {
    workspace_id: String,
    name: String,
    cwd: Option<String>,
    archived: bool,
    agent_ids: HashSet<String>,
    folder_bytes: Option<u64>,
    cgroup: Option<Value>,
    stats: RollupStats,
}

impl WorkspaceRollup {
    fn sort_cmp(&self, other: &Self, q: &Query, avail: Availability) -> Ordering {
        let ord = match q.sort_by {
            SortBy::Cpu => cmp_opt_f32(
                avail.cpu.then_some(self.stats.cpu),
                avail.cpu.then_some(other.stats.cpu),
                q.sort_order,
            ),
            SortBy::Memory => cmp_opt_u64(
                avail.memory.then_some(self.stats.memory),
                avail.memory.then_some(other.stats.memory),
                q.sort_order,
            ),
            SortBy::Gpu => cmp_opt_f32(
                avail.gpu.then_some(self.stats.gpu),
                avail.gpu.then_some(other.stats.gpu),
                q.sort_order,
            ),
            SortBy::Disk => cmp_opt_u64(
                avail.disk_io.then_some(self.stats.disk.total()),
                avail.disk_io.then_some(other.stats.disk.total()),
                q.sort_order,
            ),
            SortBy::Network => cmp_opt_u64(
                avail.net_io.then_some(self.stats.net.total()),
                avail.net_io.then_some(other.stats.net.total()),
                q.sort_order,
            ),
            SortBy::Workspace | SortBy::Name => cmp_str(&self.name, &other.name, q.sort_order),
            SortBy::Agent => {
                let ord = self.agent_ids.len().cmp(&other.agent_ids.len());
                if q.sort_order == SortOrder::Desc { ord.reverse() } else { ord }
            }
        };
        ord.then_with(|| self.workspace_id.cmp(&other.workspace_id))
    }

    fn to_json(&self, avail: Availability) -> Value {
        json!({
            "workspaceId": self.workspace_id,
            "name": self.name,
            "cwd": self.cwd,
            "archived": self.archived,
            "agentCount": self.agent_ids.len(),
            "processCount": self.stats.process_count,
            "rootProcessCount": self.stats.root_process_count,
            "descendantProcessCount": self.stats.descendant_process_count,
            "cpu": avail.cpu.then_some(round_tenth(self.stats.cpu)),
            "memory": avail.memory.then_some(self.stats.memory),
            "disk": avail.disk_io.then(|| disk_json(self.stats.disk)),
            "network": avail.net_io.then(|| net_json(self.stats.net)),
            "gpu": avail.gpu.then_some(round_tenth(self.stats.gpu)),
            "vram": avail.vram.then_some(self.stats.vram),
            "folderBytes": self.folder_bytes,
            "cgroup": self.cgroup,
        })
    }
}

fn round_tenth(v: f32) -> f32 {
    (v * 10.0).round() / 10.0
}

fn disk_json(d: DiskUse) -> Value {
    json!({"read": d.read, "written": d.written, "total": d.total()})
}

fn net_json(n: NetUse) -> Value {
    json!({"rx": n.rx, "tx": n.tx, "total": n.total()})
}

fn cgroup_json(cg: &crate::processes::WorkspaceCgroupStat) -> Value {
    json!({
        "name": cg.name,
        "workspaceId": cg.workspace_id,
        "memoryBytes": cg.memory_bytes,
        "memoryMaxBytes": cg.memory_max_bytes,
        "swapBytes": cg.swap_bytes,
        "pidsCurrent": cg.pids_current,
        "pidsMax": cg.pids_max,
        "cpuUsageUsec": cg.cpu_usage_usec,
        "oomKills": cg.oom_kills,
    })
}

fn archived_agent_label(id: &str, cwd: Option<&str>) -> String {
    cwd.and_then(|c| c.trim_end_matches('/').rsplit('/').next())
        .filter(|s| !s.is_empty())
        .map_or_else(|| id.to_owned(), |f| format!("Agent in {f}"))
}

fn count_descendants(
    pid: u32,
    by_parent: &HashMap<u32, Vec<u32>>,
    memo: &mut HashMap<u32, usize>,
    visiting: &mut HashSet<u32>,
    depth: usize,
) -> usize {
    if depth >= 64 || !visiting.insert(pid) {
        return 0;
    }
    if let Some(&cached) = memo.get(&pid) {
        visiting.remove(&pid);
        return cached;
    }
    let mut total = 0usize;
    if let Some(kids) = by_parent.get(&pid) {
        for &kid in kids {
            total += 1 + count_descendants(kid, by_parent, memo, visiting, depth + 1);
        }
    }
    visiting.remove(&pid);
    memo.insert(pid, total);
    total
}

fn database_status_and_value(raw: Value) -> (&'static str, Value) {
    let loading = raw["loading"].as_bool().unwrap_or(false);
    let has_groups = raw["groups"]
        .as_array()
        .is_some_and(|g| !g.is_empty());
    let has_ts = raw["sampledAt"].as_i64().is_some_and(|s| s > 0);
    if has_groups || has_ts {
        ("available", raw)
    } else if loading {
        ("loading", json!({"loading": true}))
    } else {
        ("unavailable", Value::Null)
    }
}

enum Removal {
    Stop { name: String, targets: Vec<(u32, u64)> },
    File(crate::scratch::Entry),
}

impl Removal {
    /// Returns what was done.
    fn run(self) -> Result<String, String> {
        match self {
            Self::Stop { name, targets } => {
                for (pid, started) in targets.into_iter().rev() {
                    crate::processes::terminate(pid, started)
                        .map_err(|err| format!("PID {pid}: {err}"))?;
                }
                Ok(format!("Stopped {name}"))
            }
            Self::File(entry) => {
                let path = Path::new(&entry.path);
                let meta = path.symlink_metadata().map_err(|e| e.to_string())?;
                let born = crate::scratch::unix_secs(meta.created())
                    .or_else(|| crate::scratch::unix_secs(meta.modified()));
                if !meta.is_file()
                    || born != Some(entry.born)
                    || path.canonicalize().ok().as_deref() != Some(path)
                    || crate::scratch::own_use(&meta).map(|(bytes, _)| bytes) != entry.bytes
                {
                    return Err("Scratch file changed. Refresh Resources.".into());
                }
                std::fs::remove_file(path).map_err(|err| err.to_string())?;
                Ok(format!("Deleted {}", crate::display::home_relative(path)))
            }
        }
    }
}

impl AppState {
    pub(crate) fn protected_process(&self, process: &ProcessInfo) -> bool {
        if process.pid <= 1 || process.pid == std::process::id() || process.started == 0 {
            return true;
        }
        match &process.owner {
            Owner::Hexu => true,
            Owner::Agent { id, .. } => self.is_manager_agent_id(id),
            Owner::Terminal { .. } | Owner::Script { .. } => false,
        }
    }

    fn stop_targets(&self, pid: u32, started: u64) -> Result<Removal, &'static str> {
        if self.manager.agent_id.is_none() {
            return Err("Manager identity unavailable.");
        }
        let tree = self.processes.snapshot.tree(pid);
        let root = tree
            .first()
            .filter(|p| p.started == started)
            .ok_or("Process changed. Inspect again.")?;
        if tree.iter().any(|p| self.protected_process(p)) {
            return Err("Cannot stop Manager, hexu, a daemon or their parent processes.");
        }
        Ok(Removal::Stop {
            name: root.name.clone(),
            targets: tree.iter().map(|p| (p.pid, p.started)).collect(),
        })
    }

    fn cleanable(&self, entry: &crate::scratch::Entry) -> bool {
        #[cfg(windows)]
        let path = entry.path.replace('\\', "/");
        #[cfg(not(windows))]
        let path = &entry.path;
        !entry.is_dir
            && entry.root.is_none()
            && entry.born > 0
            && entry.bytes.is_some()
            && crate::scratch::can_be_entry(path.as_str())
            && (path.contains("/.scratch/") || entry.link.is_some())
            && !path.contains("/.cache/")
            && !entry
                .link
                .as_ref()
                .is_some_and(|link| self.is_manager_agent_id(&link.agent))
            && !self
                .processes
                .snapshot
                .processes
                .iter()
                .any(|p| p.open_scratch_paths.contains(&entry.path))
    }

    fn scratch_target(&self, path: &str, born: i64) -> Result<Removal, &'static str> {
        self.scratch
            .listing()
            .and_then(|listing| listing.entries.iter().find(|e| e.path == path && e.born == born))
            .filter(|e| self.cleanable(e))
            .cloned()
            .map(Removal::File)
            .ok_or("Select a listed, unused scratch file with its current born value.")
    }

    pub(crate) fn confirm_manager_resource_action(&mut self, ctx: &egui::Context) {
        let Some(removal) = &self.manager.resources.pending else {
            return;
        };
        let (title, label, detail) = match removal {
            Removal::Stop { name, targets } => (
                "Stop this process tree?",
                "Stop",
                format!(
                    "Manager requests stopping {name} (PID {}) and {} descendants.",
                    targets[0].0,
                    targets.len() - 1
                ),
            ),
            Removal::File(file) => ("Delete this scratch file?", "Delete", file.path.clone()),
        };
        let Some(answer) = confirm_dialog(
            ctx,
            &self.palette,
            "manager_resource_confirm",
            440.,
            title,
            |ui| {
                ui.label(detail);
            },
            TextButton::new(ButtonKind::Danger, label),
        ) else {
            return;
        };
        let removal = self.manager.resources.pending.take().unwrap();
        self.changes.everything();
        if !answer {
            self.manager.resources.outcome = Some("Cancelled".into());
            return;
        }
        let valid = self.sees_processes()
            && matches!(self.connection, ConnectionState::Connected(_))
            && match &removal {
                Removal::Stop { targets, .. } => matches!(self.stop_targets(targets[0].0, targets[0].1),
                    Ok(Removal::Stop { targets: fresh, .. }) if *targets == fresh),
                Removal::File(file) => {
                    matches!(self.scratch_target(&file.path, file.born), Ok(Removal::File(fresh)) if fresh == *file)
                }
            };
        if !valid {
            self.manager.resources.outcome = Some("Target changed".into());
            self.show_toast(
                Toast::warning("Nothing changed")
                    .detail("What the Manager chose is no longer the same"),
            );
            return;
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        let ctx = ctx.clone();
        let job = std::thread::Builder::new()
            .name("manager-resources".into())
            .spawn(move || {
                let _ = tx.send(removal.run());
                ctx.request_repaint();
            });
        match job {
            Ok(_) => self.manager.resources.job = Some(rx),
            Err(error) => {
                self.manager.resources.outcome = Some(error.to_string());
                self.show_toast(Toast::failed("Nothing changed").detail(error));
            }
        }
    }

    pub(super) fn poll_manager_resources(&mut self, ctx: &egui::Context) {
        if let Some(job) = &self.manager.resources.job
            && let Ok(result) = job.try_recv()
        {
            self.manager.resources.job = None;
            self.manager.resources.outcome = Some(match &result {
                Ok(_) => "Resources request completed".into(),
                Err(err) => format!("Resources: {err}"),
            });
            self.show_toast(match result {
                Ok(done) => Toast::done(done),
                Err(err) => Toast::failed("The Manager could not do this").detail(err),
            });
            self.scratch.refresh();
            self.refresh_resources(ctx);
        }
    }

    pub(super) fn manager_resources(
        &mut self,
        ctx: &egui::Context,
        action: &str,
        p: &Value,
    ) -> Result<Value, &'static str> {
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            return Err("Daemon disconnected.");
        }
        if action == "history" {
            use crate::processes::history::{History, WINDOW_SEC};

            let window = match p.get("windowSec") {
                Some(value) => value.as_i64().filter(|n| (1..=WINDOW_SEC).contains(n))
                    .ok_or("windowSec must be an integer from 1 to 900.")?,
                None => WINDOW_SEC,
            };
            let since = p.get("since").map(|value| {
                value.as_i64().filter(|n| *n >= 0).ok_or("since must be a Unix timestamp in seconds.")
            }).transpose()?;
            let limit = p["limit"].as_u64().unwrap_or(DEFAULT_PAGE_LIMIT as u64)
                .clamp(1, MAX_PAGE_LIMIT as u64) as usize;
            let mut report = History::report(
                self.processes.diagnostics(), jiff::Timestamp::now().as_second(), window, since, limit,
            );
            report["dataAt"] = json!(iso_unix(report["sampledAt"].as_i64()));
            return Ok(report);
        }
        if matches!(action, "summary" | "inspect" | "refresh") {
            let refresh = action == "refresh";
            self.manager.resources.until = Some(Instant::now() + Duration::from_secs(8));
            if refresh {
                self.refresh_resources(ctx);
                if self.sees_processes() {
                    self.scratch.refresh();
                }
            }
            let database = if cfg!(test) {
                json!({})
            } else {
                crate::ui::processes::ProcessPage::manager_database(self, ctx, refresh)
            };
            if refresh {
                return Ok(json!({"refreshRequested":true}));
            }
            let query = Query::parse(action, p)?;
            return Ok(self.resource_read(action, &query, database));
        }
        if action == "compact_database" {
            if self.daemon_db_compact.in_flight {
                return Err("Database compaction already running.");
            }
            if !self.features().database_compaction {
                return Err("Daemon does not support database compaction.");
            }
            let mode = match p["mode"].as_str() {
                Some("checkpoint") => DatabaseCompactMode::Checkpoint,
                Some("vacuum") => DatabaseCompactMode::Vacuum,
                _ => return Err("Choose checkpoint or vacuum."),
            };
            self.request_daemon_db_compact(mode);
            return Ok(json!({"requested":mode.as_str()}));
        }
        if action == "qos_log" {
            use crate::processes::qos;
            if !self.resource_qos_available() {
                return Err("QoS needs a supported local host.");
            }
            let outcome = p
                .get("outcome")
                .map(|value| serde_json::from_value::<qos::DecisionKind>(value.clone()))
                .transpose()
                .map_err(|_| "Unknown QoS outcome.")?;
            let limit = p["limit"].as_u64().unwrap_or(15).clamp(1, 50) as usize;
            let report = &self.processes.qos;
            let recent: Vec<_> = report
                .recent
                .iter()
                .filter(|event| outcome.is_none_or(|kind| event.kind == kind))
                .take(limit)
                .collect();
            return Ok(json!({
                "enabled": self.config.auto_optimize,
                "pressure": report.headroom,
                "policy": qos::policy_facts().into_iter().collect::<BTreeMap<_, _>>(),
                "throttledCount": report.throttled.len(),
                "throttled": report.throttled.iter().take(limit).collect::<Vec<_>>(),
                "error": report.error,
                "decisions": recent
            }));
        }
        if matches!(action, "set_auto_optimize" | "set_agent_priority" | "qos_restore") {
            if !self.config.experimental_resource_qos {
                return Err("Turn on Auto-optimize in Settings > Experimental first.");
            }
            if !self.resource_qos_available() {
                return Err("Auto-optimize needs a supported local host.");
            }
        }
        if !self.sees_processes() {
            return Err("This control needs a local daemon.");
        }
        match action {
            "set_auto_optimize" => {
                let enabled = p["enabled"].as_bool().ok_or("Supply enabled.")?;
                self.set_auto_optimize(enabled, ctx);
                Ok(json!({"autoOptimize":enabled}))
            }
            "qos_restore" => {
                let id = p["agentId"]
                    .as_str()
                    .filter(|id| {
                        self.agents.contains_key(*id) && self.processes.qos.throttled.contains(*id)
                    })
                    .ok_or("Agent is no longer throttled.")?;
                if !self.config.auto_optimize
                    || self.config.agent_priorities.get(id) == Some(&Priority::High)
                {
                    return Err("Restore is unavailable or already requested.");
                }
                self.set_agent_priority(id.into(), Priority::High, ctx);
                Ok(json!({"agentId":id,"priority":"high","restoreRequested":true}))
            }
            "set_agent_priority" => {
                let id = p["agentId"]
                    .as_str()
                    .filter(|id| self.agents.contains_key(*id))
                    .ok_or("Unknown agent.")?;
                let priority: Priority =
                    serde_json::from_value(p["priority"].clone()).map_err(|_| "Invalid priority.")?;
                self.set_agent_priority(id.into(), priority, ctx);
                Ok(json!({"agentId":id,"priority":priority,"autoOptimize":self.config.auto_optimize}))
            }
            "set_cpu_limit" => {
                let percent = match p.get("percent") {
                    Some(Value::Null) => None,
                    Some(value) if value.as_u64().is_some_and(|n| (1..=100).contains(&n)) => {
                        Some(value.as_u64().unwrap() as u32)
                    }
                    _ => return Err("Supply percent from 1 to 100, or null for no CPU limit."),
                };
                let group = self
                    .cpu_limit()
                    .and_then(|l| l.group.clone())
                    .ok_or("No controllable daemon CPU group.")?;
                self.processes
                    .limiter
                    .set(group, percent, self.processes.snapshot.cores, ctx);
                self.processes
                    .limiter
                    .pending()
                    .ok_or("Could not start CPU limit worker.")?;
                Ok(json!({"requestedPercent":percent}))
            }
            #[cfg(target_os = "linux")]
            "set_disk_limit" => {
                use crate::io_throttle::{IoThrottleMode as Mode, ThrottleLevel as Level};
                let mode = match p["diskMode"].as_str() {
                    Some("off") => Mode::Off,
                    Some("auto") => Mode::Auto,
                    Some("gentle") => Mode::Manual(Level::Elevated),
                    Some("heavy") => Mode::Manual(Level::Heavy),
                    Some("strict") => Mode::Manual(Level::Severe),
                    _ => return Err("Invalid disk mode."),
                };
                let group = self.cpu_limit().and_then(|l| l.group.clone());
                self.processes
                    .io_throttler
                    .set_mode(mode, group, &self.fs_stats.snapshot, ctx)
                    .map_err(|_| "Cannot change disk limit for this daemon.")?;
                Ok(json!({"requestedDiskMode":p["diskMode"]}))
            }
            #[cfg(not(target_os = "linux"))]
            "set_disk_limit" => Err("Disk limits require Linux."),
            "stop_process" | "clean_scratch" => {
                if crate::host::is_flatpak() {
                    return Err("Host removal is unavailable in Flatpak.");
                }
                if self.manager.resources.pending.is_some() || self.manager.resources.job.is_some()
                {
                    return Err("Finish the current Resources request first.");
                }
                let removal = if action == "stop_process" {
                    let pid = p["pid"]
                        .as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .ok_or("Invalid PID.")?;
                    let started = p["started"]
                        .as_str()
                        .and_then(|s| s.parse().ok())
                        .ok_or("Supply the process start identity.")?;
                    self.stop_targets(pid, started)?
                } else {
                    self.scratch_target(
                        p["path"].as_str().ok_or("Missing path.")?,
                        p["born"].as_i64().ok_or("Missing born.")?,
                    )?
                };
                self.manager.resources.pending = Some(removal);
                self.manager.resources.outcome = None;
                Ok(json!({"awaitingWindowConfirmation":true}))
            }
            _ => Err("Unknown Resources action."),
        }
    }

    fn attribute_processes(&self) -> (Vec<AttributedProcess<'_>>, HashMap<u32, &ProcessInfo>) {
        let rows = &self.processes.snapshot.processes;
        let by_pid: HashMap<u32, &ProcessInfo> = rows.iter().map(|p| (p.pid, p)).collect();
        let mut by_parent: HashMap<u32, Vec<u32>> = HashMap::new();
        for p in rows {
            if p.parent != p.pid && by_pid.contains_key(&p.parent) {
                by_parent.entry(p.parent).or_default().push(p.pid);
            }
        }
        let mut memo = HashMap::with_capacity(rows.len());
        let mut visiting = HashSet::new();

        let attributed = rows
            .iter()
            .map(|p| {
                let descendant_count =
                    count_descendants(p.pid, &by_parent, &mut memo, &mut visiting, 0);
                let mut direct_agent = self.agent_of(&p.owner).map(str::to_owned);
                // If this process has no active owner (e.g. spawned under an active agent tree
                // without matching active env), inherit the nearest active agent ancestor.
                if direct_agent.is_none() && !matches!(p.owner, Owner::Hexu) {
                    let mut cur = p.parent;
                    let mut seen = HashSet::new();
                    for _ in 0..64 {
                        if cur == 0 || !seen.insert(cur) {
                            break;
                        }
                        let Some(up) = by_pid.get(&cur) else {
                            break;
                        };
                        if matches!(up.owner, Owner::Hexu) {
                            break;
                        }
                        if let Some(aid) = self.agent_of(&up.owner) {
                            direct_agent = Some(aid.to_owned());
                            break;
                        }
                        cur = up.parent;
                    }
                }
                let (owner_kind, archived_agent_id, archived_agent_label) = if direct_agent.is_some()
                {
                    match &p.owner {
                        Owner::Agent { .. } => ("agent", None, None),
                        Owner::Terminal { .. } => ("terminal", None, None),
                        Owner::Script { .. } => ("script", None, None),
                        Owner::Hexu => ("paseo", None, None),
                    }
                } else {
                    match &p.owner {
                        Owner::Agent { id, cwd, .. } => (
                            "archived_agent",
                            Some(id.clone()),
                            Some(archived_agent_label(id, cwd.as_deref())),
                        ),
                        Owner::Terminal { .. } => ("terminal", None, None),
                        Owner::Script { .. } => ("script", None, None),
                        Owner::Hexu => ("paseo", None, None),
                    }
                };
                let workspace_id = direct_agent
                    .as_deref()
                    .and_then(|id| self.agents.get(id))
                    .and_then(|a| a.snapshot.workspace_id.clone())
                    .or_else(|| match &p.owner {
                        Owner::Agent { workspace, .. }
                        | Owner::Terminal { workspace }
                        | Owner::Script { workspace, .. } => workspace.clone(),
                        Owner::Hexu => None,
                    });
                let cwd = p
                    .live_cwd
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| match &p.owner {
                        Owner::Agent { cwd, .. } => cwd.clone().filter(|s| !s.is_empty()),
                        _ => None,
                    });
                AttributedProcess {
                    info: p,
                    agent_id: direct_agent,
                    archived_agent_id,
                    archived_agent_label,
                    workspace_id,
                    cwd,
                    owner_kind,
                    descendant_count,
                    protected: self.protected_process(p),
                }
            })
            .collect();
        (attributed, by_pid)
    }

    fn build_agent_rollups(
        &self,
        attributed: &[AttributedProcess<'_>],
        by_pid: &HashMap<u32, &ProcessInfo>,
        avail: Availability,
    ) -> (Vec<AgentRollup>, usize) {
        let mut active_map: BTreeMap<String, AgentRollup> = BTreeMap::new();
        for (id, entry) in &self.agents {
            let listed = self.listed_agent(id);
            let parent_agent_id = (listed != id.as_str()).then(|| listed.to_owned());
            let ws_id = entry.snapshot.workspace_id.clone();
            let ws_name = ws_id
                .as_deref()
                .and_then(|wid| self.workspaces.get(wid))
                .map(|w| w.title_across_projects().to_owned());
            let hist = self.processes.owner_history.get(&format!("agent {id}"));
            active_map.insert(
                id.clone(),
                AgentRollup {
                    agent_id: id.clone(),
                    title: entry.snapshot.display_title().to_owned(),
                    status: format!("{:?}", self.agent_status(id)),
                    priority: self.config.agent_priorities.get(id).copied().unwrap_or_default(),
                    focused: self.selected_agent_id.as_ref() == Some(id),
                    archived: false,
                    cwd: (!entry.snapshot.cwd.is_empty()).then(|| entry.snapshot.cwd.clone()),
                    workspace_id: ws_id,
                    workspace_name: ws_name,
                    parent_agent_id,
                    session_disk_bytes: hist.filter(|_| avail.disk_io).map(|h| h.total_disk),
                    session_net_bytes: hist.filter(|_| avail.net_io).map(|h| h.total_net),
                    stats: RollupStats::default(),
                },
            );
        }

        let mut archived_map: BTreeMap<String, AgentRollup> = BTreeMap::new();
        for ap in attributed {
            if let Some(aid) = &ap.agent_id
                && let Some(rollup) = active_map.get_mut(aid)
            {
                rollup.stats.add(ap.info);
            } else if let Some(arch_id) = &ap.archived_agent_id {
                let hist = self.processes.owner_history.get(&format!("agent {arch_id}"));
                let rollup = archived_map.entry(arch_id.clone()).or_insert_with(|| AgentRollup {
                    agent_id: arch_id.clone(),
                    title: ap
                        .archived_agent_label
                        .clone()
                        .unwrap_or_else(|| arch_id.clone()),
                    status: "Archived".to_owned(),
                    priority: Priority::default(),
                    focused: false,
                    archived: true,
                    cwd: ap.cwd.clone(),
                    workspace_id: ap.workspace_id.clone(),
                    workspace_name: ap
                        .workspace_id
                        .as_deref()
                        .and_then(|wid| self.workspaces.get(wid))
                        .map(|w| w.title_across_projects().to_owned()),
                    parent_agent_id: None,
                    session_disk_bytes: hist.filter(|_| avail.disk_io).map(|h| h.total_disk),
                    session_net_bytes: hist.filter(|_| avail.net_io).map(|h| h.total_net),
                    stats: RollupStats::default(),
                });
                if rollup.cwd.is_none() {
                    rollup.cwd = ap.cwd.clone();
                }
                rollup.stats.add(ap.info);
            }
        }

        let leftover_agent_count = archived_map.len();
        let mut all: Vec<AgentRollup> = active_map
            .into_values()
            .chain(archived_map.into_values())
            .collect();
        for r in &mut all {
            r.stats.finalize_roots(by_pid);
        }
        (all, leftover_agent_count)
    }

    fn build_workspace_rollups(
        &self,
        attributed: &[AttributedProcess<'_>],
        by_pid: &HashMap<u32, &ProcessInfo>,
    ) -> Vec<WorkspaceRollup> {
        let mut map: BTreeMap<String, WorkspaceRollup> = BTreeMap::new();
        let folder_size_for = |cwd: Option<&str>| -> Option<u64> {
            let cwd = cwd?;
            match self.folder_sizes.get(cwd) {
                FolderSize::Known(bytes) => Some(bytes),
                FolderSize::Pending | FolderSize::Missing => None,
            }
        };

        for (id, ws) in &self.workspaces {
            let cwd = ws.workspace_directory.clone().filter(|s| !s.is_empty());
            let folder_bytes = folder_size_for(cwd.as_deref());
            map.insert(
                id.clone(),
                WorkspaceRollup {
                    workspace_id: id.clone(),
                    name: ws.title_across_projects().to_owned(),
                    cwd,
                    archived: false,
                    agent_ids: HashSet::new(),
                    folder_bytes,
                    cgroup: None,
                    stats: RollupStats::default(),
                },
            );
        }

        for (aid, entry) in &self.agents {
            if let Some(wid) = &entry.snapshot.workspace_id {
                let ws = map.entry(wid.clone()).or_insert_with(|| WorkspaceRollup {
                    workspace_id: wid.clone(),
                    name: wid.clone(),
                    cwd: (!entry.snapshot.cwd.is_empty()).then(|| entry.snapshot.cwd.clone()),
                    archived: !self.workspaces.contains_key(wid),
                    agent_ids: HashSet::new(),
                    folder_bytes: folder_size_for((!entry.snapshot.cwd.is_empty()).then_some(entry.snapshot.cwd.as_str())),
                    cgroup: None,
                    stats: RollupStats::default(),
                });
                ws.agent_ids.insert(aid.clone());
            }
        }

        for ap in attributed {
            let Some(wid) = &ap.workspace_id else {
                continue;
            };
            let ws = map.entry(wid.clone()).or_insert_with(|| WorkspaceRollup {
                workspace_id: wid.clone(),
                name: self
                    .workspaces
                    .get(wid)
                    .map_or_else(|| wid.clone(), |w| w.title_across_projects().to_owned()),
                cwd: ap.cwd.clone(),
                archived: !self.workspaces.contains_key(wid),
                agent_ids: HashSet::new(),
                folder_bytes: folder_size_for(ap.cwd.as_deref()),
                cgroup: None,
                stats: RollupStats::default(),
            });
            if let Some(aid) = &ap.agent_id {
                ws.agent_ids.insert(aid.clone());
            }
            ws.stats.add(ap.info);
        }

        for cg in &self.processes.snapshot.workspace_cgroups {
            if let Some(wid) = &cg.workspace_id {
                let ws = map.entry(wid.clone()).or_insert_with(|| WorkspaceRollup {
                    workspace_id: wid.clone(),
                    name: self
                        .workspaces
                        .get(wid)
                        .map_or_else(|| wid.clone(), |w| w.title_across_projects().to_owned()),
                    cwd: None,
                    archived: !self.workspaces.contains_key(wid),
                    agent_ids: HashSet::new(),
                    folder_bytes: None,
                    cgroup: None,
                    stats: RollupStats::default(),
                });
                ws.cgroup = Some(cgroup_json(cg));
            }
        }

        let mut list: Vec<WorkspaceRollup> = map.into_values().collect();
        for w in &mut list {
            w.stats.finalize_roots(by_pid);
        }
        list
    }

    fn availability(&self, local: bool, database_status: &'static str) -> Availability {
        let snapshot = &self.processes.snapshot;
        let fs = &self.fs_stats.snapshot;
        let has_cpu = snapshot.cores > 0;
        let has_memory = snapshot.total_memory > 0 || !snapshot.processes.is_empty();
        let has_gpu = crate::gpu::summary_utilization(&snapshot.gpus).is_some()
            || snapshot.processes.iter().any(|p| p.gpu > 0.0);
        let has_vram = crate::gpu::summary_vram(&snapshot.gpus).is_some()
            || snapshot.processes.iter().any(|p| p.vram > 0);
        let has_disk_io = snapshot
            .has_disk_io
            .unwrap_or_else(|| snapshot.processes.iter().any(|p| p.disk.total() > 0));
        Availability {
            cpu: has_cpu,
            memory: has_memory,
            gpu: has_gpu,
            vram: has_vram,
            disk_io: has_disk_io,
            disk_space: snapshot.space.is_some(),
            net_io: snapshot.has_net_io,
            system_net: !fs.kernel.net.ifaces.is_empty(),
            database: database_status,
            filesystem: fs.sampled_secs > 0 || !fs.filesystems.is_empty(),
            worktrees: fs.worktrees.is_some(),
            units: local && self.units.list().is_some(),
            scratch: local && self.scratch.listing().is_some(),
            agent_data: local && self.agent_data.listing().is_some(),
            folders: local && !workspace_folders(&self.agents).is_empty(),
            qos: self.resource_qos_available(),
        }
    }

    fn process_json(&self, ap: &AttributedProcess<'_>, avail: Availability) -> Value {
        let p = ap.info;
        let uptime_secs = (p.started_at > 0)
            .then(|| jiff::Timestamp::now().as_second().saturating_sub(p.started_at));
        let connections: Vec<_> = p
            .active_connections
            .iter()
            .take(8)
            .map(|c| {
                json!({
                    "remote": c.remote,
                    "rate": avail.net_io.then(|| net_json(c.rate)),
                })
            })
            .collect();
        // Raw command-line arguments are omitted to avoid exposing secrets or prompt text.
        json!({
            "pid": p.pid,
            "parent": p.parent,
            "started": p.started.to_string(),
            "startTime": (p.started_at > 0).then_some(p.started_at),
            "startedAt": iso_unix((p.started_at > 0).then_some(p.started_at)),
            "uptimeSecs": uptime_secs,
            "name": p.name,
            "cwd": ap.cwd,
            "ownerKind": ap.owner_kind,
            "agentId": ap.agent_id,
            "archivedAgentId": ap.archived_agent_id,
            "archivedAgentLabel": ap.archived_agent_label,
            "workspaceId": ap.workspace_id,
            "protected": ap.protected,
            "descendantCount": ap.descendant_count,
            "cpu": avail.cpu.then_some(round_tenth(p.cpu)),
            "memory": avail.memory.then_some(p.memory),
            "disk": avail.disk_io.then(|| disk_json(p.disk)),
            "network": avail.net_io.then(|| net_json(p.net)),
            "gpu": avail.gpu.then_some(round_tenth(p.gpu)),
            "vram": avail.vram.then_some(p.vram),
            "threads": (p.threads > 0).then_some(p.threads),
            "openFds": (p.open_fds > 0).then_some(p.open_fds),
            "ports": p.listening_ports,
            "activeConnections": connections,
            "activeConnectionCount": p.active_connections.len(),
            "openScratchCount": p.open_scratch_paths.len(),
        })
    }

    fn resource_read(&self, action: &str, q: &Query, raw_database: Value) -> Value {
        let snapshot = &self.processes.snapshot;
        let fs = &self.fs_stats.snapshot;
        let local = self.sees_processes();
        let (db_status, database) = database_status_and_value(raw_database);
        let avail = self.availability(local, db_status);
        let (attributed, by_pid) = self.attribute_processes();
        let (agent_rollups, leftover_agent_count) = self.build_agent_rollups(&attributed, &by_pid, avail);
        let workspace_rollups = self.build_workspace_rollups(&attributed, &by_pid);
        let all_suggestions = crate::ui::suggestions::manager_suggestions(self);
        let listening_port_count: usize = snapshot
            .processes
            .iter()
            .flat_map(|p| p.listening_ports.iter().copied())
            .collect::<HashSet<_>>()
            .len();
        let scratch_listing = self.scratch.listing().filter(|_| local);
        let unit_list = self.units.list().filter(|_| local);
        let agent_data_listing = self.agent_data.listing().filter(|_| local);
        let folder_count = if local {
            workspace_folders(&self.agents).len()
        } else {
            0
        };

        let proc_ts = self.processes.last_sample_unix();
        let fs_ts = (fs.sampled_secs > 0).then_some(fs.sampled_secs);
        let db_ts = database["sampledAt"].as_i64().filter(|&s| s > 0);
        let data_ts = proc_ts.or(fs_ts).or(db_ts);
        let data_at = iso_unix(data_ts);

        if q.section != "overview" {
            return self.resource_section(
                q,
                avail,
                data_ts,
                data_at,
                proc_ts,
                fs_ts,
                db_ts,
                database,
                &attributed,
                agent_rollups,
                workspace_rollups,
                all_suggestions,
            );
        }

        let total_cpu = avail
            .cpu
            .then(|| round_tenth(snapshot.processes.iter().map(|p| p.cpu).sum::<f32>()));
        let total_mem = avail
            .memory
            .then(|| snapshot.processes.iter().map(|p| p.memory).sum::<u64>());
        let total_disk_io = avail
            .disk_io
            .then(|| disk_json(snapshot.processes.iter().map(|p| p.disk).sum::<DiskUse>()));
        let proc_gpu: f32 = snapshot.processes.iter().map(|p| p.gpu).sum();
        let proc_vram: u64 = snapshot.processes.iter().map(|p| p.vram).sum();
        let gpu = crate::gpu::summary_utilization(&snapshot.gpus)
            .or_else(|| (proc_gpu > 0.0).then_some(proc_gpu))
            .map(round_tenth);
        let vram = crate::gpu::summary_vram(&snapshot.gpus)
            .or_else(|| (proc_vram > 0).then_some((proc_vram, 0)))
            .map(|(used, total)| json!({"used": used, "total": total}));
        let disk_space = snapshot
            .space
            .map(|s| json!({"total": s.total, "used": s.total.saturating_sub(s.free), "free": s.free}));
        let tracked_net = avail
            .net_io
            .then(|| net_json(snapshot.processes.iter().map(|p| p.net).sum::<NetUse>()));
        let system_net = avail.system_net.then(|| {
            json!({
                "rx": fs.kernel.net.rx_bps,
                "tx": fs.kernel.net.tx_bps,
                "total": fs.kernel.net.rx_bps.saturating_add(fs.kernel.net.tx_bps),
                "ifaceCount": fs.kernel.net.ifaces.len(),
            })
        });
        let inotify = (snapshot.inotify_watches > 0
            || snapshot.inotify_instances > 0
            || fs.kernel.vfs.inotify.max_user_watches > 0)
            .then(|| {
                json!({
                    "instances": snapshot.inotify_instances,
                    "watches": snapshot.inotify_watches,
                    "maxInstances": (fs.kernel.vfs.inotify.max_user_instances > 0)
                        .then_some(fs.kernel.vfs.inotify.max_user_instances),
                    "maxWatches": (fs.kernel.vfs.inotify.max_user_watches > 0)
                        .then_some(fs.kernel.vfs.inotify.max_user_watches),
                })
            });

        #[cfg(target_os = "linux")]
        let disk_limit = local.then(|| {
            use crate::io_throttle::IoThrottleMode;
            let control = &self.processes.io_throttler;
            let mode = match control.mode {
                IoThrottleMode::Off => "off".to_owned(),
                IoThrottleMode::Auto => "auto".to_owned(),
                IoThrottleMode::Manual(level) => level.label().to_ascii_lowercase(),
            };
            json!({"mode": mode, "cap": control.level.cap_summary(), "pending": control.pending})
        });
        #[cfg(not(target_os = "linux"))]
        let disk_limit = Value::Null;

        let limits = self.cpu_limit();
        let disk_io_label = if cfg!(windows) { "Process I/O" } else { "Disk I/O" };
        let remote_hostname = match &self.connection {
            ConnectionState::Connected(info) if !local => Some(info.hostname.as_str()),
            _ => None,
        };

        // Filtered & sorted top consumers (processes).
        let mut proc_items: Vec<&AttributedProcess<'_>> = attributed
            .iter()
            .filter(|ap| {
                q.matches_owner(ap.agent_id.as_deref(), ap.workspace_id.as_deref())
                    && q.matches_text(&[
                        &ap.info.name,
                        ap.cwd.as_deref().unwrap_or_default(),
                        ap.agent_id.as_deref().unwrap_or_default(),
                        ap.workspace_id.as_deref().unwrap_or_default(),
                    ])
            })
            .collect();
        proc_items.sort_by(|a, b| self.cmp_process(a, b, q, avail));
        let (proc_page, proc_meta) = paginate(proc_items, q.offset, q.limit);
        let top_consumers: Vec<Value> = proc_page
            .into_iter()
            .map(|ap| self.process_json(ap, avail))
            .collect();

        // Filtered & sorted agents (active agents first in summary unless sorted otherwise).
        let mut active_agents: Vec<&AgentRollup> = agent_rollups
            .iter()
            .filter(|a| !a.archived)
            .filter(|a| {
                q.matches_owner(Some(&a.agent_id), a.workspace_id.as_deref())
                    && q.matches_text(&[
                        &a.agent_id,
                        &a.title,
                        a.workspace_name.as_deref().unwrap_or_default(),
                        a.cwd.as_deref().unwrap_or_default(),
                    ])
            })
            .collect();
        active_agents.sort_by(|a, b| a.sort_cmp(b, q, avail));
        let (agent_page, agent_meta) = paginate(active_agents, q.offset, q.limit);
        let agents_json: Vec<Value> = agent_page.into_iter().map(|a| a.to_json(avail)).collect();

        let mut ws_items: Vec<&WorkspaceRollup> = workspace_rollups
            .iter()
            .filter(|w| {
                q.workspace_id.as_deref().is_none_or(|wid| w.workspace_id == wid)
                    && q.matches_text(&[
                        &w.workspace_id,
                        &w.name,
                        w.cwd.as_deref().unwrap_or_default(),
                    ])
            })
            .collect();
        ws_items.sort_by(|a, b| a.sort_cmp(b, q, avail));
        let top_workspaces: Vec<Value> = ws_items
            .into_iter()
            .take(q.limit)
            .map(|w| w.to_json(avail))
            .collect();

        let filtered_suggestions = filter_sort_suggestions(all_suggestions, q);
        let suggestion_total = filtered_suggestions.len();
        let top_suggestions: Vec<Value> = filtered_suggestions
            .into_iter()
            .take(q.limit)
            .collect();

        // Compact owner-kind breakdown (mirrors hexu-ui Running tab root groups).
        let (mut daemon_cnt, mut daemon_cpu, mut daemon_mem) = (0usize, 0f32, 0u64);
        let (mut leftover_cnt, mut leftover_cpu, mut leftover_mem) = (0usize, 0f32, 0u64);
        for ap in &attributed {
            if matches!(ap.owner_kind, "paseo") {
                daemon_cnt += 1;
                daemon_cpu += ap.info.cpu;
                daemon_mem = daemon_mem.saturating_add(ap.info.memory);
            } else if ap.agent_id.is_none() {
                leftover_cnt += 1;
                leftover_cpu += ap.info.cpu;
                leftover_mem = leftover_mem.saturating_add(ap.info.memory);
            }
        }

        let mut body = json!({
            "section": "overview",
            "sections": ALL_SECTIONS,
            "local": local,
            "remoteHostname": remote_hostname,
            "hasResourcesView": self.has_resources_view(),
            "loading": snapshot.cores == 0,
            "sampledAt": data_ts,
            "dataAt": data_at,
            "timestamps": {
                "processes": proc_ts,
                "filesystem": fs_ts,
                "database": db_ts,
            },
            "sortBy": q.sort_by.as_str(),
            "sortOrder": q.sort_order.as_str(),
            "offset": q.offset,
            "limit": q.limit,
            "pageSize": q.limit,
            "total": proc_meta.total,
            "hasMore": proc_meta.has_more || agent_meta.has_more,
            "nextCursor": proc_meta.next_cursor,
            "availability": avail.to_json(),
            "cores": (snapshot.cores > 0).then_some(snapshot.cores),
            "cpu": total_cpu,
            "memory": total_mem,
            "totalMemory": (snapshot.total_memory > 0).then_some(snapshot.total_memory),
            "disk": disk_space,
            "diskActivity": total_disk_io,
            "diskIoLabel": disk_io_label,
            "gpu": gpu,
            "gpuCount": snapshot.gpus.len(),
            "vram": vram,
            "network": tracked_net,
            "systemNetwork": system_net,
            "inotify": inotify,
            "database": database,
            "compacting": self.daemon_db_compact.in_flight,
        });
        let obj = body.as_object_mut().expect("json object");
        let extra = json!({
            "cpuLimitCores": limits.and_then(|l| l.cores),
            "cpuLimitPending": self.processes.limiter.pending().is_some(),
            "canSetLimits": local && limits.is_some_and(|l| l.group.is_some()),
            "diskLimit": disk_limit,
            "experimentalResourceQos": self.config.experimental_resource_qos,
            "autoOptimize": self.config.auto_optimize,
            "qosAvailable": self.resource_qos_available(),
            "qos": {
                "throttledCount": self.processes.qos.throttled.len(),
                "decisionCount": self.processes.qos.recent.len(),
                "headroom": self.processes.qos.headroom,
                "error": self.processes.qos.error,
            },
            "processCount": snapshot.processes.len(),
            "agentCount": self.agents.len(),
            "leftoverAgentCount": leftover_agent_count,
            "workspaceCount": workspace_rollups.len(),
            "folderCount": avail.folders.then_some(folder_count),
            "filesystemCount": avail.filesystem.then_some(fs.filesystems.len()),
            "unitCount": unit_list.map(<[_]>::len),
            "scratchCount": scratch_listing.map(|l| l.entries.len()),
            "agentDataCount": agent_data_listing.map(|l| l.items.len()),
            "suggestionCount": suggestion_total,
            "listeningPortCount": listening_port_count,
            "portForwardCount": self.port_forwards.forwards.len(),
            "cgroupCount": snapshot.workspace_cgroups.len(),
            "ownerGroups": {
                "paseo": {
                    "processCount": daemon_cnt,
                    "cpu": avail.cpu.then_some(round_tenth(daemon_cpu)),
                    "memory": avail.memory.then_some(daemon_mem),
                },
                "leftover": {
                    "processCount": leftover_cnt,
                    "cpu": avail.cpu.then_some(round_tenth(leftover_cpu)),
                    "memory": avail.memory.then_some(leftover_mem),
                },
            },
            "topConsumers": top_consumers,
            "topAgents": agents_json,
            "topWorkspaces": top_workspaces,
            "topSuggestions": top_suggestions,
            "agents": agents_json,
            "awaitingWindowConfirmation": self.manager.resources.confirming(),
            "outcome": self.manager.resources.outcome,
        });
        if let Value::Object(map) = extra {
            obj.extend(map);
        }

        // For `inspect` without an explicit `section`, also include bounded first-page slices
        // of processes and scratch so existing callers expecting them continue to work.
        if action == "inspect" {
            let obj = body.as_object_mut().expect("json object");
            obj.insert("processes".into(), json!(obj["topConsumers"].clone()));
            let scratch_page: Vec<Value> = scratch_listing
                .into_iter()
                .flat_map(|l| &l.entries)
                .filter(|e| {
                    q.matches_text(&[&e.path, &e.shown, e.folder.as_deref().unwrap_or_default()])
                })
                .skip(q.offset)
                .take(q.limit)
                .map(|e| self.scratch_entry_json(e))
                .collect();
            obj.insert("scratch".into(), json!(scratch_page));
            obj.insert("suggestions".into(), json!(obj["topSuggestions"].clone()));
        }

        body
    }

    #[allow(clippy::too_many_arguments)]
    fn resource_section(
        &self,
        q: &Query,
        avail: Availability,
        data_ts: Option<i64>,
        data_at: Option<String>,
        proc_ts: Option<i64>,
        fs_ts: Option<i64>,
        db_ts: Option<i64>,
        database: Value,
        attributed: &[AttributedProcess<'_>],
        agent_rollups: Vec<AgentRollup>,
        workspace_rollups: Vec<WorkspaceRollup>,
        all_suggestions: Vec<Value>,
    ) -> Value {
        let local = self.sees_processes();
        let snapshot = &self.processes.snapshot;
        let fs = &self.fs_stats.snapshot;
        let (items, meta, extra): (Value, PageMeta, Option<Value>) = match q.section {
            "processes" => {
                let mut rows: Vec<&AttributedProcess<'_>> = attributed
                    .iter()
                    .filter(|ap| {
                        q.matches_owner(ap.agent_id.as_deref(), ap.workspace_id.as_deref())
                            && q.matches_text(&[
                                &ap.info.name,
                                ap.cwd.as_deref().unwrap_or_default(),
                                ap.agent_id.as_deref().unwrap_or_default(),
                                ap.archived_agent_label.as_deref().unwrap_or_default(),
                                ap.workspace_id.as_deref().unwrap_or_default(),
                            ])
                    })
                    .collect();
                rows.sort_by(|a, b| self.cmp_process(a, b, q, avail));
                let (page, meta) = paginate(rows, q.offset, q.limit);
                let json_rows: Vec<Value> = page
                    .into_iter()
                    .map(|ap| self.process_json(ap, avail))
                    .collect();
                (json!(json_rows), meta, None)
            }
            "agents" => {
                let mut rows: Vec<AgentRollup> = agent_rollups
                    .into_iter()
                    .filter(|a| {
                        q.matches_owner(Some(&a.agent_id), a.workspace_id.as_deref())
                            && q.matches_text(&[
                                &a.agent_id,
                                &a.title,
                                a.workspace_name.as_deref().unwrap_or_default(),
                                a.cwd.as_deref().unwrap_or_default(),
                            ])
                    })
                    .collect();
                rows.sort_by(|a, b| a.sort_cmp(b, q, avail));
                let (page, meta) = paginate(rows, q.offset, q.limit);
                let json_rows: Vec<Value> = page.into_iter().map(|a| a.to_json(avail)).collect();
                (json!(json_rows), meta, None)
            }
            "workspaces" => {
                let mut rows: Vec<WorkspaceRollup> = workspace_rollups
                    .into_iter()
                    .filter(|w| {
                        q.workspace_id.as_deref().is_none_or(|wid| w.workspace_id == wid)
                            && q.matches_text(&[
                                &w.workspace_id,
                                &w.name,
                                w.cwd.as_deref().unwrap_or_default(),
                            ])
                    })
                    .collect();
                rows.sort_by(|a, b| a.sort_cmp(b, q, avail));
                let (page, meta) = paginate(rows, q.offset, q.limit);
                let json_rows: Vec<Value> = page.into_iter().map(|w| w.to_json(avail)).collect();
                (json!(json_rows), meta, None)
            }
            "folders" => {
                if !local {
                    let (_, meta) = paginate(Vec::<Value>::new(), q.offset, q.limit);
                    (json!([]), meta, Some(json!({"status": "unavailable"})))
                } else {
                    let mut rows: Vec<(String, Option<u64>, String, String, Option<String>)> =
                        workspace_folders(&self.agents)
                            .into_iter()
                            .filter_map(|(folder, agents)| {
                                let agent = agents
                                    .into_iter()
                                    .max_by_key(|a| (a.updated_secs, &a.snapshot.id))?;
                                let ws_id = agent.snapshot.workspace_id.clone();
                                if !q.matches_owner(Some(&agent.snapshot.id), ws_id.as_deref()) {
                                    return None;
                                }
                                let shown = crate::display::home_relative(Path::new(&folder));
                                if !q.matches_text(&[&folder, &shown, &agent.project_label]) {
                                    return None;
                                }
                                let bytes = match self.folder_sizes.get(&folder) {
                                    FolderSize::Known(b) => Some(b),
                                    FolderSize::Pending | FolderSize::Missing => None,
                                };
                                Some((folder, bytes, shown, agent.project_label.clone(), ws_id))
                            })
                            .collect();
                    rows.sort_by(|a, b| {
                        let ord = match q.sort_by {
                            SortBy::Name | SortBy::Agent | SortBy::Workspace => {
                                cmp_str(&a.3, &b.3, q.sort_order)
                            }
                            _ => cmp_opt_u64(a.1, b.1, q.sort_order),
                        };
                        ord.then_with(|| a.0.cmp(&b.0))
                    });
                    let (page, meta) = paginate(rows, q.offset, q.limit);
                    let json_rows: Vec<Value> = page
                        .into_iter()
                        .map(|(folder, bytes, shown, label, ws_id)| {
                            let caches = if cfg!(test) {
                                Vec::new()
                            } else {
                                crate::ui::processes::detect_workspace_cache_dirs(&folder)
                            };
                            json!({
                                "path": folder,
                                "displayPath": shown,
                                "projectLabel": label,
                                "workspaceId": ws_id,
                                "bytes": bytes,
                                "cacheDirs": caches,
                            })
                        })
                        .collect();
                    let extra = json!({"pendingCount": self.folder_sizes.left()});
                    (json!(json_rows), meta, Some(extra))
                }
            }
            "filesystems" => {
                let mut rows: Vec<&crate::fs_stats::MountedFs> = fs
                    .filesystems
                    .iter()
                    .filter(|m| q.matches_text(&[&m.mount_point, &m.fstype, &m.source, &m.health.label]))
                    .collect();
                rows.sort_by(|a, b| {
                    let ord = match q.sort_by {
                        SortBy::Name => cmp_str(&a.mount_point, &b.mount_point, q.sort_order),
                        _ => cmp_opt_u64(
                            a.space.map(|s| s.used_bytes),
                            b.space.map(|s| s.used_bytes),
                            q.sort_order,
                        ),
                    };
                    ord.then_with(|| a.mount_point.cmp(&b.mount_point))
                });
                let (page, meta) = paginate(rows, q.offset, q.limit);
                let json_rows: Vec<Value> = page
                    .into_iter()
                    .map(|m| {
                        // Raw mount options are omitted to avoid exposing network credentials.
                        json!({
                            "id": m.id,
                            "mountPoint": m.mount_point,
                            "extraMounts": m.extra_mounts,
                            "fstype": m.fstype,
                            "readOnly": m.read_only,
                            "space": m.space.map(|s| json!({
                                "totalBytes": s.total_bytes,
                                "usedBytes": s.used_bytes,
                                "availBytes": s.avail_bytes,
                                "totalInodes": (s.total_inodes > 0).then_some(s.total_inodes),
                                "usedInodes": (s.total_inodes > 0).then_some(s.used_inodes),
                            })),
                            "deviceRate": m.device_rate.as_ref().map(|d| json!({
                                "name": d.name,
                                "busyPct": d.busy_pct,
                                "readBps": d.read_bps,
                                "writeBps": d.write_bps,
                                "queueDepth": d.queue_depth,
                                "tempC": d.temp_c,
                                "link": d.link_label,
                            })),
                            "health": {
                                "level": format!("{:?}", m.health.level),
                                "label": m.health.label,
                                "reason": m.health.reason,
                            },
                        })
                    })
                    .collect();
                let overall = json!({
                    "overallHealth": {
                        "level": format!("{:?}", fs.overall_health.level),
                        "label": fs.overall_health.label,
                        "reason": fs.overall_health.reason,
                    },
                });
                (json!(json_rows), meta, Some(overall))
            }
            "kernel" => {
                let k = &fs.kernel;
                let partial = k.is_partial();
                let psi = |p: Option<crate::fs_stats::PsiIo>| {
                    p.map(|v| {
                        json!({
                            "someAvg10": v.some_avg10,
                            "someAvg60": v.some_avg60,
                            "someAvg300": v.some_avg300,
                            "fullAvg10": v.full_avg10,
                            "fullAvg60": v.full_avg60,
                            "fullAvg300": v.full_avg300,
                        })
                    })
                };
                let kernel_json = json!({
                    "available": avail.filesystem,
                    "partial": partial,
                    "psiIo": psi(k.psi_io),
                    "psiCpu": psi(k.psi_cpu),
                    "psiMem": psi(k.psi_mem),
                    "memory": (!partial).then(|| json!({
                        "dirtyBytes": k.mem.dirty_bytes,
                        "writebackBytes": k.mem.writeback_bytes,
                        "slabReclaimableBytes": k.mem.slab_reclaimable_bytes,
                        "slabUnreclaimableBytes": k.mem.slab_unreclaimable_bytes,
                    })),
                    "swap": (k.swap.swap_total_bytes > 0 || k.swap.oom_kills > 0).then(|| json!({
                        "totalBytes": k.swap.swap_total_bytes,
                        "usedBytes": k.swap.swap_used_bytes,
                        "inBps": k.swap.swap_in_bps,
                        "outBps": k.swap.swap_out_bps,
                        "oomKills": k.swap.oom_kills,
                        "oomKillsDelta": k.swap.oom_kills_delta,
                        "zramRatio": k.swap.zram_ratio(),
                    })),
                    "vfs": (!partial).then(|| json!({
                        "dentries": k.vfs.dentries,
                        "dentriesUnused": k.vfs.dentries_unused,
                        "inodes": k.vfs.inodes,
                        "inodesUnused": k.vfs.inodes_unused,
                        "openFiles": k.vfs.open_files,
                        "maxFiles": k.vfs.max_files,
                        "inotify": {
                            "maxUserWatches": k.vfs.inotify.max_user_watches,
                            "maxUserInstances": k.vfs.inotify.max_user_instances,
                            "trackedWatches": k.vfs.inotify.tracked_watches,
                            "trackedInstances": k.vfs.inotify.tracked_instances,
                        },
                    })),
                    "network": avail.system_net.then(|| json!({
                        "rxBps": k.net.rx_bps,
                        "txBps": k.net.tx_bps,
                        "ifaces": k.net.ifaces.iter().take(16).map(|i| json!({
                            "name": i.name,
                            "rxBps": i.rx_bps,
                            "txBps": i.tx_bps,
                            "rxErrs": i.rx_errs,
                            "txErrs": i.tx_errs,
                        })).collect::<Vec<_>>(),
                    })),
                    "nvme": k.nvme.iter().take(16).map(|n| json!({
                        "ctrl": n.ctrl,
                        "model": n.model,
                        "tempC": n.temp_c,
                        "tempWarnC": n.temp_warn_c,
                        "tempCritC": n.temp_crit_c,
                        "tempAlarm": n.temp_alarm,
                        "link": n.link_label(),
                    })).collect::<Vec<_>>(),
                    "devices": k.devices.iter().take(16).map(|d| json!({
                        "name": d.name,
                        "sizeBytes": d.size_bytes,
                        "busyPct": d.busy_pct,
                        "readBps": d.read_bps,
                        "writeBps": d.write_bps,
                        "queueDepth": d.queue_depth,
                        "tempC": d.temp_c,
                        "link": d.link_label,
                    })).collect::<Vec<_>>(),
                });
                let (_, meta) = paginate(vec![()], 0, 1);
                (json!([kernel_json]), meta, None)
            }
            "worktrees" => {
                let Some(wt) = &fs.worktrees else {
                    let (_, meta) = paginate(Vec::<Value>::new(), q.offset, q.limit);
                    return self.wrap_section(
                        q, avail, data_ts, data_at, proc_ts, fs_ts, db_ts, database,
                        json!([]), meta, Some(json!({"status": "unavailable"})),
                    );
                };
                let mut repos: Vec<&crate::fs_stats::RepoWorktrees> = wt
                    .repos
                    .iter()
                    .filter(|r| q.matches_text(&[&r.name, &r.path]))
                    .collect();
                repos.sort_by(|a, b| {
                    let ord = match q.sort_by {
                        SortBy::Name => cmp_str(&a.name, &b.name, q.sort_order),
                        _ => {
                            let o = a.live.cmp(&b.live);
                            if q.sort_order == SortOrder::Desc { o.reverse() } else { o }
                        }
                    };
                    ord.then_with(|| a.name.cmp(&b.name))
                });
                let (page, meta) = paginate(repos, q.offset, q.limit);
                let json_rows: Vec<Value> = page
                    .into_iter()
                    .map(|r| {
                        json!({
                            "name": r.name,
                            "path": r.path,
                            "live": r.live,
                            "ghost": r.ghost,
                            "prunable": r.prunable,
                            "locked": r.locked,
                            "linkedCount": r.linked_count,
                            "trackedFiles": r.tracked_files,
                            "indexBytes": r.index_bytes,
                            "looseObjects": r.loose_objects,
                            "packCount": r.pack_count,
                            "packBytes": r.pack_bytes,
                        })
                    })
                    .collect();
                let summary = json!({
                    "reposCount": wt.repos_count,
                    "live": wt.live,
                    "ghost": wt.ghost,
                    "prunable": wt.prunable,
                    "locked": wt.locked,
                    "linked": wt.linked,
                    "stale7d": wt.stale_7d,
                    "active24h": wt.active_24h,
                    "detached": wt.detached,
                    "looseObjects": wt.loose_objects,
                    "packBytes": wt.pack_bytes,
                });
                (json!(json_rows), meta, Some(summary))
            }
            "units" => {
                let Some(units) = self.units.list().filter(|_| local) else {
                    let (_, meta) = paginate(Vec::<Value>::new(), q.offset, q.limit);
                    return self.wrap_section(
                        q, avail, data_ts, data_at, proc_ts, fs_ts, db_ts, database,
                        json!([]), meta, Some(json!({"status": "unavailable"})),
                    );
                };
                let mut rows: Vec<&crate::units::Unit> = units
                    .iter()
                    .filter(|u| q.matches_text(&[&u.name, &u.description, &u.folder, &u.project]))
                    .collect();
                rows.sort_by(|a, b| {
                    let ord = match q.sort_by {
                        SortBy::Cpu => cmp_opt_f32(a.cpu, b.cpu, q.sort_order),
                        SortBy::Memory => cmp_opt_u64(a.memory, b.memory, q.sort_order),
                        _ => cmp_str(&a.name, &b.name, q.sort_order),
                    };
                    ord.then_with(|| a.name.cmp(&b.name))
                });
                let (page, meta) = paginate(rows, q.offset, q.limit);
                let json_rows: Vec<Value> = page
                    .into_iter()
                    .map(|u| {
                        json!({
                            "name": u.name,
                            "system": u.system,
                            "description": u.description,
                            "file": u.file.to_string_lossy(),
                            "project": u.project,
                            "folder": u.folder,
                            "gone": u.gone,
                            "state": u.state.label(),
                            "startup": u.startup,
                            "memory": u.memory,
                            "cpu": u.cpu,
                        })
                    })
                    .collect();
                (json!(json_rows), meta, None)
            }
            "scratch" => {
                let Some(listing) = self.scratch.listing().filter(|_| local) else {
                    let (_, meta) = paginate(Vec::<Value>::new(), q.offset, q.limit);
                    return self.wrap_section(
                        q, avail, data_ts, data_at, proc_ts, fs_ts, db_ts, database,
                        json!([]), meta, Some(json!({"status": "unavailable"})),
                    );
                };
                let mut rows: Vec<&crate::scratch::Entry> = listing
                    .entries
                    .iter()
                    .filter(|e| {
                        let linked_agent = e.link.as_ref().map(|l| l.agent.as_str());
                        if let Some(target) = q.agent_id.as_deref()
                            && linked_agent != Some(target)
                        {
                            return false;
                        }
                        q.matches_text(&[
                            &e.path,
                            &e.shown,
                            e.folder.as_deref().unwrap_or_default(),
                            linked_agent.unwrap_or_default(),
                        ])
                    })
                    .collect();
                rows.sort_by(|a, b| {
                    let ord = match q.sort_by {
                        SortBy::Name => cmp_str(&a.path, &b.path, q.sort_order),
                        _ => cmp_opt_u64(a.bytes, b.bytes, q.sort_order),
                    };
                    ord.then_with(|| a.path.cmp(&b.path))
                });
                let (page, meta) = paginate(rows, q.offset, q.limit);
                let json_rows: Vec<Value> =
                    page.into_iter().map(|e| self.scratch_entry_json(e)).collect();
                (json!(json_rows), meta, None)
            }
            "agent_data" => {
                let Some(listing) = self.agent_data.listing().filter(|_| local) else {
                    let (_, meta) = paginate(Vec::<Value>::new(), q.offset, q.limit);
                    return self.wrap_section(
                        q, avail, data_ts, data_at, proc_ts, fs_ts, db_ts, database,
                        json!([]), meta, Some(json!({"status": "unavailable"})),
                    );
                };
                let mut rows: Vec<&crate::agent_data::Item> = listing
                    .items
                    .iter()
                    .filter(|item| {
                        if let Some(target) = q.agent_id.as_deref()
                            && item.agent.as_deref() != Some(target)
                        {
                            return false;
                        }
                        q.matches_text(&[
                            item.provider,
                            &item.id,
                            &item.path,
                            item.folder.as_deref().unwrap_or_default(),
                        ])
                    })
                    .collect();
                rows.sort_by(|a, b| {
                    let ord = match q.sort_by {
                        SortBy::Name => cmp_str(&a.path, &b.path, q.sort_order),
                        _ => cmp_opt_u64(a.bytes, b.bytes, q.sort_order),
                    };
                    ord.then_with(|| a.path.cmp(&b.path))
                });
                let (page, meta) = paginate(rows, q.offset, q.limit);
                // Session titles and memory details are omitted to avoid exposing prompt text.
                let json_rows: Vec<Value> = page
                    .into_iter()
                    .map(|item| {
                        json!({
                            "kind": format!("{:?}", item.kind),
                            "provider": item.provider,
                            "id": item.id,
                            "path": item.path,
                            "folder": item.folder,
                            "gone": item.gone,
                            "modified": (item.modified > 0).then_some(item.modified),
                            "bytes": item.bytes,
                            "archived": item.archived,
                            "subagents": item.subagents,
                            "agentId": item.agent,
                        })
                    })
                    .collect();
                let totals: BTreeMap<&str, u64> = listing.totals.iter().copied().collect();
                let extra = json!({
                    "totalsByProvider": totals,
                    "scanFailed": listing.scan_failed,
                    "historyIssue": listing.history_issue,
                    "unavailableSessions": listing.unavailable_sessions,
                });
                (json!(json_rows), meta, Some(extra))
            }
            "suggestions" => {
                let rows = filter_sort_suggestions(all_suggestions, q);
                let (page, meta) = paginate(rows, q.offset, q.limit);
                (json!(page), meta, None)
            }
            "ports" => {
                let mut rows: Vec<Value> = Vec::new();
                for ap in attributed {
                    if !q.matches_owner(ap.agent_id.as_deref(), ap.workspace_id.as_deref()) {
                        continue;
                    }
                    for &port in &ap.info.listening_ports {
                        let port_str = port.to_string();
                        if !q.matches_text(&[
                            &port_str,
                            &ap.info.name,
                            ap.agent_id.as_deref().unwrap_or_default(),
                            ap.workspace_id.as_deref().unwrap_or_default(),
                        ]) {
                            continue;
                        }
                        let forwarded = self.port_forwards.find_forward_for_remote_port(port).map(|f| f.id);
                        rows.push(json!({
                            "port": port,
                            "pid": ap.info.pid,
                            "name": ap.info.name,
                            "agentId": ap.agent_id,
                            "workspaceId": ap.workspace_id,
                            "forwardId": forwarded,
                        }));
                    }
                }
                rows.sort_by_key(|v| (v["port"].as_u64().unwrap_or(0), v["pid"].as_u64().unwrap_or(0)));
                let (page, meta) = paginate(rows, q.offset, q.limit);
                (json!(page), meta, None)
            }
            "port_forwards" => {
                let rows: Vec<Value> = self
                    .port_forwards
                    .forwards
                    .iter()
                    .filter(|f| {
                        let label = f.label.as_deref().unwrap_or_default();
                        let lp = f.local_port.to_string();
                        let rp = f.remote_port.to_string();
                        q.matches_text(&[label, &lp, &rp])
                    })
                    .map(|f| {
                        json!({
                            "forwardId": f.id,
                            "localPort": f.local_port,
                            "remotePort": f.remote_port,
                            "label": f.label,
                            "reverse": f.direction == crate::port_forward::PortForwardDirection::Reverse,
                            "connections": f.active_connections,
                            "status": match f.status {
                                crate::port_forward::PortForwardStatus::Starting => "starting",
                                crate::port_forward::PortForwardStatus::Active => "active",
                                crate::port_forward::PortForwardStatus::Reconnecting { .. } => "reconnecting",
                                crate::port_forward::PortForwardStatus::Error(_) => "error",
                            },
                        })
                    })
                    .collect();
                let (page, meta) = paginate(rows, q.offset, q.limit);
                (json!(page), meta, None)
            }
            "gpus" => {
                let mut rows: Vec<&crate::gpu::GpuInfo> = snapshot
                    .gpus
                    .iter()
                    .filter(|g| q.matches_text(&[&g.id, &g.name, &g.driver]))
                    .collect();
                rows.sort_by(|a, b| match q.sort_by {
                    SortBy::Memory => cmp_opt_u64(a.vram_used, b.vram_used, q.sort_order),
                    SortBy::Name => cmp_str(&a.name, &b.name, q.sort_order),
                    _ => cmp_opt_f32(a.utilization, b.utilization, q.sort_order),
                });
                let (page, meta) = paginate(rows, q.offset, q.limit);
                let json_rows: Vec<Value> = page
                    .into_iter()
                    .map(|g| {
                        json!({
                            "id": g.id,
                            "name": g.name,
                            "pciSlot": g.pci_slot,
                            "driver": g.driver,
                            "bootVga": g.boot_vga,
                            "utilization": g.utilization.map(round_tenth),
                            "vramUsed": g.vram_used,
                            "vramTotal": g.vram_total,
                        })
                    })
                    .collect();
                (json!(json_rows), meta, None)
            }
            "cgroups" => {
                let mut rows: Vec<&crate::processes::WorkspaceCgroupStat> = snapshot
                    .workspace_cgroups
                    .iter()
                    .filter(|cg| {
                        q.workspace_id
                            .as_deref()
                            .is_none_or(|wid| cg.workspace_id.as_deref() == Some(wid))
                            && q.matches_text(&[
                                &cg.name,
                                cg.workspace_id.as_deref().unwrap_or_default(),
                            ])
                    })
                    .collect();
                rows.sort_by(|a, b| match q.sort_by {
                    SortBy::Name | SortBy::Workspace => cmp_str(&a.name, &b.name, q.sort_order),
                    _ => cmp_opt_u64(Some(a.memory_bytes), Some(b.memory_bytes), q.sort_order),
                });
                let (page, meta) = paginate(rows, q.offset, q.limit);
                let json_rows: Vec<Value> = page.into_iter().map(cgroup_json).collect();
                (json!(json_rows), meta, None)
            }
            _ => {
                let (_, meta) = paginate(Vec::<Value>::new(), q.offset, q.limit);
                (json!([]), meta, None)
            }
        };

        self.wrap_section(
            q, avail, data_ts, data_at, proc_ts, fs_ts, db_ts, database, items, meta, extra,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn wrap_section(
        &self,
        q: &Query,
        avail: Availability,
        data_ts: Option<i64>,
        data_at: Option<String>,
        proc_ts: Option<i64>,
        fs_ts: Option<i64>,
        db_ts: Option<i64>,
        database: Value,
        items: Value,
        meta: PageMeta,
        extra: Option<Value>,
    ) -> Value {
        let mut out = json!({
            "section": q.section,
            "local": self.sees_processes(),
            "sampledAt": data_ts,
            "dataAt": data_at,
            "timestamps": {
                "processes": proc_ts,
                "filesystem": fs_ts,
                "database": db_ts,
            },
            "sortBy": q.sort_by.as_str(),
            "sortOrder": q.sort_order.as_str(),
            "offset": meta.offset,
            "limit": meta.limit,
            "pageSize": meta.limit,
            "total": meta.total,
            "hasMore": meta.has_more,
            "nextCursor": meta.next_cursor,
            "availability": avail.to_json(),
            "items": items,
            "database": database,
        });
        if let Some(extra) = extra {
            out.as_object_mut()
                .expect("json object")
                .insert("meta".into(), extra);
        }
        out
    }

    fn scratch_entry_json(&self, e: &crate::scratch::Entry) -> Value {
        // `link.action` is omitted to avoid exposing command lines or prompt text.
        json!({
            "path": e.path,
            "shown": e.shown,
            "folder": e.folder,
            "directory": e.is_dir,
            "bytes": e.bytes,
            "born": (e.born > 0).then_some(e.born),
            "cleanable": self.cleanable(e),
            "linkedAgentId": e.link.as_ref().map(|l| &l.agent),
            "linkedSubagent": e.link.as_ref().and_then(|l| l.subagent.as_deref()),
            "linkedAt": e.link.as_ref().map(|l| l.at),
            "otherAgentCount": e.link.as_ref().map_or(0, |l| l.others.len()),
        })
    }

    fn cmp_process(
        &self,
        a: &AttributedProcess<'_>,
        b: &AttributedProcess<'_>,
        q: &Query,
        avail: Availability,
    ) -> Ordering {
        let ord = match q.sort_by {
            SortBy::Cpu => cmp_opt_f32(
                avail.cpu.then_some(a.info.cpu),
                avail.cpu.then_some(b.info.cpu),
                q.sort_order,
            ),
            SortBy::Memory => cmp_opt_u64(
                avail.memory.then_some(a.info.memory),
                avail.memory.then_some(b.info.memory),
                q.sort_order,
            ),
            SortBy::Gpu => cmp_opt_f32(
                avail.gpu.then_some(a.info.gpu),
                avail.gpu.then_some(b.info.gpu),
                q.sort_order,
            ),
            SortBy::Disk => cmp_opt_u64(
                avail.disk_io.then_some(a.info.disk.total()),
                avail.disk_io.then_some(b.info.disk.total()),
                q.sort_order,
            ),
            SortBy::Network => cmp_opt_u64(
                avail.net_io.then_some(a.info.net.total()),
                avail.net_io.then_some(b.info.net.total()),
                q.sort_order,
            ),
            SortBy::Agent => cmp_opt_str(
                a.agent_id.as_deref().or(a.archived_agent_id.as_deref()),
                b.agent_id.as_deref().or(b.archived_agent_id.as_deref()),
                q.sort_order,
            ),
            SortBy::Workspace => cmp_opt_str(
                a.workspace_id.as_deref(),
                b.workspace_id.as_deref(),
                q.sort_order,
            ),
            SortBy::Name => cmp_str(&a.info.name, &b.info.name, q.sort_order),
        };
        ord.then_with(|| a.info.pid.cmp(&b.info.pid))
    }
}

fn filter_sort_suggestions(items: Vec<Value>, q: &Query) -> Vec<Value> {
    let mut filtered: Vec<Value> = items
        .into_iter()
        .filter(|item| {
            let aid = item["owningAgentId"]
                .as_str()
                .or_else(|| item["agentId"].as_str());
            let wid = item["workspaceId"].as_str();
            if !q.matches_owner(aid, wid) {
                return false;
            }
            q.matches_text(&[
                item["title"].as_str().unwrap_or_default(),
                item["detail"].as_str().unwrap_or_default(),
                item["kind"].as_str().unwrap_or_default(),
                item["cwd"].as_str().unwrap_or_default(),
                aid.unwrap_or_default(),
                wid.unwrap_or_default(),
            ])
        })
        .collect();
    if !matches!(q.sort_by, SortBy::Cpu) || q.sort_order == SortOrder::Asc {
        filtered.sort_by(|a, b| {
            let ord = match q.sort_by {
                SortBy::Memory => cmp_opt_u64(a["memory"].as_u64(), b["memory"].as_u64(), q.sort_order),
                SortBy::Cpu => cmp_opt_f32(
                    a["cpu"].as_f64().map(|v| v as f32),
                    b["cpu"].as_f64().map(|v| v as f32),
                    q.sort_order,
                ),
                SortBy::Name => cmp_str(
                    a["title"].as_str().unwrap_or_default(),
                    b["title"].as_str().unwrap_or_default(),
                    q.sort_order,
                ),
                SortBy::Agent => cmp_opt_str(
                    a["owningAgentId"].as_str().or_else(|| a["agentId"].as_str()),
                    b["owningAgentId"].as_str().or_else(|| b["agentId"].as_str()),
                    q.sort_order,
                ),
                SortBy::Workspace => {
                    cmp_opt_str(a["workspaceId"].as_str(), b["workspaceId"].as_str(), q.sort_order)
                }
                _ => cmp_opt_u64(a["impact"].as_u64(), b["impact"].as_u64(), q.sort_order),
            };
            ord.then_with(|| {
                a["key"]
                    .as_str()
                    .unwrap_or_default()
                    .cmp(b["key"].as_str().unwrap_or_default())
            })
        });
    }
    filtered
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::processes::{DiskSpace, ProcessSnapshot};
    use crate::protocol::{AgentSnapshot, ServerInfo, WorkspaceDescriptor};
    use crate::state::AgentEntry;
    use crate::theme::ThemeKind;

    fn test_state() -> AppState {
        let text = fastframe_text::detect();
        let mut state = AppState::new(
            "ws://127.0.0.1:1/ws".into(),
            None,
            ThemeKind::HexuDark,
            text,
            None,
            AppConfig::default(),
        );
        state.connection = ConnectionState::Connected(ServerInfo {
            hostname: state.processes.hostname().to_owned(),
            ..Default::default()
        });
        state
    }

    #[test]
    fn history_is_read_only_and_reports_missing_data_before_the_first_sample() {
        let mut state = test_state();
        let ctx = egui::Context::default();
        let data = state.manager_resources(&ctx, "history", &json!({"windowSec":30,"limit":2})).unwrap();
        assert_eq!(data["scope"], "hexu_ui_host");
        assert_eq!(data["sampleCount"], 0);
        assert_eq!(data["windowSec"], 30);
        assert_eq!(data["availability"]["cpu"], "unavailable");
        assert!(data["dataAt"].is_null());
        assert!(!state.manager.resources.sampling());
        assert!(state.manager_resources(&ctx, "history", &json!({"windowSec":901})).is_err());
        assert!(state.manager_resources(&ctx, "history", &json!({"since":-1})).is_err());
    }

    fn proc_entry(
        pid: u32,
        parent: u32,
        started: u64,
        started_at: i64,
        name: &str,
        owner: Owner,
        cpu: f32,
        memory: u64,
    ) -> ProcessInfo {
        ProcessInfo {
            pid,
            parent,
            started,
            started_at,
            name: name.into(),
            args: "secret-flag --token=TOP_SECRET prompt text".into(),
            owner,
            cpu,
            memory,
            disk: DiskUse::default(),
            net: NetUse::default(),
            gpu: 0.0,
            vram: 0,
            live_cwd: Some("/work/project".into()),
            listening_ports: Vec::new(),
            active_connections: Vec::new(),
            open_scratch_paths: Vec::new(),
            threads: 2,
            open_fds: 10,
        }
    }

    #[test]
    fn summary_is_concise_has_timestamps_and_marks_unavailable_metrics_null() {
        let mut state = test_state();
        state.processes.apply_remote(ProcessSnapshot {
            cores: 8,
            total_memory: 16 * 1024 * 1024 * 1024,
            space: Some(DiskSpace { total: 1000, free: 400 }),
            has_net_io: false,
            has_disk_io: Some(false),
            processes: vec![
                proc_entry(
                    100, 1, 50, 1_700_000_000, "worker",
                    Owner::Agent { id: "a1".into(), cwd: Some("/work".into()), workspace: Some("w1".into()) },
                    25.0, 200,
                ),
            ],
            ..ProcessSnapshot::default()
        });
        let q = Query::parse("summary", &json!({})).unwrap();
        let data = state.resource_read("summary", &q, json!({}));

        assert_eq!(data["section"], "overview");
        assert!(data["sampledAt"].as_i64().is_some());
        assert!(data["dataAt"].as_str().is_some());
        assert_eq!(data["availability"]["gpu"], "unavailable");
        assert_eq!(data["availability"]["vram"], "unavailable");
        assert_eq!(data["availability"]["network"], "unavailable");
        assert_eq!(data["availability"]["disk"], "unavailable");
        assert_eq!(data["availability"]["database"], "unavailable");
        assert!(data["gpu"].is_null());
        assert!(data["vram"].is_null());
        assert!(data["network"].is_null());
        assert!(data["diskActivity"].is_null());
        assert!(data["database"].is_null());
        assert!(data.get("processes").is_none());
        assert!(data.get("scratch").is_none());
        assert!(!data.to_string().contains("TOP_SECRET"));
        assert!(!data.to_string().contains("prompt text"));
    }

    #[test]
    fn agent_and_workspace_rollups_include_descendants_without_double_counting() {
        let mut state = test_state();
        state.workspaces.insert(
            "w1".into(),
            WorkspaceDescriptor { id: "w1".into(), name: "Alpha".into(), ..Default::default() },
        );
        state.agents.insert(
            "a1".into(),
            AgentEntry::from_snapshot(
                AgentSnapshot {
                    id: "a1".into(),
                    workspace_id: Some("w1".into()),
                    title: Some("Builder".into()),
                    cwd: "/work/a1".into(),
                    ..Default::default()
                },
                None,
            ),
        );
        state.processes.apply_remote(ProcessSnapshot {
            cores: 8,
            total_memory: 16_000_000,
            has_net_io: true,
            has_disk_io: Some(true),
            processes: vec![
                proc_entry(
                    10, 1, 1, 100, "parent",
                    Owner::Agent { id: "a1".into(), cwd: Some("/work/a1".into()), workspace: Some("w1".into()) },
                    10.0, 100,
                ),
                // Child owned by same agent
                proc_entry(
                    11, 10, 2, 101, "child",
                    Owner::Agent { id: "a1".into(), cwd: Some("/work/a1".into()), workspace: Some("w1".into()) },
                    20.0, 200,
                ),
                // Grandchild without active agent owner inherits active ancestor a1
                proc_entry(
                    12, 11, 3, 102, "grandchild",
                    Owner::Agent { id: "stale".into(), cwd: Some("/work/a1".into()), workspace: Some("w1".into()) },
                    30.0, 300,
                ),
                // Terminal in same workspace
                proc_entry(
                    20, 1, 4, 103, "bash",
                    Owner::Terminal { workspace: Some("w1".into()) },
                    5.0, 50,
                ),
            ],
            ..ProcessSnapshot::default()
        });

        let qa = Query::parse("inspect", &json!({"section": "agents"})).unwrap();
        let agents = state.resource_read("inspect", &qa, json!({}));
        let items = agents["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["agentId"], "a1");
        assert_eq!(items[0]["processCount"], 3);
        assert_eq!(items[0]["rootProcessCount"], 1);
        assert_eq!(items[0]["descendantProcessCount"], 2);
        assert_eq!(items[0]["cpu"], 60.0);
        assert_eq!(items[0]["memory"], 600);

        let qw = Query::parse("inspect", &json!({"section": "workspaces"})).unwrap();
        let ws = state.resource_read("inspect", &qw, json!({}));
        let w_items = ws["items"].as_array().unwrap();
        assert_eq!(w_items.len(), 1);
        assert_eq!(w_items[0]["workspaceId"], "w1");
        assert_eq!(w_items[0]["processCount"], 4);
        assert_eq!(w_items[0]["cpu"], 65.0);
        assert_eq!(w_items[0]["memory"], 650);
    }

    #[test]
    fn filter_sort_and_pagination_work_across_processes() {
        let mut state = test_state();
        state.processes.apply_remote(ProcessSnapshot {
            cores: 4,
            total_memory: 1000,
            has_net_io: false,
            has_disk_io: Some(false),
            processes: vec![
                proc_entry(10, 1, 1, 100, "zeta", Owner::Agent { id: "a1".into(), cwd: None, workspace: Some("w1".into()) }, 10.0, 900),
                proc_entry(11, 1, 2, 100, "alpha", Owner::Agent { id: "a1".into(), cwd: None, workspace: Some("w1".into()) }, 50.0, 100),
                proc_entry(12, 1, 3, 100, "mid", Owner::Agent { id: "a2".into(), cwd: None, workspace: Some("w2".into()) }, 30.0, 500),
            ],
            ..ProcessSnapshot::default()
        });

        let q = Query::parse("inspect", &json!({"section": "processes", "sortBy": "memory", "sortOrder": "desc", "limit": 2, "offset": 0})).unwrap();
        let page1 = state.resource_read("inspect", &q, json!({}));
        assert_eq!(page1["total"], 3);
        assert_eq!(page1["hasMore"], true);
        assert_eq!(page1["nextCursor"], "2");
        assert_eq!(page1["items"][0]["name"], "zeta");
        assert_eq!(page1["items"][1]["name"], "mid");

        let q2 = Query::parse("inspect", &json!({"section": "processes", "sortBy": "memory", "sortOrder": "desc", "limit": 2, "cursor": "2"})).unwrap();
        let page2 = state.resource_read("inspect", &q2, json!({}));
        assert_eq!(page2["hasMore"], false);
        assert!(page2["nextCursor"].is_null());
        assert_eq!(page2["items"][0]["name"], "alpha");

        let q3 = Query::parse("inspect", &json!({"section": "processes", "workspaceId": "w2"})).unwrap();
        let filtered = state.resource_read("inspect", &q3, json!({}));
        assert_eq!(filtered["total"], 1);
        assert_eq!(filtered["items"][0]["name"], "mid");
    }

    #[test]
    fn leftover_process_suggestion_includes_actionable_metadata() {
        let mut state = test_state();
        state.processes.apply_remote(ProcessSnapshot {
            cores: 8,
            total_memory: 16 * 1024 * 1024 * 1024,
            processes: vec![proc_entry(
                4242,
                1,
                987654,
                1_700_000_123,
                "python3.12",
                Owner::Agent {
                    id: "old-agent-7".into(),
                    cwd: Some("/home/user/demo-repo".into()),
                    workspace: Some("wks_old".into()),
                },
                150.0,
                512 * 1024 * 1024,
            )],
            ..ProcessSnapshot::default()
        });

        let q = Query::parse("inspect", &json!({"section": "suggestions"})).unwrap();
        let res = state.resource_read("inspect", &q, json!({}));
        let item = res["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["kind"] == "leftover_process")
            .expect("leftover process suggestion");

        assert_eq!(item["title"], "Leftover process: python3.12");
        assert_eq!(item["pid"], 4242);
        assert_eq!(item["started"], "987654");
        assert_eq!(item["startTime"], 1_700_000_123);
        assert!(item["startedAt"].as_str().is_some());
        assert_eq!(item["cwd"], "/work/project");
        assert!(item["owningAgentId"].is_null());
        assert_eq!(item["owningArchivedAgent"]["id"], "old-agent-7");
        assert_eq!(item["owningArchivedAgent"]["label"], "Agent in demo-repo");
        assert_eq!(item["workspaceId"], "wks_old");
        assert_eq!(item["actionable"], true);
        assert!(!res.to_string().contains("TOP_SECRET"));
    }

    #[test]
    fn rejects_unknown_section_and_sort_parameters() {
        assert!(Query::parse("inspect", &json!({"section": "bogus"})).is_err());
        assert!(Query::parse("inspect", &json!({"sortBy": "bogus"})).is_err());
        assert!(Query::parse("inspect", &json!({"sortOrder": "sideways"})).is_err());
        assert!(Query::parse("inspect", &json!({"cursor": "abc"})).is_err());
    }

    #[test]
    fn exposes_gpu_disk_network_when_available_and_omits_sensitive_section_fields() {
        let mut state = test_state();
        let mut p1 = proc_entry(
            50, 1, 10, 1_700_000_010, "trainer",
            Owner::Agent { id: "a1".into(), cwd: Some("/repo".into()), workspace: Some("w1".into()) },
            40.0, 4096,
        );
        p1.disk = DiskUse { read: 100, written: 250 };
        p1.net = NetUse { rx: 500, tx: 1000 };
        p1.gpu = 65.0;
        p1.vram = 2_000_000;
        p1.listening_ports = vec![3000];
        let mut p2 = proc_entry(
            51, 1, 11, 1_700_000_011, "server",
            Owner::Agent { id: "a2".into(), cwd: Some("/repo2".into()), workspace: Some("w2".into()) },
            10.0, 1024,
        );
        p2.disk = DiskUse { read: 10, written: 20 };
        p2.net = NetUse { rx: 50, tx: 100 };
        p2.gpu = 5.0;
        p2.vram = 100_000;
        state.processes.apply_remote(ProcessSnapshot {
            cores: 8,
            total_memory: 16_000_000,
            has_net_io: true,
            has_disk_io: Some(true),
            gpus: vec![crate::gpu::GpuInfo {
                id: "gpu0".into(),
                name: "TestGPU".into(),
                pci_slot: Some("0000:01:00.0".into()),
                driver: "nvidia".into(),
                boot_vga: true,
                utilization: Some(70.0),
                vram_used: Some(2_100_000),
                vram_total: Some(8_000_000),
            }],
            processes: vec![p2, p1],
            workspace_cgroups: vec![crate::processes::WorkspaceCgroupStat {
                name: "ws-w1".into(),
                workspace_id: Some("w1".into()),
                memory_bytes: 4096,
                memory_max_bytes: Some(8192),
                swap_bytes: 0,
                pids_current: 1,
                pids_max: Some(128),
                cpu_usage_usec: 900,
                oom_kills: 0,
            }],
            ..ProcessSnapshot::default()
        });

        let summary = state.resource_read(
            "summary",
            &Query::parse("summary", &json!({})).unwrap(),
            json!({"groups":[{"name":"Cache"}],"totalBytes":100,"freeBytes":10,"loading":false,"sampledAt":1_700_000_020}),
        );
        assert_eq!(summary["availability"]["gpu"], "available");
        assert_eq!(summary["availability"]["vram"], "available");
        assert_eq!(summary["availability"]["disk"], "available");
        assert_eq!(summary["availability"]["network"], "available");
        assert_eq!(summary["availability"]["database"], "available");
        assert_eq!(summary["gpu"], 70.0);
        assert_eq!(summary["vram"]["used"], 2_100_000);
        assert_eq!(summary["diskActivity"]["total"], 380);
        assert_eq!(summary["network"]["total"], 1650);

        for sort_by in ["gpu", "disk", "network", "agent", "workspace", "name"] {
            let q = Query::parse("inspect", &json!({"section": "processes", "sortBy": sort_by})).unwrap();
            let res = state.resource_read("inspect", &q, json!({}));
            assert_eq!(res["total"], 2, "sortBy={sort_by}");
            if matches!(sort_by, "gpu" | "disk" | "network") {
                assert_eq!(res["items"][0]["name"], "trainer", "sortBy={sort_by}");
            }
        }

        let ports = state.resource_read("inspect", &Query::parse("inspect", &json!({"section": "ports"})).unwrap(), json!({}));
        assert_eq!(ports["items"][0]["port"], 3000);
        let gpus = state.resource_read("inspect", &Query::parse("inspect", &json!({"section": "gpus"})).unwrap(), json!({}));
        assert_eq!(gpus["items"][0]["name"], "TestGPU");
        let cgroups = state.resource_read("inspect", &Query::parse("inspect", &json!({"section": "cgroups"})).unwrap(), json!({}));
        assert_eq!(cgroups["items"][0]["workspaceId"], "w1");

        // Verify scratch link.action, agent_data title/detail, and mount options are omitted.
        let mut entry = crate::scratch::unlinked("/repo/.scratch/out.log", 100, None);
        entry.born = 5;
        state.scratch.set(crate::scratch::Listing { entries: vec![entry], ..Default::default() }, &[]);
        let scratch = state.resource_read("inspect", &Query::parse("inspect", &json!({"section": "scratch"})).unwrap(), json!({}));
        assert_eq!(scratch["items"][0]["path"], "/repo/.scratch/out.log");
        assert!(scratch["items"][0].get("action").is_none());

        let mut item = crate::agent_data::item(crate::agent_data::Kind::Session, "codex", "s1", Some("/repo"), 1024);
        item.title = "SECRET_PROMPT_TITLE".into();
        item.detail = "SECRET_MEMORY_DETAIL".into();
        state.agent_data.set(vec![item], &crate::agent_data::Known::default());
        let data = state.resource_read("inspect", &Query::parse("inspect", &json!({"section": "agent_data"})).unwrap(), json!({}));
        assert!(!data.to_string().contains("SECRET_PROMPT_TITLE"));
        assert!(!data.to_string().contains("SECRET_MEMORY_DETAIL"));

        state.fs_stats.snapshot.filesystems = vec![crate::fs_stats::MountedFs {
            id: "/".into(),
            mount_point: "/".into(),
            extra_mounts: Vec::new(),
            fstype: "cifs".into(),
            source: "//host/share".into(),
            options: vec!["password=MOUNT_SECRET".into()],
            read_only: false,
            space: None,
            device_rate: None,
            health: crate::fs_stats::FsHealth::ok("Healthy", ""),
            detail: crate::fs_stats::FsDetail::Generic,
        }];
        let fs = state.resource_read("inspect", &Query::parse("inspect", &json!({"section": "filesystems"})).unwrap(), json!({}));
        assert!(!fs.to_string().contains("MOUNT_SECRET"));
    }
}
