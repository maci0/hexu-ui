#[cfg(test)]
mod tests;

use super::{ActiveView, AppState, ConnectionState, ExplorerTab, OnAgents};
use crate::client::UiCommand;
use crate::connection::Connection;
use crate::cpu_limit::CpuLimit;
use crate::display::plural;
use crate::fs_stats::SampleMode;
use crate::processes::Owner;
use crate::toast::Toast;
use crate::ui::processes::ProcessView;
use std::collections::{HashMap, VecDeque};
use crate::time::{Duration, Instant};

/// Percent of one core from which an agent counts as busy.
const BUSY_CPU: f32 = 20.0;

pub(super) const STANDARD_RESOURCES: &str = "Remote resource monitoring requires hexu.";

#[derive(Clone, Debug, Default)]
pub struct RemoteResourcesState {
    pub hostname: Option<String>,
    pub(super) server_id: String,
    pub(super) backend_id: Option<String>,
    // Keep each source's latest timestamp even when a different backend fills the graph.
    pub(super) last_sampled: HashMap<String, i64>,
    // Only servers without timestamps need the bounded request ID fallback.
    pub(super) recent_requests: VecDeque<(String, String)>,
    pub in_flight: bool,
    pub last_requested: Option<Instant>,
    pub unsupported: Option<String>,
    pub received_any: bool,
    /// Whether the last request asked for the filesystems too.
    pub asked_fs: bool,
    pub received_fs: bool,
}

/// Parses a `resources.snapshot.response` daemon payload into `ProcessSnapshot` + `FsSnapshot`.
pub(super) fn parse_remote_resources_payload(
    v: &serde_json::Value,
) -> Option<(crate::processes::ProcessSnapshot, crate::fs_stats::FsSnapshot)> {
    use crate::fs_stats::{
        FsDetail, FsSnapshot, FsSpace, InotifyStats, KernelMem, KernelStorage, MountedFs,
        NetIfaceRate, NetStats, NvmeHealth, PsiIo, SwapZramStats, VfsStats, classify_fs_health,
        compute_overall_health,
    };
    use crate::gpu::GpuInfo;
    use crate::processes::{DiskSpace, DiskUse, NetUse, Owner, ProcessInfo, ProcessSnapshot};

    let cores = v.get("cores").and_then(serde_json::Value::as_u64)? as usize;
    if cores == 0 {
        return None;
    }
    let total_memory = v.get("totalMemory").and_then(serde_json::Value::as_u64).unwrap_or(0);
    let space = match (
        v.get("diskTotal").and_then(serde_json::Value::as_u64),
        v.get("diskFree").and_then(serde_json::Value::as_u64),
    ) {
        (Some(total), Some(free)) if total > 0 => Some(DiskSpace { total, free }),
        _ => None,
    };
    let inotify_instances = v.get("inotifyInstances").and_then(serde_json::Value::as_u64).unwrap_or(0);
    let inotify_watches = v.get("inotifyWatches").and_then(serde_json::Value::as_u64).unwrap_or(0);

    let mut processes = Vec::new();
    let mut has_net_io = false;
    let mut has_disk_io = false;
    if let Some(arr) = v.get("processes").and_then(serde_json::Value::as_array) {
        for item in arr {
            let pid = item.get("pid").and_then(serde_json::Value::as_u64)
                .and_then(|pid| u32::try_from(pid).ok()).unwrap_or(0);
            if pid == 0 {
                continue;
            }
            let parent = item.get("parent").and_then(serde_json::Value::as_u64).unwrap_or(0) as u32;
            let started = item.get("started").and_then(serde_json::Value::as_u64).unwrap_or(0);
            let name = item
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_owned();
            let args = item
                .get("args")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_owned();
            let owner_kind = item
                .get("ownerKind")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("paseo");
            let owner = match owner_kind {
                "agent" => Owner::Agent {
                    id: item
                        .get("ownerId")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    cwd: item
                        .get("ownerCwd")
                        .and_then(serde_json::Value::as_str)
                        .map(ToOwned::to_owned),
                    workspace: item
                        .get("ownerWorkspace")
                        .and_then(serde_json::Value::as_str)
                        .map(ToOwned::to_owned),
                },
                "terminal" => Owner::Terminal {
                    workspace: item
                        .get("ownerWorkspace")
                        .and_then(serde_json::Value::as_str)
                        .map(ToOwned::to_owned),
                },
                "script" => Owner::Script {
                    workspace: item
                        .get("ownerWorkspace")
                        .and_then(serde_json::Value::as_str)
                        .map(ToOwned::to_owned),
                    name: item
                        .get("ownerName")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("script")
                        .to_owned(),
                },
                _ => Owner::Paseo,
            };
            let cpu = item.get("cpu").and_then(serde_json::Value::as_f64).unwrap_or(0.0) as f32;
            let memory = item.get("memory").and_then(serde_json::Value::as_u64).unwrap_or(0);
            let disk_read = item.get("diskRead").and_then(serde_json::Value::as_u64);
            let disk_write = item.get("diskWrite").and_then(serde_json::Value::as_u64);
            has_disk_io |= disk_read.is_some() || disk_write.is_some();
            let net_rx = item.get("netRx").and_then(serde_json::Value::as_u64);
            let net_tx = item.get("netTx").and_then(serde_json::Value::as_u64);
            has_net_io |= net_rx.is_some() || net_tx.is_some();
            let gpu = item.get("gpu").and_then(serde_json::Value::as_f64).unwrap_or(0.0) as f32;
            let vram = item.get("vram").and_then(serde_json::Value::as_u64).unwrap_or(0);
            let threads = item
                .get("threads")
                .and_then(serde_json::Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(0);
            let open_fds = item
                .get("openFds")
                .and_then(serde_json::Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(0);
            let started_at = item
                .get("startUnixSecs")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0);
            let listening_ports = item
                .get("listeningPorts")
                .and_then(serde_json::Value::as_array)
                .map(|ports| {
                    ports
                        .iter()
                        .filter_map(serde_json::Value::as_u64)
                        .filter_map(|p| u16::try_from(p).ok())
                        .collect()
                })
                .unwrap_or_default();
            processes.push(ProcessInfo {
                live_cwd: None,
                pid,
                parent,
                started,
                started_at,
                name,
                args,
                owner,
                cpu,
                memory,
                disk: DiskUse {
                    read: disk_read.unwrap_or(0),
                    written: disk_write.unwrap_or(0),
                },
                net: NetUse {
                    rx: net_rx.unwrap_or(0),
                    tx: net_tx.unwrap_or(0),
                },
                gpu,
                vram,
                listening_ports,
                active_connections: Vec::new(),
                open_scratch_paths: Vec::new(),
                threads,
                open_fds,
            });
        }
    }

    let gpus: Vec<GpuInfo> = v
        .get("gpus")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .enumerate()
                .map(|(i, g)| GpuInfo {
                    id: g
                        .get("id")
                        .and_then(serde_json::Value::as_str)
                        .map_or_else(|| format!("gpu{i}"), ToOwned::to_owned),
                    name: g
                        .get("name")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("GPU")
                        .to_owned(),
                    pci_slot: g
                        .get("pciSlot")
                        .and_then(serde_json::Value::as_str)
                        .map(ToOwned::to_owned),
                    driver: g
                        .get("driver")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    boot_vga: i == 0,
                    utilization: g
                        .get("utilization")
                        .and_then(serde_json::Value::as_f64)
                        .map(|x| x as f32),
                    vram_used: g.get("vramUsed").and_then(serde_json::Value::as_u64),
                    vram_total: g.get("vramTotal").and_then(serde_json::Value::as_u64),
                })
                .collect()
        })
        .unwrap_or_default();
    let has_net_io =
        has_net_io || v.get("hasNetIo").and_then(serde_json::Value::as_bool).unwrap_or(false);

    let parse_psi = |key: &str| -> Option<PsiIo> {
        let obj = v.get(key)?.as_object()?;
        Some(PsiIo {
            some_avg10: obj.get("someAvg10").and_then(serde_json::Value::as_f64).unwrap_or(0.0) as f32,
            some_avg60: obj.get("someAvg60").and_then(serde_json::Value::as_f64).unwrap_or(0.0) as f32,
            some_avg300: obj.get("someAvg300").and_then(serde_json::Value::as_f64).unwrap_or(0.0) as f32,
            full_avg10: obj.get("fullAvg10").and_then(serde_json::Value::as_f64).unwrap_or(0.0) as f32,
            full_avg60: obj.get("fullAvg60").and_then(serde_json::Value::as_f64).unwrap_or(0.0) as f32,
            full_avg300: obj.get("fullAvg300").and_then(serde_json::Value::as_f64).unwrap_or(0.0) as f32,
        })
    };

    let swap_total = v.get("swapTotal").and_then(serde_json::Value::as_u64).unwrap_or(0);
    let swap_used = v.get("swapUsed").and_then(serde_json::Value::as_u64).unwrap_or(0);
    let zram_orig = v.get("zramOrigBytes").and_then(serde_json::Value::as_u64).unwrap_or(0);
    let zram_compr = v.get("zramComprBytes").and_then(serde_json::Value::as_u64).unwrap_or(0);
    let oom_delta = v.get("oomKillsDelta").and_then(serde_json::Value::as_u64).unwrap_or(0);

    let nvme: Vec<NvmeHealth> = v
        .get("nvme")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|n| NvmeHealth {
                    ctrl: n.get("device").and_then(serde_json::Value::as_str).unwrap_or("").to_owned(),
                    model: n.get("model").and_then(serde_json::Value::as_str).unwrap_or("").to_owned(),
                    temp_c: n.get("tempC").and_then(serde_json::Value::as_f64).map(|x| x.round() as i32),
                    temp_warn_c: n.get("warnC").and_then(serde_json::Value::as_f64).map(|x| x.round() as i32),
                    temp_crit_c: n.get("critC").and_then(serde_json::Value::as_f64).map(|x| x.round() as i32),
                    temp_alarm: false,
                    link_speed: n.get("linkSpeed").and_then(serde_json::Value::as_str).unwrap_or("").to_owned(),
                    link_width: n.get("linkWidth").and_then(serde_json::Value::as_str).unwrap_or("").to_owned(),
                })
                .collect()
        })
        .unwrap_or_default();

    let net_ifaces: Vec<NetIfaceRate> = v
        .get("netIfaces")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|i| NetIfaceRate {
                    name: i.get("name").and_then(serde_json::Value::as_str).unwrap_or("").to_owned(),
                    rx_bps: i.get("rxBps").and_then(serde_json::Value::as_u64).unwrap_or(0),
                    tx_bps: i.get("txBps").and_then(serde_json::Value::as_u64).unwrap_or(0),
                    rx_errs: 0,
                    tx_errs: 0,
                })
                .collect()
        })
        .unwrap_or_default();

    let mut filesystems = Vec::new();
    if let Some(arr) = v.get("mounts").and_then(serde_json::Value::as_array) {
        for m in arr {
            let mount_point = m
                .get("mountPoint")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_owned();
            if mount_point.is_empty() {
                continue;
            }
            let fstype = m.get("fstype").and_then(serde_json::Value::as_str).unwrap_or("").to_owned();
            let source = m.get("source").and_then(serde_json::Value::as_str).unwrap_or("").to_owned();
            let read_only = m.get("readOnly").and_then(serde_json::Value::as_bool).unwrap_or(false);
            let total_bytes = m.get("totalBytes").and_then(serde_json::Value::as_u64).unwrap_or(0);
            let avail_bytes = m.get("availBytes").and_then(serde_json::Value::as_u64).unwrap_or(0);
            let used_bytes = m.get("usedBytes").and_then(serde_json::Value::as_u64).unwrap_or(0);
            let total_inodes = m.get("filesTotal").and_then(serde_json::Value::as_u64).unwrap_or(0);
            let free_inodes = m.get("filesFree").and_then(serde_json::Value::as_u64).unwrap_or(0);
            let sp = FsSpace {
                total_bytes,
                used_bytes,
                avail_bytes,
                total_inodes,
                used_inodes: total_inodes.saturating_sub(free_inodes),
            };
            let space = (total_bytes > 0).then_some(sp);
            let health = classify_fs_health(&FsDetail::Generic, space.as_ref(), None);
            filesystems.push(MountedFs {
                id: format!("remote:{mount_point}"),
                mount_point,
                extra_mounts: Vec::new(),
                fstype,
                source,
                options: Vec::new(),
                read_only,
                space,
                device_rate: None,
                health,
                detail: FsDetail::Generic,
            });
        }
    }

    let sampled_secs = v
        .get("sampledAtMs")
        .and_then(serde_json::Value::as_i64)
        .map(|ms| ms / 1000)
        .unwrap_or_else(|| jiff::Timestamp::now().as_second());

    let kernel = KernelStorage {
        psi_io: parse_psi("psiIo"),
        psi_cpu: parse_psi("psiCpu"),
        psi_mem: parse_psi("psiMem"),
        mem: KernelMem {
            dirty_bytes: v.get("dirtyBytes").and_then(serde_json::Value::as_u64).unwrap_or(0),
            writeback_bytes: v.get("writebackBytes").and_then(serde_json::Value::as_u64).unwrap_or(0),
            slab_reclaimable_bytes: 0,
            slab_unreclaimable_bytes: 0,
            swap_total_bytes: swap_total,
            swap_used_bytes: swap_used,
        },
        swap: SwapZramStats {
            swap_total_bytes: swap_total,
            swap_used_bytes: swap_used,
            swap_in_bps: 0,
            swap_out_bps: 0,
            oom_kills: 0,
            oom_kills_delta: oom_delta,
            zram_orig_bytes: zram_orig,
            zram_compr_bytes: zram_compr,
            zram_mem_used_bytes: zram_compr,
        },
        vfs: VfsStats {
            dentries: 0,
            dentries_unused: 0,
            inodes: 0,
            inodes_unused: 0,
            open_files: 0,
            max_files: 0,
            inotify: InotifyStats {
                max_user_watches: v.get("inotifyMaxWatches").and_then(serde_json::Value::as_u64).unwrap_or(0),
                max_user_instances: v.get("inotifyMaxInstances").and_then(serde_json::Value::as_u64).unwrap_or(0),
                tracked_instances: inotify_instances,
                tracked_watches: inotify_watches,
            },
        },
        net: NetStats {
            rx_bps: v.get("netTotalRxBps").and_then(serde_json::Value::as_u64).unwrap_or(0),
            tx_bps: v.get("netTotalTxBps").and_then(serde_json::Value::as_u64).unwrap_or(0),
            ifaces: net_ifaces,
        },
        nvme,
        devices: Vec::new(),
    };
    let overall_health = compute_overall_health(
        &filesystems,
        kernel.psi_io.as_ref(),
        kernel.psi_mem.as_ref(),
        &kernel.nvme,
        &kernel.swap,
    );

    let workspace_cgroups: Vec<crate::processes::WorkspaceCgroupStat> = v
        .get("workspaceCgroups")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|cg| {
                    let name = cg.get("name")?.as_str()?.to_owned();
                    Some(crate::processes::WorkspaceCgroupStat {
                        name,
                        workspace_id: cg
                            .get("workspaceId")
                            .and_then(serde_json::Value::as_str)
                            .map(ToOwned::to_owned),
                        memory_bytes: cg
                            .get("memoryBytes")
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or(0),
                        memory_max_bytes: cg
                            .get("memoryMaxBytes")
                            .and_then(serde_json::Value::as_u64),
                        swap_bytes: cg
                            .get("swapBytes")
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or(0),
                        pids_current: cg
                            .get("pidsCurrent")
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or(0),
                        pids_max: cg.get("pidsMax").and_then(serde_json::Value::as_u64),
                        cpu_usage_usec: cg
                            .get("cpuUsageUsec")
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or(0),
                        oom_kills: cg
                            .get("oomKills")
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or(0),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let has_disk_io = (!processes.is_empty()).then_some(has_disk_io);
    Some((
        ProcessSnapshot {
            processes,
            cores,
            total_memory,
            space,
            gpus,
            has_net_io,
            has_disk_io,
            inotify_instances,
            inotify_watches,
            cpu_limits: Vec::new(),
            workspace_cgroups,
        },
        FsSnapshot {
            filesystems,
            kernel,
            overall_health,
            worktrees: None,
            sampled_secs,
        },
    ))
}

impl AppState {
    pub(super) fn clear_resource_samples(&mut self) {
        self.processes.clear();
        self.fs_stats.clear();
        self.busy_agents.clear();
        self.busy_workspaces.clear();
        self.busy_total = 0.0;
    }

    /// A window shows one connected server and one active backend at a time.
    /// Scope the entire snapshot and its history to that pair, so native owner
    /// IDs stay usable for sidebar lookups without becoming global identifiers.
    pub(super) fn apply_remote_resources(&mut self, payload: &serde_json::Value) {
        if self.sees_processes() {
            return;
        }
        let text = |key: &str| payload.get(key)?.as_str().map(str::trim).filter(|s| !s.is_empty());
        let remote = &mut self.remote_resources;
        if let (Some(expected), Some(actual)) = (remote.hostname.as_deref(), text("hostname"))
            && !expected.is_empty() && !expected.eq_ignore_ascii_case(actual)
        {
            return;
        }
        remote.in_flight = false;
        // The RPC envelope supplies the backend, never a process environment.
        // Older servers only speak the Paseo protocol and omit backendId.
        let backend = text("backendId").unwrap_or("paseo");
        let sampled_at = payload.get("sampledAtMs").and_then(serde_json::Value::as_i64);
        if let Some(now) = sampled_at {
            if remote.last_sampled.get(backend).is_some_and(|&last| now <= last) {
                return;
            }
        } else if let Some(id) = text("requestId")
            && remote.recent_requests.iter().any(|(source, prev)| source == backend && prev == id)
        {
            return;
        }
        let Some((proc_snap, mut fs_snap)) = parse_remote_resources_payload(payload) else {
            return;
        };
        if let Some(now) = sampled_at {
            remote.last_sampled.insert(backend.to_owned(), now);
        } else if let Some(id) = text("requestId") {
            if remote.recent_requests.len() == crate::processes::PERF_HISTORY_LEN {
                remote.recent_requests.pop_front();
            }
            remote.recent_requests.push_back((backend.to_owned(), id.to_owned()));
        }
        if remote.backend_id.as_deref() != Some(backend) {
            self.clear_resource_samples();
            self.remote_resources.backend_id = Some(backend.to_owned());
            self.remote_resources.received_fs = false;
        }
        let remote = &mut self.remote_resources;
        remote.unsupported = None;
        remote.received_any = true;
        if remote.asked_fs {
            remote.received_fs = true;
        } else if remote.received_fs {
            // A process-only request carries no filesystem inventory.
            let known = &self.fs_stats.snapshot;
            fs_snap.filesystems.clone_from(&known.filesystems);
            fs_snap.kernel.nvme.clone_from(&known.kernel.nvme);
            fs_snap.overall_health = known.overall_health.clone();
        }
        self.processes.apply_remote(proc_snap);
        self.fs_stats.apply_remote(fs_snap);
        self.refresh_busy_agents();
    }

    pub(crate) fn resource_qos_available(&self) -> bool {
        self.config.experimental_resource_qos && self.sees_processes() && !crate::host::is_flatpak()
            && cfg!(any(target_os = "linux", target_os = "macos", windows))
    }

    pub(crate) fn stop_resource_qos(&mut self, ctx: &egui::Context, reason: &'static str) {
        if self.processes.qos_key.take().is_some() {
            self.processes.stop_qos(reason, ctx);
        }
    }

    pub(crate) fn sync_resource_qos(&mut self, ctx: &egui::Context) {
        if self.processes.poll_qos() {
            self.changes.everything();
        }
        if !self.config.experimental_resource_qos {
            self.config.auto_optimize = false;
        }
        if !self.config.auto_optimize || !self.resource_qos_available()
            || !matches!(self.connection, ConnectionState::Connected(_)) {
            let reason = if !self.config.auto_optimize {
                "Auto-optimize turned off"
            } else if !matches!(self.connection, ConnectionState::Connected(_)) {
                "Daemon disconnected"
            } else {
                "Auto-optimize became unavailable"
            };
            self.stop_resource_qos(ctx, reason);
            return;
        }
        let focus = self.selected_agent_id.as_deref();
        let manager = self.manager.agent_id.as_deref();
        if self.processes.qos_key.as_ref().is_some_and(|(revision, selected, protected)| {
            *revision == self.agents_version && selected.as_deref() == focus && protected.as_deref() == manager
        }) { return; }
        let policy = crate::processes::qos::Policy {
            focus: self.selected_agent_id.clone(),
            agents: self.agents.keys().filter(|id| Some(id.as_str()) != manager)
                .map(|id| (id.clone(), self.config.agent_priorities.get(id).copied().unwrap_or_default())).collect(),
        };
        self.processes.qos_key = Some((self.agents_version, self.selected_agent_id.clone(), self.manager.agent_id.clone()));
        self.processes.set_qos(policy, ctx);
    }

    pub(crate) fn set_auto_optimize(&mut self, enabled: bool, ctx: &egui::Context) {
        self.config.auto_optimize = enabled && self.resource_qos_available();
        self.sync_resource_qos(ctx);
        self.config.save();
        self.processes.revision += 1;
        self.changes.everything();
    }

    pub(crate) fn set_agent_priority(&mut self, id: String, priority: crate::processes::qos::Priority, ctx: &egui::Context) {
        if !self.resource_qos_available() { return; }
        if priority == crate::processes::qos::Priority::Normal {
            self.config.agent_priorities.remove(&id);
        } else {
            self.config.agent_priorities.insert(id, priority);
        }
        if self.config.auto_optimize && matches!(self.connection, ConnectionState::Connected(_)) {
            self.processes.qos_key = None;
        }
        self.sync_resource_qos(ctx);
        self.config.save();
        self.processes.revision += 1;
        self.changes.everything();
    }

    /// Whether the connected daemon starts its processes where this app can read them.
    pub fn sees_processes(&self) -> bool {
        let host = match &self.connection {
            ConnectionState::Connected(info) => Some(info.hostname.as_str()),
            _ => self.last_connected_hostname.as_deref(),
        };
        // A known remote endpoint can report the same hostname as this machine.
        host.is_some_and(|h| self.processes.runs_here(h))
            && (self.daemon_url.is_empty() || self.is_local_host())
    }

    /// The CPU limit of the connected daemon, if it runs on this computer.
    pub fn cpu_limit(&self) -> Option<&CpuLimit> {
        let limits = &self.processes.snapshot.cpu_limits;
        let direct = Connection::parse(&self.daemon_url).ok().filter(|target| target.relay.is_none());
        match direct.and_then(|target| target.url.port_or_known_default()) {
            Some(port) => limits.iter().find(|limit| limit.ports.contains(&port)),
            // A relay or a socket does not tell which daemon it is, so there must be only one.
            None => limits.first().filter(|first| {
                limits.iter().all(|limit| (&limit.group, limit.cores) == (&first.group, first.cores))
            }),
        }
    }

    /// Whether Resources telemetry is served via on-demand RPC from a connected remote host.
    pub fn is_remote_resources(&self) -> bool {
        !self.sees_processes()
            && matches!(self.connection, ConnectionState::Connected(_))
            && self.remote_resources.unsupported.is_none()
    }

    /// What to say in place of the processes of a daemon that does not report them, while connected.
    pub fn no_resources_text(&self) -> Option<String> {
        let ConnectionState::Connected(info) = &self.connection else { return None };
        if !info.is_hexu_daemon() {
            return Some(STANDARD_RESOURCES.into());
        }
        Some(format!("The daemon on {} does not report them. It may need an update.", info.hostname))
    }

    /// Whether Resources telemetry is available locally or from the daemon.
    pub fn has_resources_view(&self) -> bool {
        self.sees_processes() || self.is_remote_resources()
    }

    fn resource_agent(&self, id: &str) -> Option<(&String, &super::AgentEntry)> {
        let (id, entry) = self.agents.get_key_value(id)?;
        if let Some((host, _)) = entry.project.as_ref()
            .and_then(|p| p.id.as_deref())
            .and_then(crate::sidebar_tree::parse_host_scope)
            && host != self.remote_resources.server_id
        {
            return None;
        }
        Some((id, entry))
    }

    /// The listed agent that a process is shown under. Terminals and scripts belong to a workspace,
    /// and go to its first agent.
    pub fn agent_of(&self, owner: &Owner) -> Option<&str> {
        let id = match owner {
            Owner::Agent { id, .. } => self.resource_agent(id).map(|(id, _)| id),
            Owner::Terminal { workspace } | Owner::Script { workspace, .. } => {
                let workspace = workspace.as_ref()?;
                self.listed_agent_ids.iter().find(|id| {
                    self.resource_agent(id)
                        .is_some_and(|(_, a)| a.snapshot.workspace_id.as_ref() == Some(workspace))
                })
            }
            Owner::Paseo => None,
        };
        id.map(String::as_str)
    }

    pub(super) fn prefetch_resources(&mut self, ctx: &egui::Context) {
        if self.sees_processes() {
            self.processes.prefetch_sample(ctx);
        } else if self.is_remote_resources()
            && !self.remote_resources.in_flight
            && self.remote_resources.last_requested.is_none()
        {
            self.remote_resources.in_flight = true;
            self.remote_resources.last_requested = Some(Instant::now());
            self.send_cmd(UiCommand::FetchHostResources { include_fs: false });
        }
    }

    pub fn refresh_resources(&mut self, ctx: &egui::Context) {
        if self.sees_processes() {
            self.processes.request_refresh();
            if matches!(
                self.process_page.view(),
                ProcessView::Filesystem | ProcessView::Suggestions
            ) {
                let worktrees = crate::fs_stats::WorktreeContext::from_state(self);
                self.fs_stats.request_refresh(worktrees);
            }
        } else if self.is_remote_resources() {
            self.remote_resources.last_requested = None;
            ctx.request_repaint();
        }
    }

    /// Whether the explorer shows what the selected workspace takes on the disk.
    pub fn shows_disk_tab(&self) -> bool {
        self.show_right_explorer && !self.focus_mode && self.explorer.active_tab == ExplorerTab::Disk
    }

    /// True if the right explorer is open on the Processes tab.
    pub fn explorer_shows_processes(&self) -> bool {
        self.show_right_explorer
            && !self.focus_mode
            && self.explorer.active_tab == ExplorerTab::Processes
    }

    /// Processes spawned by agents in the active workspace, excluding each agent's own process.
    pub fn workspace_spawned_processes(&self) -> Vec<&crate::processes::ProcessInfo> {
        let ws_id = self.explorer_workspace_id();
        let ws_cwd = self.selected_directory();
        if ws_id.is_none() && ws_cwd.is_none() && self.selected_agent_id.is_none() {
            return Vec::new();
        }
        let procs = &self.processes.snapshot.processes;
        let paseo_pids: std::collections::HashSet<u32> = procs
            .iter()
            .filter(|p| matches!(p.owner, Owner::Paseo))
            .map(|p| p.pid)
            .collect();
        fn norm_dir(s: &str) -> &str {
            let t = s.trim_end_matches(['/', '\\']);
            if t.is_empty() && !s.is_empty() { "/" } else { t }
        }
        let same_dir = |a: &str, b: &str| norm_dir(a) == norm_dir(b);
        let selected_root = self
            .selected_agent_id
            .as_deref()
            .map(|id| self.listed_agent(id));

        procs
            .iter()
            .filter(|p| {
                let Owner::Agent { id, cwd, workspace } = &p.owner else {
                    return false;
                };
                // Exclude the agent process itself (direct child of the Paseo daemon/launcher).
                if paseo_pids.contains(&p.parent) {
                    return false;
                }
                let entry = self.resource_agent(id).map(|(_, entry)| entry);
                if entry.is_none() && self.agents.contains_key(id) {
                    return false;
                }
                let agent_ws = entry
                    .and_then(|a| a.snapshot.workspace_id.as_deref())
                    .or_else(|| {
                        let listed = self.listed_agent(id);
                        (listed != id.as_str())
                            .then(|| self.agents.get(listed))
                            .flatten()
                            .and_then(|a| a.snapshot.workspace_id.as_deref())
                    })
                    .or(workspace.as_deref());
                let agent_cwd = entry
                    .map(|a| a.snapshot.cwd.as_str())
                    .or(cwd.as_deref());

                if let Some(target_ws) = ws_id {
                    if let Some(proc_ws) = agent_ws {
                        proc_ws == target_ws
                    } else if let (Some(proc_cwd), Some(target_cwd)) = (agent_cwd, ws_cwd) {
                        same_dir(proc_cwd, target_cwd)
                    } else {
                        false
                    }
                } else {
                    if let Some(sel) = selected_root
                        && (id == sel || self.listed_agent(id) == sel)
                    {
                        return true;
                    }
                    agent_ws.is_none()
                        && agent_cwd.zip(ws_cwd).is_some_and(|(a, b)| same_dir(a, b))
                }
            })
            .collect()
    }

    /// Reads and measures the worktrees of the selected workspace while the explorer lists them.
    pub fn poll_worktrees(&mut self, ctx: &egui::Context) {
        if !self.shows_disk_tab() || !self.sees_processes() {
            self.worktrees.stop();
            return;
        }
        let mut worktrees = std::mem::take(&mut self.worktrees);
        if worktrees.update(self, ctx) {
            self.changes.pane(crate::pane::Pane::Explorer);
        }
        self.worktrees = worktrees;
    }

    /// Runs the process sampler while a view uses its data and takes its latest sample.
    pub fn poll_processes(&mut self, ctx: &egui::Context) -> bool {
        let explorer_procs = self.explorer_shows_processes();
        let shown = matches!(self.active_view, ActiveView::Processes | ActiveView::Cleanup)
            || self.config.show_cpu_use
            || self.vibe.tracks_resources()
            || explorer_procs
            || self.manager.resources.sampling()
            || self.processes.controls_io();
        let active = shown && self.sees_processes();
        self.processes.set_active(active, active && self.active_view == ActiveView::Processes, ctx);

        // Remote host Resources: poll on-demand while Resources screen or explorer Processes tab is open.
        if !self.sees_processes() {
            #[cfg(target_os = "linux")]
            if self.processes.controls_io()
                && let Err(error) = self.processes.io_throttler.sample(None, &self.fs_stats.snapshot, ctx)
            {
                self.show_toast(Toast::failed("Auto-optimize could not measure the disks").detail(error));
            }
            let mut fs_stats = std::mem::take(&mut self.fs_stats);
            fs_stats.set_mode(SampleMode::Idle, self, ctx);
            self.fs_stats = fs_stats;
            self.folder_sizes.stop();
            self.agent_data.stop();
            self.scratch.stop();
            if (self.active_view == ActiveView::Processes || explorer_procs || self.manager.resources.sampling())
                && self.is_remote_resources()
            {
                const REMOTE_POLL_INTERVAL: Duration = Duration::from_secs(2);
                let now = Instant::now();
                if !self.remote_resources.in_flight {
                    let include_fs = self.active_view == ActiveView::Processes
                        && matches!(
                            self.process_page.view(),
                            ProcessView::Filesystem | ProcessView::Suggestions
                        );
                    let due = (include_fs && !self.remote_resources.asked_fs)
                        || self
                            .remote_resources
                            .last_requested
                            .is_none_or(|t| now.saturating_duration_since(t) >= REMOTE_POLL_INTERVAL);
                    if due {
                        self.remote_resources.in_flight = true;
                        self.remote_resources.asked_fs = include_fs;
                        self.remote_resources.last_requested = Some(now);
                        self.send_cmd(UiCommand::FetchHostResources { include_fs });
                    } else if let Some(last) = self.remote_resources.last_requested {
                        let wait = REMOTE_POLL_INTERVAL.saturating_sub(now.saturating_duration_since(last));
                        ctx.request_repaint_after(wait);
                    }
                }
            }
            return false;
        }
        let view = (active && self.active_view == ActiveView::Processes)
            .then(|| self.process_page.view());
        let fs_mode = match view {
            Some(ProcessView::Suggestions) => SampleMode::Slow,
            Some(ProcessView::Filesystem) => SampleMode::Live,
            Some(_) => SampleMode::Summary,
            None if self.processes.controls_io() || self.manager.resources.sampling() => SampleMode::Summary,
            None => SampleMode::Idle,
        };
        let mut fs_stats = std::mem::take(&mut self.fs_stats);
        fs_stats.set_mode(fs_mode, self, ctx);
        let fs_changed = fs_stats.poll();
        let prune_done = fs_stats.poll_prune();
        let gc_done = fs_stats.poll_gc();
        self.fs_stats = fs_stats;
        #[cfg(target_os = "linux")]
        if fs_changed && self.processes.controls_io() {
            let group = self.cpu_limit().and_then(|limit| limit.group.clone());
            if let Err(error) = self.processes.io_throttler.sample(group.as_ref(), &self.fs_stats.snapshot, ctx) {
                self.show_toast(Toast::failed("Auto-optimize could not measure the disks").detail(error));
            }
        }
        if let Some(res) = prune_done {
            let removed = format!("Removed {}", plural(res.pruned, "missing worktree"));
            self.show_toast(if let Some(error) = res.errors.first() {
                Toast::failed(format!("{removed}, {} failed", res.errors.len())).detail(error)
            } else if res.pruned > 0 {
                Toast::done(removed)
            } else {
                Toast::note("No missing worktrees to remove")
            });
            let wt_ctx = crate::fs_stats::WorktreeContext::from_state(self);
            self.fs_stats.request_refresh(wt_ctx);
        }
        if let Some(res) = gc_done {
            self.show_toast(match res.error {
                Some(err) => Toast::failed(format!("Could not clean up {}", res.repo_name)).detail(err),
                None => Toast::done(format!("Ran git gc in {}", res.repo_name)),
            });
            let wt_ctx = crate::fs_stats::WorktreeContext::from_state(self);
            self.fs_stats.request_refresh(wt_ctx);
        }
        if view.is_some() {
            self.folder_sizes.update(&self.agents, ctx);
        } else {
            self.folder_sizes.stop();
        }
        // Both look through the folders of the workspaces, which have to be known by then.
        let view = view.filter(|_| self.on_agents == OnAgents::Nothing);
        if cfg!(any(target_os = "linux", target_os = "macos", windows))
            && matches!(view, Some(ProcessView::Units | ProcessView::Suggestions))
        {
            let mut units = std::mem::take(&mut self.units);
            units.update(self, ctx);
            self.units = units;
        }
        if matches!(view, Some(ProcessView::AgentData | ProcessView::Suggestions)) {
            let mut agent_data = std::mem::take(&mut self.agent_data);
            agent_data.update(self, ctx);
            self.agent_data = agent_data;
        } else {
            self.agent_data.stop();
        }
        // Its first look reads the whole history, so it does not wait for the tab.
        if cfg!(any(target_os = "linux", target_os = "macos", windows))
            && self.on_agents == OnAgents::Nothing
            && self.sees_processes()
        {
            let mut scratch = std::mem::take(&mut self.scratch);
            scratch.update(
                self,
                ctx,
                self.manager.resources.sampling() || matches!(view, Some(ProcessView::Scratch | ProcessView::Suggestions)),
                self.selected_workspace_id.as_deref().filter(|_| self.shows_disk_tab()),
            );
            self.scratch = scratch;
        } else {
            self.scratch.stop();
        }
        if self.processes.poll() {
            self.refresh_busy_agents();
            true
        } else if fs_changed {
            true
        } else if !active || !self.config.show_cpu_use {
            // The total is at least that of the busiest agent or workspace.
            let had = self.busy_total > 0.0;
            self.busy_agents.clear();
            self.busy_workspaces.clear();
            self.busy_total = 0.0;
            had
        } else {
            false
        }
    }

    pub(super) fn refresh_busy_agents(&mut self) {
        let mut use_by_agent: HashMap<String, f32> = HashMap::new();
        let mut use_by_ws: HashMap<String, f32> = HashMap::new();
        let mut total = 0.0;
        if self.config.show_cpu_use {
            for process in self.processes.snapshot.processes.iter().filter(|p| p.cpu > 0.0) {
                total += process.cpu;
                if let Some(id) = self.agent_of(&process.owner) {
                    let id = self.listed_agent(id);
                    *use_by_agent.entry(id.to_owned()).or_default() += process.cpu;
                }
                let ws_id = match &process.owner {
                    Owner::Agent { id, .. } => self.resource_agent(id)
                        .and_then(|(_, a)| a.snapshot.workspace_id.as_deref()),
                    Owner::Terminal { workspace } | Owner::Script { workspace, .. } => {
                        workspace.as_deref()
                    }
                    Owner::Paseo => None,
                };
                if let Some(ws_id) = ws_id {
                    *use_by_ws.entry(ws_id.to_owned()).or_default() += process.cpu;
                }
            }
        }
        // The lower bound for one that is marked already keeps the mark from flickering.
        let busy = |cpu: f32, marked: bool| cpu >= if marked { BUSY_CPU * 0.5 } else { BUSY_CPU };
        use_by_agent.retain(|id, cpu| busy(*cpu, self.busy_agents.contains_key(id)));
        use_by_ws.retain(|id, cpu| busy(*cpu, self.busy_workspaces.contains_key(id)));
        self.busy_agents = use_by_agent;
        self.busy_workspaces = use_by_ws;
        self.busy_total = if busy(total, self.busy_total > 0.0) { total } else { 0.0 };
    }
}
