//! What to clean up, from processes, disk space, systemd units, scratch files and agent data. An agent can be
//! asked to do it with a prepared prompt, which is shown before it is sent.

use crate::agent_data::Kind;
use crate::clipboard::write_clipboard_text;
use crate::config::SendBehavior;
use crate::display::{home_relative, plural, provider_name};
use crate::folder_sizes::{FolderSize, workspace_folders};
use crate::fs_stats::{HealthLevel, MountedFs, format_compact_count};
use crate::icons::Icon;
use crate::processes::{Owner, ProcessInfo};
use crate::scratch::{self, Listing};
use crate::state::{AgentEntry, AppState};
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::agent_data::{GONE, title_of};
use crate::ui::plugins::list_card;
use crate::ui::processes::{
    Action, ProcessView, detect_workspace_cache_dirs, end_button, format_cpu, format_memory,
    paint_name,
};
use crate::ui::units::project_label;
use crate::ui::widgets::{
    ButtonKind, IconButton, TextButton, Tone, cached_no_wrap_galley, confirm_dialog, copy_icon,
    empty_state, growing_field, mark_copied, muted, notice, paint_cached_text,
    paint_focus_ring, paint_hairline, paint_hover, paint_icon, text_tooltip,
};
use crate::units::{Unit, UnitState};
use egui::{Align2, Color32, CornerRadius, Pos2, Role, Sense, Ui, Vec2, WidgetInfo};
use fastframe_fonts::Weight;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

const ROW_H: f32 = 36.0;
const ACTION_W: f32 = 36.0;
/// Width reserved for two buttons or confirmation prompt.
const BUTTONS_W: f32 = 76.0;
const MAX_PROMPT_PATHS: usize = 15;
const WORKSPACE_CACHE_TTL: Duration = Duration::from_secs(10);
const WORKSPACE_CACHE_MAX_ENTRIES: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct WorkspaceCacheKey {
    folder: String,
    home: Option<String>,
    cargo_target_dir: Option<String>,
}

struct WorkspaceCacheEntry {
    at: Instant,
    dirs: Vec<String>,
}

thread_local! {
    static WORKSPACE_CACHE_DIRS: RefCell<HashMap<WorkspaceCacheKey, WorkspaceCacheEntry>> =
        RefCell::new(HashMap::new());
}

fn cached_workspace_cache_dirs(folder: &str) -> Vec<String> {
    cached_workspace_cache_dirs_with(
        folder,
        std::env::var("HOME").ok(),
        std::env::var("CARGO_TARGET_DIR").ok(),
        Instant::now(),
        detect_workspace_cache_dirs,
    )
}

fn cached_workspace_cache_dirs_with(
    folder: &str,
    home: Option<String>,
    cargo_target_dir: Option<String>,
    now: Instant,
    probe: impl FnOnce(&str) -> Vec<String>,
) -> Vec<String> {
    let key = WorkspaceCacheKey {
        folder: folder.to_owned(),
        home,
        cargo_target_dir,
    };
    if let Some(hit) = WORKSPACE_CACHE_DIRS.with(|cache| {
        cache
            .borrow()
            .get(&key)
            .filter(|entry| now.saturating_duration_since(entry.at) < WORKSPACE_CACHE_TTL)
            .map(|entry| entry.dirs.clone())
    }) {
        return hit;
    }
    let dirs = probe(folder);
    WORKSPACE_CACHE_DIRS.with(|cache| {
        let mut cache = cache.borrow_mut();
        cache.retain(|_, entry| now.saturating_duration_since(entry.at) < WORKSPACE_CACHE_TTL);
        if cache.len() >= WORKSPACE_CACHE_MAX_ENTRIES
            && !cache.contains_key(&key)
            && let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, entry)| entry.at)
                .map(|(k, _)| k.clone())
        {
            cache.remove(&oldest);
        }
        cache.insert(key, WorkspaceCacheEntry { at: now, dirs: dirs.clone() });
    });
    dirs
}

const MIB: u64 = 1_048_576;
const GIB: u64 = 1024 * MIB;

/// Thresholds chosen to surface real waste without nagging on normal activity.
const IDLE_AGENT_CPU: f32 = 50.0;
const IDLE_AGENT_MEM: u64 = 512 * MIB;
const RUNAWAY_MEM_MIN: u64 = 4 * GIB;
const ARCHIVED_SCRATCH_MIN: u64 = MIB;
const UNLINKED_SCRATCH_MIN: u64 = 50 * MIB;
const ACTIVE_SCRATCH_MIN: u64 = 500 * MIB;
const LARGE_FOLDER_MIN: u64 = 10 * GIB;
const MAX_LARGE_FOLDERS: usize = 5;
const GONE_SESSIONS_MIN: u64 = GIB;
const LARGE_DATA_MIN: u64 = 2 * GIB;
const MAX_LARGE_DATA: usize = 5;

/// A prepared prompt that waits to be sent to an agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingCleanupPrompt {
    pub agent_id: String,
    pub agent_title: String,
    pub project_label: String,
    pub agent_running: bool,
    pub warning: String,
    pub prompt: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Severity {
    High,
    Medium,
    Low,
}

impl Severity {
    fn tone(self) -> Option<Tone> {
        match self {
            Self::High => Some(Tone::Danger),
            Self::Medium => Some(Tone::Warning),
            Self::Low => None,
        }
    }
}

#[derive(Clone, Debug)]
enum ClickAction {
    OpenLocalDaemonSettings,
    OpenAgent(String),
    SwitchTab { view: ProcessView, filter: String },
}

#[derive(Clone, Debug)]
enum TrailingAction {
    EndProcess {
        pid: u32,
        started: u64,
        name: String,
        has_children: bool,
    },
    CopyPath {
        path: String,
        tip: &'static str,
    },
}

#[derive(Clone, Debug, Default)]
struct SuggestionMeta {
    kind: &'static str,
    pid: Option<u32>,
    started: Option<u64>,
    start_time: Option<i64>,
    cwd: Option<String>,
    owning_agent_id: Option<String>,
    owning_archived_agent: Option<serde_json::Value>,
    owner_kind: Option<&'static str>,
    workspace_id: Option<String>,
    descendant_count: Option<usize>,
    cpu: Option<f32>,
    memory: Option<u64>,
    path: Option<String>,
    unit_name: Option<String>,
    unit_state: Option<String>,
    mount_point: Option<String>,
    nvme_ctrl: Option<String>,
}

impl SuggestionMeta {
    fn for_process(
        kind: &'static str,
        tree: &RootTree<'_>,
        owner_kind: &'static str,
        owning_agent_id: Option<String>,
        owning_archived_agent: Option<serde_json::Value>,
        workspace_id: Option<String>,
    ) -> Self {
        let p = tree.root;
        let cwd = p.live_cwd.clone().or_else(|| match &p.owner {
            Owner::Agent { cwd, .. } => cwd.clone(),
            _ => None,
        });
        Self {
            kind,
            pid: Some(p.pid),
            started: Some(p.started),
            start_time: (p.started_at > 0).then_some(p.started_at),
            cwd,
            owning_agent_id,
            owning_archived_agent,
            owner_kind: Some(owner_kind),
            workspace_id,
            descendant_count: Some(tree.children),
            cpu: Some(tree.cpu),
            memory: Some(tree.memory),
            ..Self::default()
        }
    }

    fn of_kind(kind: &'static str) -> Self {
        Self { kind, ..Self::default() }
    }
}

#[derive(Clone, Debug)]
struct Suggestion {
    key: String,
    severity: Severity,
    /// Higher impact sorts earlier within the same severity.
    impact: u64,
    icon: Icon,
    title: String,
    detail: String,
    figure: String,
    tooltip: String,
    click: ClickAction,
    trailing: Option<TrailingAction>,
    cleanup: Option<PendingCleanupPrompt>,
    meta: SuggestionMeta,
}

/// The process tree below a root PID: total CPU, memory and number of descendants.
struct RootTree<'a> {
    root: &'a ProcessInfo,
    cpu: f32,
    memory: u64,
    children: usize,
}

fn process_root_trees<'a>(processes: &'a [ProcessInfo]) -> Vec<RootTree<'a>> {
    let pids: HashSet<u32> = processes.iter().map(|p| p.pid).collect();
    let mut by_parent: HashMap<u32, Vec<&ProcessInfo>> = HashMap::new();
    let mut roots: Vec<&ProcessInfo> = Vec::new();

    for p in processes {
        if pids.contains(&p.parent) && p.parent != p.pid {
            by_parent.entry(p.parent).or_default().push(p);
        } else {
            roots.push(p);
        }
    }

    fn sum_tree(
        proc: &ProcessInfo,
        by_parent: &HashMap<u32, Vec<&ProcessInfo>>,
        depth: usize,
    ) -> (f32, u64, usize) {
        let mut cpu = proc.cpu;
        let mut memory = proc.memory;
        let mut descendants = 0usize;
        if depth < 64
            && let Some(kids) = by_parent.get(&proc.pid)
        {
            for &kid in kids {
                let (c, m, d) = sum_tree(kid, by_parent, depth + 1);
                cpu += c;
                memory += m;
                descendants += 1 + d;
            }
        }
        (cpu, memory, descendants)
    }

    roots
        .into_iter()
        .map(|root| {
            let (cpu, memory, children) = sum_tree(root, &by_parent, 0);
            RootTree { root, cpu, memory, children }
        })
        .collect()
}

fn format_cpu_mem(cpu: f32, memory: u64) -> String {
    let mut parts = Vec::with_capacity(2);
    if cpu >= 1.0 {
        parts.push(format_cpu(cpu));
    }
    if memory >= MIB {
        parts.push(format_memory(memory));
    }
    if parts.is_empty() {
        format_memory(memory)
    } else {
        parts.join(" · ")
    }
}

/// The most recently active agent working under `folder`, if any.
fn latest_agent_for_folder<'a>(state: &'a AppState, folder: &str) -> Option<&'a AgentEntry> {
    let folder = folder.trim_end_matches('/');
    if folder.is_empty() {
        return None;
    }
    state
        .agents
        .values()
        .filter(|a| Path::new(&a.snapshot.cwd).starts_with(folder))
        .max_by_key(|a| (a.updated_secs, &a.snapshot.id))
}

fn make_prompt_offer(
    entry: &AgentEntry,
    warning: String,
    prompt: String,
) -> PendingCleanupPrompt {
    PendingCleanupPrompt {
        agent_id: entry.snapshot.id.clone(),
        agent_title: entry.snapshot.display_title().to_owned(),
        project_label: entry.project_label.clone(),
        agent_running: entry.snapshot.is_running(),
        warning,
        prompt,
    }
}

fn scratch_cleanup_prompt(listing: &Listing, group: &scratch::Group, label: &str) -> String {
    let total = format_memory(group.bytes);
    let count = group.entries.len();
    let mut lines = vec![format!(
        "Review and clean up old or unneeded scratch files for {label} ({}, {total} total).",
        plural(count, "item")
    )];
    lines.push("Largest:".into());
    for &idx in group.entries.iter().take(MAX_PROMPT_PATHS) {
        let e = &listing.entries[idx];
        let size = e.bytes.map_or_else(|| "unknown size".into(), format_memory);
        lines.push(format!("- {} ({size})", e.path));
    }
    if count > MAX_PROMPT_PATHS {
        lines.push(format!(
            "- …and {} more",
            plural(count - MAX_PROMPT_PATHS, "item")
        ));
    }
    lines.push(
        "Remove only unneeded files and directories; leave anything in use intact. Keep git clones and worktrees with uncommitted changes or unpushed commits. Report what you removed and the space freed."
            .into(),
    );
    lines.join("\n")
}

fn folder_cleanup_prompt(folder: &str, bytes: u64, caches: &[String]) -> String {
    let cache_line = if caches.is_empty() {
        String::new()
    } else {
        format!("\nBuild/cache directories: {}.", caches.join(", "))
    };
    format!(
        "This workspace folder ({folder}) uses {} on disk, including linked git worktrees.{cache_line}\n\
Inspect large build artifacts, caches, old `.scratch` files, and stale linked git worktrees here. Safely remove what is no longer needed, never uncommitted source changes. Report what you removed and the space freed.",
        format_memory(bytes)
    )
}

fn archived_worktrees_cleanup_prompt(paths: &[String]) -> String {
    let mut lines = vec![format!(
        "These {} belong to archived workspaces or agents:",
        plural(paths.len(), "git worktree")
    )];
    for path in paths.iter().take(MAX_PROMPT_PATHS) {
        lines.push(format!("- {path}"));
    }
    if paths.len() > MAX_PROMPT_PATHS {
        lines.push(format!("- …and {} more", paths.len() - MAX_PROMPT_PATHS));
    }
    lines.push(
        "Check each for uncommitted changes or unpushed commits. Remove safe, unneeded ones with `git worktree remove` and report what you removed."
            .into(),
    );
    lines.join("\n")
}

fn unit_cleanup_prompt(unit: &Unit) -> String {
    let Unit { name, folder, .. } = unit;
    let (file, state) = (unit.file.display(), unit.state.label().to_lowercase());
    if unit.gone {
        format!(
            "The systemd unit `{name}` ({state}, file `{file}`) refers to missing folder `{folder}`.\n\
Check whether it is an obsolete leftover. If so, stop, disable and remove it."
        )
    } else if unit.state == UnitState::Missing {
        format!(
            "The systemd unit `{name}` has no unit file; only `{file}` is left.\n\
Check whether it is still needed. If so, restore the unit file, otherwise remove what is left."
        )
    } else {
        format!(
            "The systemd unit `{name}` (file `{file}`) is \"{state}\".\n\
Read its status and logs, then fix it, or stop, disable and remove it if no longer needed."
        )
    }
}

fn idle_process_cleanup_prompt(name: &str, pid: u32, figure: &str) -> String {
    format!(
        "A process from this session (`{name}`, PID {pid}) still runs, using {figure}, while this agent is idle.\n\
Check whether it is still needed. If it is a leftover, stop it cleanly."
    )
}

pub(crate) fn manager_suggestions(state: &AppState) -> Vec<serde_json::Value> {
    let remote = state.is_remote_resources();
    let by_pid: HashMap<u32, &ProcessInfo> = state
        .processes
        .snapshot
        .processes
        .iter()
        .map(|p| (p.pid, p))
        .collect();
    suggestions(state, false)
        .into_iter()
        .map(|s| {
            let m = &s.meta;
            let mut item = serde_json::json!({
                "key": s.key,
                "kind": m.kind,
                "title": s.title,
                "detail": s.detail,
                "figure": s.figure,
                "severity": format!("{:?}", s.severity),
                "impact": s.impact,
                "workspaceId": m.workspace_id,
                "agentId": m.owning_agent_id,
            });
            if let Some(pid) = m.pid {
                let protected = by_pid
                    .get(&pid)
                    .is_some_and(|p| state.protected_process(p));
                let started_iso = m
                    .start_time
                    .and_then(|ts| jiff::Timestamp::from_second(ts).ok())
                    .map(|ts| ts.to_string());
                let obj = item.as_object_mut().expect("json object");
                obj.insert("pid".into(), serde_json::json!(pid));
                obj.insert(
                    "started".into(),
                    serde_json::json!(m.started.unwrap_or(0).to_string()),
                );
                obj.insert("startTime".into(), serde_json::json!(m.start_time));
                obj.insert("startedAt".into(), serde_json::json!(started_iso));
                obj.insert("cwd".into(), serde_json::json!(m.cwd));
                obj.insert("owningAgentId".into(), serde_json::json!(m.owning_agent_id));
                obj.insert(
                    "owningArchivedAgent".into(),
                    m.owning_archived_agent.clone().unwrap_or(serde_json::Value::Null),
                );
                obj.insert("ownerKind".into(), serde_json::json!(m.owner_kind));
                obj.insert("descendantCount".into(), serde_json::json!(m.descendant_count));
                obj.insert("cpu".into(), serde_json::json!(m.cpu));
                obj.insert("memory".into(), serde_json::json!(m.memory));
                obj.insert("protected".into(), serde_json::json!(protected));
                obj.insert("actionable".into(), serde_json::json!(!remote && !protected));
            } else {
                let obj = item.as_object_mut().expect("json object");
                if let Some(path) = &m.path {
                    obj.insert("path".into(), serde_json::json!(path));
                }
                if let Some(unit_name) = &m.unit_name {
                    obj.insert("unitName".into(), serde_json::json!(unit_name));
                }
                if let Some(unit_state) = &m.unit_state {
                    obj.insert("unitState".into(), serde_json::json!(unit_state));
                }
                if let Some(mount) = &m.mount_point {
                    obj.insert("mountPoint".into(), serde_json::json!(mount));
                }
                if let Some(ctrl) = &m.nvme_ctrl {
                    obj.insert("nvmeCtrl".into(), serde_json::json!(ctrl));
                }
            }
            item
        })
        .collect()
}

fn collect_suggestions(state: &AppState) -> Vec<Suggestion> {
    suggestions(state, true)
}

fn btrfs_cow_suggestion(filesystems: &[MountedFs], remote: bool) -> Option<Suggestion> {
    let mounts: BTreeSet<_> = filesystems
        .iter()
        .filter(|fs| fs.fstype.eq_ignore_ascii_case("btrfs"))
        .flat_map(|fs| std::iter::once(&fs.mount_point).chain(&fs.extra_mounts))
        .map(String::as_str)
        .filter(|mount| !mount.is_empty())
        .collect();
    if mounts.is_empty() {
        return None;
    }

    let title = "Btrfs CoW thrashing risk".to_owned();
    let detail = mounts.into_iter().collect::<Vec<_>>().join(", ");
    let mitigation = if remote {
        "On the daemon host, put worktrees on a non-CoW filesystem or use tmpfs for disposable caches."
    } else {
        "In Settings → Local daemon → Resource limits and hexu config, choose a non-CoW worktree directory or use tmpfs for disposable ~/.cache or /tmp data."
    };
    let tooltip = format!(
        "{title}\nMounts: {detail}\n\nCopy-on-write can fragment files and cause heavy disk I/O during frequent Git operations, SQLite writes, and agent builds.\n\nRun chattr +C <directory> on a new, empty Btrfs worktree or cache directory before adding files. New files inherit the no-CoW flag, which disables Btrfs data checksums and compression.\n\n{mitigation}"
    );
    Some(Suggestion {
        key: "btrfs-cow".into(),
        severity: Severity::Medium,
        impact: 0,
        icon: Icon::TriangleAlert,
        title,
        detail,
        figure: if remote { "Filesystem" } else { "Local daemon" }.into(),
        tooltip,
        click: if remote {
            ClickAction::SwitchTab { view: ProcessView::Filesystem, filter: "btrfs".into() }
        } else {
            ClickAction::OpenLocalDaemonSettings
        },
        trailing: None,
        cleanup: None,
        meta: SuggestionMeta::of_kind("btrfs_cow"),
    })
}

fn suggestions(state: &AppState, scan_caches: bool) -> Vec<Suggestion> {
    let mut out = Vec::new();
    let snapshot = &state.processes.snapshot;
    // Files, units and process IDs of this computer mean nothing there.
    let remote = state.is_remote_resources();
    let cores = snapshot.cores.max(1);
    let runaway_cpu = (cores as f32 * 50.0).max(200.0);
    let runaway_mem = (snapshot.total_memory / 4).max(RUNAWAY_MEM_MIN);

    // 1. Process-based suggestions (leftover archived agents, idle agents still busy, runaways)
    for tree in process_root_trees(&snapshot.processes) {
        let p = tree.root;
        if matches!(p.owner, Owner::Paseo) {
            continue;
        }
        let agent_id = state.agent_of(&p.owner);
        let figure = format_cpu_mem(tree.cpu, tree.memory);
        let trailing = (!remote).then(|| TrailingAction::EndProcess {
            pid: p.pid,
            started: p.started,
            name: p.name.clone(),
            has_children: tree.children > 0,
        });

        if agent_id.is_none() {
            let (source, owner_kind, archived_agent, workspace_id) = match &p.owner {
                Owner::Agent { id, cwd: Some(cwd), workspace } => {
                    let folder = cwd.trim_end_matches('/').rsplit('/').next();
                    let label = folder.map_or_else(|| id.clone(), |f| format!("Agent in {f}"));
                    (
                        format!("an archived agent in {}", home_relative(Path::new(cwd))),
                        "archived_agent",
                        Some(serde_json::json!({
                            "id": id,
                            "label": label,
                            "cwd": cwd,
                        })),
                        workspace.clone(),
                    )
                }
                Owner::Agent { id, cwd: None, workspace } => (
                    "an archived agent".to_owned(),
                    "archived_agent",
                    Some(serde_json::json!({
                        "id": id,
                        "label": id,
                        "cwd": serde_json::Value::Null,
                    })),
                    workspace.clone(),
                ),
                Owner::Terminal { workspace } => (
                    "a closed terminal".to_owned(),
                    "terminal",
                    None,
                    workspace.clone(),
                ),
                Owner::Script { name, workspace } => (
                    format!("the script {name}"),
                    "script",
                    None,
                    workspace.clone(),
                ),
                Owner::Paseo => continue,
            };
            let severity = if tree.cpu >= 100.0 || tree.memory >= GIB {
                Severity::High
            } else {
                Severity::Medium
            };
            let title = format!("Leftover process: {}", p.name);
            let detail = format!("Started by {source}");
            let tip = format!("{title}\n{detail}\nPID {}\nClick to show it in Running", p.pid);
            let meta = SuggestionMeta::for_process(
                "leftover_process",
                &tree,
                owner_kind,
                None,
                archived_agent,
                workspace_id,
            );
            out.push(Suggestion {
                key: format!("leftover:{}:{}", p.pid, p.started),
                severity,
                impact: (tree.cpu.round() as u64) * 100 * MIB + tree.memory,
                icon: Icon::Cpu,
                title,
                detail,
                figure,
                tooltip: tip,
                click: ClickAction::SwitchTab {
                    view: ProcessView::Running,
                    filter: p.pid.to_string(),
                },
                trailing,
                cleanup: None,
                meta,
            });
            continue;
        }

        let Some(aid) = agent_id else {
            continue;
        };
        let Some(entry) = state.agents.get(aid) else {
            continue;
        };
        let agent_title = entry.snapshot.display_title().to_owned();
        let owner_workspace = entry.snapshot.workspace_id.clone().or_else(|| match &p.owner {
            Owner::Agent { workspace, .. }
            | Owner::Terminal { workspace }
            | Owner::Script { workspace, .. } => workspace.clone(),
            Owner::Paseo => None,
        });

        if !entry.snapshot.is_running()
            && (tree.cpu >= IDLE_AGENT_CPU || tree.memory >= IDLE_AGENT_MEM)
        {
            let severity = if tree.cpu >= runaway_cpu || tree.memory >= runaway_mem {
                Severity::High
            } else {
                Severity::Medium
            };
            let title = format!("Process of an idle agent: {}", p.name);
            let detail = format!("Started by {agent_title}");
            let tip = format!("{title}\n{detail}\nPID {}\nClick to open the agent", p.pid);
            let cleanup = Some(make_prompt_offer(
                entry,
                "The agent may end this process.".into(),
                idle_process_cleanup_prompt(&p.name, p.pid, &figure),
            ));
            let meta = SuggestionMeta::for_process(
                "idle_agent_process",
                &tree,
                "agent",
                Some(aid.to_owned()),
                None,
                owner_workspace,
            );
            out.push(Suggestion {
                key: format!("idle:{}:{}:{}", aid, p.pid, p.started),
                severity,
                impact: (tree.cpu.round() as u64) * 100 * MIB + tree.memory,
                icon: Icon::Cpu,
                title,
                detail,
                figure,
                tooltip: tip,
                click: ClickAction::OpenAgent(aid.to_owned()),
                trailing,
                cleanup,
                meta,
            });
        } else if tree.cpu >= runaway_cpu || tree.memory >= runaway_mem {
            let title = format!("High resource use: {}", p.name);
            let detail = format!("Started by {agent_title}");
            let tip = format!("{title}\n{detail}\nPID {}\nClick to open the agent", p.pid);
            let meta = SuggestionMeta::for_process(
                "high_resource_process",
                &tree,
                "agent",
                Some(aid.to_owned()),
                None,
                owner_workspace,
            );
            out.push(Suggestion {
                key: format!("runaway:{}:{}", p.pid, p.started),
                severity: Severity::High,
                impact: (tree.cpu.round() as u64) * 100 * MIB + tree.memory,
                icon: Icon::TriangleAlert,
                title,
                detail,
                figure,
                tooltip: tip,
                click: ClickAction::OpenAgent(aid.to_owned()),
                trailing,
                cleanup: None,
                meta,
            });
        }
    }

    // 2. Systemd unit suggestions (failed, restarting, broken, missing, or pointing at gone folder)
    if let Some(units) = state.units.list().filter(|_| !remote) {
        for unit in units {
            let broken_state = matches!(
                unit.state,
                UnitState::Failed | UnitState::Restarting | UnitState::Broken | UnitState::Missing
            );
            if !unit.gone && !broken_state {
                continue;
            }
            let severity = match unit.state {
                UnitState::Failed | UnitState::Restarting => Severity::High,
                _ => Severity::Medium,
            };
            let label = project_label(state, &unit.project);
            let folder_rel = home_relative(Path::new(&unit.folder));
            let (title, detail) = if unit.gone {
                (
                    format!("Orphaned unit: {}", unit.name),
                    format!("{folder_rel} no longer exists"),
                )
            } else {
                let mut detail = label;
                if !unit.description.is_empty() {
                    if detail.is_empty() {
                        detail = unit.description.clone();
                    } else {
                        detail = format!("{detail} · {}", unit.description);
                    }
                }
                (format!("Systemd unit: {}", unit.name), detail)
            };
            let mut figure = unit.state.label().to_owned();
            if let Some(mem) = unit.memory.filter(|&m| m >= MIB) {
                figure = format!("{figure} · {}", format_memory(mem));
            }
            let file_str = unit.file.to_string_lossy().into_owned();
            let file = home_relative(&unit.file);
            let tip = format!("{title}\n{detail}\n{file}\nClick to show it in Systemd units");
            let target_agent = latest_agent_for_folder(state, &unit.folder)
                .or_else(|| latest_agent_for_folder(state, &unit.project));
            let cleanup = target_agent.map(|entry| {
                make_prompt_offer(
                    entry,
                    "The agent may stop, disable or remove this unit.".into(),
                    unit_cleanup_prompt(unit),
                )
            });
            out.push(Suggestion {
                key: format!("unit:{}:{}", unit.system, unit.name),
                severity,
                impact: unit
                    .memory
                    .unwrap_or(0)
                    .saturating_add(if unit.gone { 10 * MIB } else { 0 }),
                icon: if unit.gone {
                    Icon::TriangleAlert
                } else {
                    Icon::Settings
                },
                title,
                detail,
                figure,
                tooltip: tip,
                click: ClickAction::SwitchTab {
                    view: ProcessView::Units,
                    filter: unit.name.clone(),
                },
                trailing: Some(TrailingAction::CopyPath {
                    path: file_str.clone(),
                    tip: "Copy unit file path",
                }),
                cleanup,
                meta: SuggestionMeta {
                    kind: "unit",
                    path: Some(file_str),
                    unit_name: Some(unit.name.clone()),
                    unit_state: Some(unit.state.label().to_owned()),
                    owning_agent_id: target_agent.map(|a| a.snapshot.id.clone()),
                    workspace_id: target_agent.and_then(|a| a.snapshot.workspace_id.clone()),
                    ..SuggestionMeta::default()
                },
            });
        }
    }

    // 3. Scratch file suggestions (archived workspaces, large unlinked, large active scratch)
    if let Some(listing) = state.scratch.listing().filter(|_| !remote) {
        collect_scratch_suggestions(state, listing, &mut out);
    }

    // 4. Disk space pressure + largest workspace folders
    let mut pressed_disk = None;
    if let Some(space) = snapshot.space
        && space.total > 0
    {
        let used = space.total.saturating_sub(space.free);
        let pct = (used as f64 / space.total as f64) * 100.0;
        if pct >= 85.0 {
            let severity = if pct >= 95.0 {
                Severity::High
            } else {
                Severity::Medium
            };
            pressed_disk = Some(space.total);
            let title = format!("Disk is {:.0}% full", pct);
            let detail = format!("{} in total", format_memory(space.total));
            let (view, place) = if remote {
                (ProcessView::Filesystem, "it in Filesystem")
            } else {
                (ProcessView::Folders, "the folders in Disk space")
            };
            let tip = format!("{title}\n{detail}\nClick to show {place}");
            out.push(Suggestion {
                key: "disk-pressure".into(),
                severity,
                impact: used,
                icon: Icon::TriangleAlert,
                title,
                detail,
                figure: format!("{} free", format_memory(space.free)),
                tooltip: tip,
                click: ClickAction::SwitchTab { view, filter: String::new() },
                trailing: None,
                cleanup: None,
                meta: SuggestionMeta::of_kind("disk_pressure"),
            });
        }
    }

    let mut large_folders: Vec<(u64, &AgentEntry, String)> = workspace_folders(&state.agents)
        .into_iter()
        .filter(|_| !remote)
        .filter_map(|(folder, agents)| {
            let FolderSize::Known(bytes) = state.folder_sizes.get(&folder) else {
                return None;
            };
            if bytes < LARGE_FOLDER_MIN {
                return None;
            }
            let agent = agents
                .into_iter()
                .max_by_key(|a| (a.updated_secs, &a.snapshot.id))?;
            Some((bytes, agent, folder))
        })
        .collect();
    large_folders.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.project_label.cmp(&b.1.project_label))
    });
    for (bytes, agent, folder) in large_folders.into_iter().take(MAX_LARGE_FOLDERS) {
        let label = agent.project_label.clone();
        let rel = home_relative(Path::new(&folder));
        let caches = if scan_caches { cached_workspace_cache_dirs(&folder) } else { Vec::new() };
        let title = format!("Large workspace: {label}");
        let detail = if caches.is_empty() {
            rel.clone()
        } else {
            let shown: Vec<&str> = caches.iter().take(3).map(String::as_str).collect();
            format!("{rel} · {}", shown.join(", "))
        };
        let figure = format_memory(bytes);
        let tip = if caches.is_empty() {
            format!("{title}\n{rel}, with its git worktrees\nClick to show it in Disk space")
        } else {
            format!(
                "{title}\n{rel}, with its git worktrees\nDetected caches: {}\nClick to show it in Disk space",
                caches.join(", ")
            )
        };
        let cleanup = Some(make_prompt_offer(
            agent,
            "The agent may delete build output, caches, scratch files and old worktrees.".into(),
            folder_cleanup_prompt(&folder, bytes, &caches),
        ));
        out.push(Suggestion {
            key: format!("folder:{folder}"),
            severity: Severity::Low,
            impact: bytes,
            icon: Icon::Folder,
            title,
            detail,
            figure,
            tooltip: tip,
            click: ClickAction::SwitchTab {
                view: ProcessView::Folders,
                filter: label,
            },
            trailing: Some(TrailingAction::CopyPath {
                path: folder.clone(),
                tip: "Copy folder path",
            }),
            cleanup,
            meta: SuggestionMeta {
                kind: "large_workspace",
                path: Some(folder),
                owning_agent_id: Some(agent.snapshot.id.clone()),
                workspace_id: agent.snapshot.workspace_id.clone(),
                ..SuggestionMeta::default()
            },
        });
    }

    // 5. Filesystem health, NVMe thermals, Memory PSI/OOM, inotify, and worktree hygiene
    let fs_snap = &state.fs_stats.snapshot;
    out.extend(btrfs_cow_suggestion(&fs_snap.filesystems, remote));
    for fs in &fs_snap.filesystems {
        if fs.health.level == HealthLevel::Ok {
            continue;
        }
        // The row about the disk says it.
        if fs.health.is_about_space() && pressed_disk.is_some() && fs.space.map(|s| s.total_bytes) == pressed_disk {
            continue;
        }
        let severity = match fs.health.level {
            HealthLevel::Crit => Severity::High,
            HealthLevel::Warn => Severity::Medium,
            HealthLevel::Ok => continue,
        };
        let title = format!("Filesystem {}", fs.mount_point);
        let fstype = fs.fstype.to_uppercase();
        let detail = if fs.health.reason.trim().is_empty() {
            fstype
        } else {
            format!("{fstype} · {}", fs.health.reason)
        };
        let tip = format!("{title}\n{detail}\nClick to inspect in Filesystem");
        out.push(Suggestion {
            key: format!("fs-health:{}", fs.id),
            severity,
            impact: if severity == Severity::High { 50 * GIB } else { 10 * GIB },
            icon: Icon::TriangleAlert,
            title,
            detail,
            figure: fs.health.label.clone(),
            tooltip: tip,
            click: ClickAction::SwitchTab {
                view: ProcessView::Filesystem,
                filter: fs.mount_point.clone(),
            },
            trailing: None,
            cleanup: None,
            meta: SuggestionMeta {
                kind: "filesystem_health",
                mount_point: Some(fs.mount_point.clone()),
                ..SuggestionMeta::default()
            },
        });
    }
    for nvme in &fs_snap.kernel.nvme {
        let Some(temp) = nvme.temp_c else { continue };
        if !nvme.is_warn() && !nvme.is_crit() {
            continue;
        }
        let crit = nvme.temp_crit_c.unwrap_or(80);
        let warn = nvme.temp_warn_c.unwrap_or(70);
        let severity = if nvme.is_crit() { Severity::High } else { Severity::Medium };
        let heat = if nvme.is_crit() { "hot" } else { "warm" };
        let title = if nvme.model.is_empty() {
            format!("NVMe {heat}: {}", nvme.ctrl)
        } else {
            format!("NVMe {heat}: {} ({})", nvme.ctrl, nvme.model)
        };
        let detail = format!("Temperature {temp}°C (warn {warn}°C, crit {crit}°C)");
        let tip = format!("{title}\n{detail}\nClick to inspect in Filesystem");
        out.push(Suggestion {
            key: format!("nvme-temp:{}", nvme.ctrl),
            severity,
            impact: if severity == Severity::High { 60 * GIB } else { 12 * GIB },
            icon: Icon::TriangleAlert,
            title,
            detail,
            figure: format!("{temp}°C"),
            tooltip: tip,
            click: ClickAction::SwitchTab {
                view: ProcessView::Filesystem,
                filter: String::new(),
            },
            trailing: None,
            cleanup: None,
            meta: SuggestionMeta {
                kind: "nvme_temp",
                nvme_ctrl: Some(nvme.ctrl.clone()),
                ..SuggestionMeta::default()
            },
        });
    }
    if fs_snap.kernel.swap.oom_kills_delta > 0 {
        let kills = fs_snap.kernel.swap.oom_kills_delta;
        let title = "Linux OOM killer triggered".to_owned();
        let detail = format!("{} killed since last sample due to memory exhaustion", plural(kills as usize, "process"));
        out.push(Suggestion {
            key: "kernel-oom".into(),
            severity: Severity::High,
            impact: 80 * GIB,
            icon: Icon::TriangleAlert,
            title: title.clone(),
            detail: detail.clone(),
            figure: format!("+{kills} OOM"),
            tooltip: format!("{title}\n{detail}\nClick to inspect Kernel I/O in Filesystem"),
            click: ClickAction::SwitchTab {
                view: ProcessView::Filesystem,
                filter: String::new(),
            },
            trailing: None,
            cleanup: None,
            meta: SuggestionMeta::of_kind("kernel_oom"),
        });
    }
    if let Some(mem_psi) = &fs_snap.kernel.psi_mem
        && (mem_psi.full_avg10 >= 5.0 || mem_psi.some_avg10 >= 25.0)
    {
        let severity = if mem_psi.full_avg10 >= 5.0 { Severity::High } else { Severity::Medium };
        let title = "Memory pressure (PSI)".to_owned();
        let detail = format!(
            "some {:.1}% · full {:.1}% (10s window)",
            mem_psi.some_avg10, mem_psi.full_avg10
        );
        out.push(Suggestion {
            key: "kernel-mem-psi".into(),
            severity,
            impact: if severity == Severity::High { 40 * GIB } else { 8 * GIB },
            icon: Icon::TriangleAlert,
            title: title.clone(),
            detail: detail.clone(),
            figure: format!("{:.0}%", mem_psi.some_avg10.max(mem_psi.full_avg10)),
            tooltip: format!("{title}\n{detail}\nClick to inspect Kernel I/O in Filesystem"),
            click: ClickAction::SwitchTab {
                view: ProcessView::Filesystem,
                filter: String::new(),
            },
            trailing: None,
            cleanup: None,
            meta: SuggestionMeta::of_kind("memory_psi"),
        });
    }
    let max_watches = fs_snap.kernel.vfs.inotify.max_user_watches;
    if max_watches > 0 && snapshot.inotify_watches > 0 {
        let pct = (snapshot.inotify_watches as f64 / max_watches as f64) * 100.0;
        if pct >= 70.0 {
            let severity = if pct >= 90.0 { Severity::High } else { Severity::Medium };
            let title = "High inotify watch usage".to_owned();
            let detail = format!(
                "Tracked processes hold {} watches across {} instances (limit {})",
                format_compact_count(snapshot.inotify_watches),
                snapshot.inotify_instances,
                format_compact_count(max_watches),
            );
            out.push(Suggestion {
                key: "kernel-inotify".into(),
                severity,
                impact: if severity == Severity::High { 30 * GIB } else { 6 * GIB },
                icon: Icon::TriangleAlert,
                title: title.clone(),
                detail: detail.clone(),
                figure: format!("{pct:.0}%"),
                tooltip: format!("{title}\n{detail}\nConsider raising fs.inotify.max_user_watches"),
                click: ClickAction::SwitchTab {
                    view: ProcessView::Filesystem,
                    filter: String::new(),
                },
                trailing: None,
                cleanup: None,
                meta: SuggestionMeta::of_kind("inotify"),
            });
        }
    }
    if let Some(wt) = &fs_snap.worktrees {
        if wt.prunable > 0 {
            let title = format!("{} ready to prune", plural(wt.prunable, "missing worktree"));
            let detail = format!("Across {}", plural(wt.repos.iter().filter(|r| r.prunable > 0).count(), "repository"));
            let tip = format!("{title}\n{detail}\nClick to open Filesystem and prune");
            out.push(Suggestion {
                key: "wt-ghosts".into(),
                severity: if wt.prunable >= 10 { Severity::Medium } else { Severity::Low },
                impact: (wt.prunable as u64) * 50 * MIB,
                icon: Icon::Scissors,
                title,
                detail,
                figure: format!("{} missing", wt.prunable),
                tooltip: tip,
                click: ClickAction::SwitchTab {
                    view: ProcessView::Filesystem,
                    filter: String::new(),
                },
                trailing: None,
                cleanup: None,
                meta: SuggestionMeta::of_kind("worktrees_prunable"),
            });
        }
        let mut archived_paths = Vec::new();
        let mut archived_repo: Option<&str> = None;
        for repo in &wt.repos {
            for item in &repo.worktrees {
                if item.exists && item.link.as_ref().is_some_and(|l| !l.is_active()) {
                    archived_paths.push(item.path.clone());
                    if archived_repo.is_none() {
                        archived_repo = Some(repo.path.as_str());
                    }
                }
            }
        }
        if !archived_paths.is_empty() {
            let count = archived_paths.len();
            let title = format!("{} of archived workspaces", plural(count, "worktree"));
            let detail = "Live git worktree checkouts whose linked workspace or agent is archived".to_owned();
            let cleanup = archived_repo
                .and_then(|repo| latest_agent_for_folder(state, repo))
                .map(|entry| {
                    make_prompt_offer(
                        entry,
                        "The agent may run `git worktree remove` on unused worktrees.".into(),
                        archived_worktrees_cleanup_prompt(&archived_paths),
                    )
                });
            out.push(Suggestion {
                key: "wt-archived".into(),
                severity: if count >= 5 { Severity::Medium } else { Severity::Low },
                impact: (count as u64) * 200 * MIB,
                icon: Icon::Archive,
                title: title.clone(),
                detail: detail.clone(),
                figure: format!("{count} live"),
                tooltip: format!("{title}\n{detail}\nClick to inspect worktrees in Filesystem"),
                click: ClickAction::SwitchTab {
                    view: ProcessView::Filesystem,
                    filter: "archived".to_owned(),
                },
                trailing: None,
                cleanup,
                meta: SuggestionMeta::of_kind("worktrees_archived"),
            });
        }
        if wt.stale_7d >= 5 {
            let title = format!("{} inactive >7d", plural(wt.stale_7d, "stale worktree"));
            let detail = format!("Across {}", plural(wt.repos_count, "repository"));
            out.push(Suggestion {
                key: "wt-stale-7d".into(),
                severity: if wt.stale_7d >= 20 { Severity::Medium } else { Severity::Low },
                impact: (wt.stale_7d as u64) * 100 * MIB,
                icon: Icon::FolderGit2,
                title: title.clone(),
                detail: detail.clone(),
                figure: format!("{} >7d", wt.stale_7d),
                tooltip: format!("{title}\n{detail}\nClick to inspect worktrees in Filesystem"),
                click: ClickAction::SwitchTab {
                    view: ProcessView::Filesystem,
                    filter: String::new(),
                },
                trailing: None,
                cleanup: None,
                meta: SuggestionMeta::of_kind("worktrees_stale"),
            });
        }
        if wt.loose_objects >= 50_000 {
            let title = format!("{} loose Git objects", format_compact_count(wt.loose_objects));
            let detail = "Run `git gc --auto` from the Filesystem tab on busy repositories".to_owned();
            let tip = format!("{title}\n{detail}\nClick to inspect repositories in Filesystem");
            out.push(Suggestion {
                key: "wt-loose-objects".into(),
                severity: if wt.loose_objects >= 100_000 { Severity::High } else { Severity::Medium },
                impact: wt.loose_objects * 4096,
                icon: Icon::FolderGit2,
                title,
                detail,
                figure: format_compact_count(wt.loose_objects),
                tooltip: tip,
                click: ClickAction::SwitchTab {
                    view: ProcessView::Filesystem,
                    filter: String::new(),
                },
                trailing: None,
                cleanup: None,
                meta: SuggestionMeta::of_kind("worktrees_loose_objects"),
            });
        }
    }

    if !remote {
        collect_agent_data_suggestions(state, &mut out);
    }

    out.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| b.impact.cmp(&a.impact))
            .then_with(|| a.title.cmp(&b.title))
    });
    out
}

/// Sessions cannot be made again, so none of these offers a prompt that removes them.
fn collect_agent_data_suggestions(state: &AppState, out: &mut Vec<Suggestion>) {
    let Some(listing) = state.agent_data.listing() else {
        return;
    };
    let gone = listing.items.iter().filter(|item| item.gone && item.kind == Kind::Session);
    let (mut count, mut bytes, mut folders) = (0, 0, HashSet::new());
    for item in gone {
        count += 1;
        bytes += item.bytes.unwrap_or(0);
        folders.insert(item.folder.as_deref());
    }
    if bytes >= GONE_SESSIONS_MIN {
        let title = "Sessions of deleted folders".to_owned();
        let detail = format!("{} from {}", plural(count, "session"), plural(folders.len(), "folder"));
        let tip = format!("{title}\n{detail}\nClick to show them in Agent data");
        out.push(Suggestion {
            key: "data-gone".into(),
            severity: Severity::Low,
            impact: bytes,
            icon: Icon::Unlink,
            title,
            detail,
            figure: format_memory(bytes),
            tooltip: tip,
            click: ClickAction::SwitchTab { view: ProcessView::AgentData, filter: GONE.to_owned() },
            trailing: None,
            cleanup: None,
            meta: SuggestionMeta::of_kind("agent_data_gone"),
        });
    }
    let is_large = |item: &&crate::agent_data::Item| item.bytes.is_some_and(|b| b >= LARGE_DATA_MIN);
    let mut large: Vec<_> = listing.items.iter().filter(is_large).collect();
    large.sort_by_key(|item| std::cmp::Reverse(item.bytes));
    for item in large.into_iter().take(MAX_LARGE_DATA) {
        let provider = provider_name(&state.providers, item.provider);
        let what = if item.kind == Kind::Session { "session" } else { "files" };
        let title = format!("Large {provider} {what}: {}", title_of(item));
        let detail = home_relative(Path::new(&item.path));
        let tip = format!("{title}\n{detail}\nClick to show it in Agent data");
        out.push(Suggestion {
            key: format!("data-large:{}", item.path),
            severity: Severity::Low,
            impact: item.bytes.unwrap_or(0),
            icon: Icon::for_provider(item.provider),
            title,
            detail,
            figure: format_memory(item.bytes.unwrap_or(0)),
            tooltip: tip,
            click: ClickAction::SwitchTab { view: ProcessView::AgentData, filter: item.path.clone() },
            trailing: Some(TrailingAction::CopyPath { path: item.path.clone(), tip: "Copy path" }),
            cleanup: None,
            meta: SuggestionMeta {
                kind: "agent_data_large",
                path: Some(item.path.clone()),
                ..SuggestionMeta::default()
            },
        });
    }
}

fn collect_scratch_suggestions(state: &AppState, listing: &Listing, out: &mut Vec<Suggestion>) {
    let scratch_warning = "The agent may delete these files from /tmp, /var/tmp, ~/.cache and scratch folders.";

    for group in &listing.groups {
        let count = group.entries.len();
        if count == 0 {
            continue;
        }
        match &group.owner {
            scratch::Owner::Workspace(id) => {
                let archived = !state.workspaces.contains_key(id)
                    && listing.workspaces.get(id).is_some_and(|w| w.archived);
                let title_name = state
                    .workspaces
                    .get(id)
                    .map(|w| w.title_across_projects().to_owned())
                    .or_else(|| listing.workspaces.get(id).map(|w| w.title.clone()))
                    .unwrap_or_else(|| id.clone());
                let target_agent = state
                    .agent_for_workspace(id)
                    .and_then(|aid| state.agents.get(&aid))
                    .or_else(|| {
                        listing
                            .workspaces
                            .get(id)
                            .and_then(|w| latest_agent_for_folder(state, &w.cwd))
                    });

                if archived && group.bytes >= ARCHIVED_SCRATCH_MIN {
                    let title = format!("Leftover scratch files: {title_name}");
                    let detail = format!("{} of an archived workspace", plural(count, "item"));
                    let figure = format_memory(group.bytes);
                    let tip = format!("{title}\n{detail}\nClick to show them in Scratch files");
                    let cleanup = target_agent.map(|entry| {
                        make_prompt_offer(
                            entry,
                            scratch_warning.into(),
                            scratch_cleanup_prompt(listing, group, &title_name),
                        )
                    });
                    out.push(Suggestion {
                        key: format!("scratch-archived:{id}"),
                        severity: if group.bytes >= 100 * MIB {
                            Severity::Medium
                        } else {
                            Severity::Low
                        },
                        impact: group.bytes,
                        icon: Icon::Folder,
                        title,
                        detail,
                        figure,
                        tooltip: tip,
                        click: ClickAction::SwitchTab {
                            view: ProcessView::Scratch,
                            filter: title_name,
                        },
                        trailing: None,
                        cleanup,
                        meta: SuggestionMeta {
                            kind: "scratch_archived",
                            workspace_id: Some(id.clone()),
                            owning_agent_id: target_agent.map(|a| a.snapshot.id.clone()),
                            ..SuggestionMeta::default()
                        },
                    });
                } else if !archived && group.bytes >= ACTIVE_SCRATCH_MIN {
                    let title = format!("Large scratch files: {title_name}");
                    let detail = format!("{} in /tmp, /var/tmp, ~/.cache and scratch folders", plural(count, "item"));
                    let figure = format_memory(group.bytes);
                    let tip = format!("{title}\n{detail}\nClick to show them in Scratch files");
                    let cleanup = target_agent.map(|entry| {
                        make_prompt_offer(
                            entry,
                            scratch_warning.into(),
                            scratch_cleanup_prompt(listing, group, &title_name),
                        )
                    });
                    out.push(Suggestion {
                        key: format!("scratch-large:{id}"),
                        severity: Severity::Low,
                        impact: group.bytes,
                        icon: Icon::Folder,
                        title,
                        detail,
                        figure,
                        tooltip: tip,
                        click: ClickAction::SwitchTab {
                            view: ProcessView::Scratch,
                            filter: title_name,
                        },
                        trailing: None,
                        cleanup,
                        meta: SuggestionMeta {
                            kind: "scratch_large",
                            workspace_id: Some(id.clone()),
                            owning_agent_id: target_agent.map(|a| a.snapshot.id.clone()),
                            ..SuggestionMeta::default()
                        },
                    });
                }
            }
            scratch::Owner::Folder(folder) if group.bytes >= ACTIVE_SCRATCH_MIN => {
                let label = project_label(state, folder);
                let title = format!("Large scratch files: {label}");
                let detail = format!(
                    "{} in {}",
                    plural(count, "item"),
                    home_relative(Path::new(folder))
                );
                let figure = format_memory(group.bytes);
                let tip = format!("{title}\n{detail}\nClick to show them in Scratch files");
                let cleanup = latest_agent_for_folder(state, folder).map(|entry| {
                    make_prompt_offer(
                        entry,
                        scratch_warning.into(),
                        scratch_cleanup_prompt(listing, group, &label),
                    )
                });
                out.push(Suggestion {
                    key: format!("scratch-folder:{folder}"),
                    severity: Severity::Low,
                    impact: group.bytes,
                    icon: Icon::Folder,
                    title,
                    detail,
                    figure,
                    tooltip: tip,
                    click: ClickAction::SwitchTab {
                        view: ProcessView::Scratch,
                        filter: label,
                    },
                    trailing: None,
                    cleanup,
                    meta: SuggestionMeta {
                        kind: "scratch_folder",
                        path: Some(folder.clone()),
                        ..SuggestionMeta::default()
                    },
                });
            }
            scratch::Owner::Unknown if group.bytes >= UNLINKED_SCRATCH_MIN => {
                let title = "Unlinked scratch files".to_owned();
                let detail = format!("{} that no agent named", plural(count, "item"));
                let figure = format_memory(group.bytes);
                let tip = format!("{title}\n{detail}\nClick to show them in Scratch files");
                out.push(Suggestion {
                    key: "scratch-unlinked".into(),
                    severity: Severity::Medium,
                    impact: group.bytes,
                    icon: Icon::Folder,
                    title,
                    detail,
                    figure,
                    tooltip: tip,
                    click: ClickAction::SwitchTab {
                        view: ProcessView::Scratch,
                        filter: "Not linked".to_owned(),
                    },
                    trailing: None,
                    cleanup: None,
                    meta: SuggestionMeta::of_kind("scratch_unlinked"),
                });
            }
            _ => {}
        }
    }
}

/// `looking` says that some of it is still being read. `order` keeps the keys of the rows as they
/// were last shown.
pub fn show_suggestions(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    filter: &str,
    looking: bool,
    confirming: &mut Option<(u32, u64)>,
    order: &mut Vec<String>,
) -> Option<Action> {
    let query = filter.trim().to_lowercase();
    let mut suggestions = collect_suggestions(state);
    suggestions.retain(|s| {
        let mut texts = [&s.title, &s.detail, &s.figure].into_iter();
        texts.any(|text| text.to_lowercase().contains(&query))
    });

    if suggestions.is_empty() {
        *confirming = None;
        let (title, detail) = if !query.is_empty() {
            ("No matching suggestions", "Try a project, a process or a unit.")
        } else if looking {
            ("Nothing found yet", "Still looking through folders and files.")
        } else if state.is_remote_resources() {
            ("Nothing to clean up", "Leftover processes, a full disk and a hot drive show up here.")
        } else {
            (
                "Nothing to clean up",
                "Leftover processes, broken units, a full disk and large files of agents show up here.",
            )
        };
        empty_state(ui, p, Icon::CircleCheck, title, detail, None);
        return None;
    }

    // The figures change all the time, which must not move the rows under the pointer.
    if ui.rect_contains_pointer(ui.available_rect_before_wrap()) {
        let rank: HashMap<&str, usize> = order
            .iter()
            .enumerate()
            .map(|(idx, key)| (key.as_str(), idx))
            .collect();
        suggestions.sort_by_key(|s| rank.get(s.key.as_str()).copied().unwrap_or(usize::MAX));
    }
    *order = suggestions.iter().map(|s| s.key.clone()).collect();

    let mut action = None;
    let mut still_asking = false;
    let card_radius = if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        4
    } else {
        7
    };
    list_card(ui, p, |ui| {
        let end = suggestions.len() - 1;
        for (i, item) in suggestions.iter().enumerate() {
            if i > 0 {
                let (line_rect, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::empty());
                if ui.is_rect_visible(line_rect) {
                    paint_hairline(ui, p, line_rect);
                }
            }
            let corners = (if i == 0 { card_radius } else { 0 }, if i == end { card_radius } else { 0 });
            let asked = matches!(
                item.trailing,
                Some(TrailingAction::EndProcess { pid, started, .. }) if *confirming == Some((pid, started))
            );
            still_asking |= asked;
            action = show_suggestion(ui, p, item, corners, asked).or(action.take());
        }
    });
    if !still_asking {
        *confirming = None;
    }
    action
}

/// `asked` says that the button to end the process waits for its second click.
fn show_suggestion(
    ui: &mut Ui,
    p: &Palette,
    item: &Suggestion,
    (top, bottom): (u8, u8),
    asked: bool,
) -> Option<Action> {
    let size = Vec2::new(ui.available_width(), ui_row(ROW_H));
    let (rect, slot) = ui.allocate_exact_size(size, Sense::empty());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let id = slot.id.with(&item.key);
    let resp = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let child_focused = ui.memory(|m| {
        m.has_focus(id.with("end"))
            || m.has_focus(id.with("end").with("confirm"))
            || m.has_focus(id.with("copy"))
            || m.has_focus(id.with("cleanup"))
    });
    let hovered = resp.has_focus() || child_focused || ui.rect_contains_pointer(rect);
    let radius = CornerRadius { nw: top, ne: top, sw: bottom, se: bottom };
    paint_hover(ui, p, id, rect, radius, hovered);
    paint_focus_ring(ui, p, rect, &resp);
    let mut action = resp.clicked().then(|| match &item.click {
        ClickAction::OpenLocalDaemonSettings => Action::OpenLocalDaemonSettings,
        ClickAction::OpenAgent(agent_id) => Action::Open(agent_id.clone()),
        ClickAction::SwitchTab { view, filter } => Action::SwitchView(*view, filter.clone()),
    });

    let action_w = ui_row(ACTION_W);
    let buttons_w = ui_row(BUTTONS_W);
    let cy = rect.center().y;
    let row_bg = if hovered {
        p.surface1.blend(super::widgets::hover_fill(p))
    } else {
        p.surface1
    };
    let tint = item
        .severity
        .tone()
        .map_or(p.foreground_muted, |tone| p.status_text(tone.color(p), row_bg));
    paint_icon(ui, item.icon, Pos2::new(rect.left() + 24.0, cy), 16.0, tint);

    match &item.trailing {
        Some(TrailingAction::EndProcess { pid, started, name, has_children }) if hovered || asked => {
            if end_button(ui, p, rect, asked, *has_children, id.with("end")) {
                action = Some(if asked {
                    Action::End(*pid, name.clone())
                } else {
                    Action::Confirm(*pid, *started)
                });
            }
        }
        Some(TrailingAction::CopyPath { path, tip }) if hovered => {
            let center = Pos2::new(rect.right() - action_w * 0.5, cy);
            let copy = copy_icon(ui, id, tip).small();
            if copy.show_at(ui, p, center, id.with("copy")).clicked() {
                write_clipboard_text(ui.ctx(), path);
                mark_copied(ui, id);
            }
        }
        _ => {}
    }
    if let Some(offer) = item.cleanup.as_ref().filter(|_| !asked) {
        let slot_offset = if item.trailing.is_some() { 1.5 } else { 0.5 };
        let center = Pos2::new(rect.right() - action_w * slot_offset, cy);
        let tip = format!("Ask {} to clean up", offer.agent_title);
        let button = IconButton::new(Icon::BrushCleaning, &tip).small();
        if button.show_at(ui, p, center, id.with("cleanup")).clicked() {
            action = Some(Action::AskCleanup(offer.clone()));
        }
    }

    let at = Pos2::new(rect.right() - buttons_w, cy);
    let font = ui_font(Weight::Regular, 12.0);
    let name_left = rect.left() + 40.0;
    let figure_w = if item.figure.is_empty() {
        0.0
    } else {
        cached_no_wrap_galley(ui.painter(), &item.figure, font.clone(), Color32::PLACEHOLDER)
            .size()
            .x
    };
    // Narrow windows prioritize title width over the right-hand figure.
    let show_figure = !item.figure.is_empty()
        && rect.width() >= ui_row(280.0)
        && (at.x - figure_w - 16.0 - name_left) >= ui_row(96.0);
    let name_right = if show_figure {
        let figure = paint_cached_text(
            ui.painter(),
            at,
            Align2::RIGHT_CENTER,
            &item.figure,
            font.clone(),
            tint,
        );
        figure.left() - 16.0
    } else {
        at.x
    };
    let names = (item.title.as_str(), item.detail.as_str());
    paint_name(ui, p, name_left, cy, name_right, names, Weight::Medium);

    resp.widget_info(|| {
        let label = if item.key == "btrfs-cow" {
            format!("{}\nOpen {}", item.tooltip, item.figure)
        } else {
            format!("{}, {}", item.title, item.figure)
        };
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label)
    });
    text_tooltip(resp, p, &item.tooltip, font);
    action
}

/// Shows the prompt before it is sent. `behavior` says what sending does to a running turn.
pub fn show_cleanup_confirm_modal(
    ctx: &egui::Context,
    p: &Palette,
    behavior: SendBehavior,
    pending: &mut Option<PendingCleanupPrompt>,
) -> Option<Action> {
    const WIDTH: f32 = 560.0;
    let offer = pending.as_mut()?;
    let filled = !offer.prompt.trim().is_empty();
    let confirm = TextButton::new(ButtonKind::Primary, "Send prompt").enabled(filled);
    let answer = confirm_dialog(
        ctx,
        p,
        "cleanup_confirm",
        ui_row(WIDTH),
        "Ask an agent to clean up?",
        |ui| {
            let to = if offer.project_label.trim().is_empty() {
                format!("To {}", offer.agent_title)
            } else {
                format!("To {} in {}", offer.agent_title, offer.project_label)
            };
            ui.add(egui::Label::new(muted(p, to)).wrap());
            ui.add_space(10.0);
            let mut warning = offer.warning.clone();
            if offer.agent_running {
                let effect = match behavior {
                    SendBehavior::Steer => "joins its running turn",
                    SendBehavior::Queue => "waits for its turn to finish",
                    SendBehavior::Interrupt => "cancels its running turn",
                };
                warning = format!("{warning}\nIt is working now, and the prompt {effect}.");
            }
            notice(ui, p, Icon::TriangleAlert, Tone::Warning, &warning);
            ui.add_space(8.0);
            let width = ui.available_width();
            let field = growing_field(ui, p, "cleanup_prompt", &mut offer.prompt, "Prompt", width);
            field.widget_info(|| WidgetInfo::labeled(Role::TextInput, ui.is_enabled(), "Cleanup prompt"));
        },
        confirm,
    );

    match answer {
        Some(true) => {
            let offer = pending.take()?;
            Some(Action::SendPrompt { agent_id: offer.agent_id, prompt: offer.prompt })
        }
        Some(false) => {
            *pending = None;
            None
        }
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::fs_stats::{FsDetail, FsHealth, FsSpace};
    use crate::processes::{DiskSpace, DiskUse};
    use crate::protocol::{AgentSnapshot, ServerInfo};
    use crate::state::{AgentEntry, ConnectionState};
    use crate::theme::ThemeKind;
    use crate::units::unit;

    fn test_state() -> AppState {
        let text = fastframe_text::detect();
        AppState::new(
            "ws://127.0.0.1:1/ws".into(),
            None,
            ThemeKind::PaseoDark,
            text,
            None,
            AppConfig::default(),
        )
    }

    fn test_mount(mount: &str, fstype: &str) -> MountedFs {
        MountedFs {
            id: mount.into(),
            mount_point: mount.into(),
            extra_mounts: Vec::new(),
            fstype: fstype.into(),
            source: String::new(),
            options: Vec::new(),
            read_only: false,
            space: None,
            device_rate: None,
            health: FsHealth::ok("Healthy", ""),
            detail: FsDetail::Generic,
        }
    }

    #[test]
    fn btrfs_mount_adds_a_cow_suggestion() {
        let mut state = test_state();
        state.fs_stats.snapshot.filesystems = vec![test_mount("/worktrees", "BTRFS")];
        let items = collect_suggestions(&state);
        let item = items.iter().find(|item| item.key == "btrfs-cow").unwrap();
        assert_eq!(item.detail, "/worktrees");
        assert!(item.tooltip.contains("chattr +C"));
        assert!(matches!(item.click, ClickAction::OpenLocalDaemonSettings));
    }

    #[test]
    fn other_filesystems_do_not_add_a_btrfs_cow_suggestion() {
        let mounts = ["ext4", "tmpfs", "xfs", "apfs", "ntfs"]
            .map(|fstype| test_mount("/data", fstype));
        assert!(btrfs_cow_suggestion(&mounts, false).is_none());
    }

    #[test]
    fn btrfs_cow_suggestion_lists_unique_mounts_and_subvolumes() {
        let mut root = test_mount("/", "btrfs");
        root.extra_mounts = vec!["/worktrees".into(), "/home".into()];
        let mounts = [test_mount("/worktrees", "btrfs"), test_mount("/tmp", "tmpfs"), root];
        let item = btrfs_cow_suggestion(&mounts, true).unwrap();
        assert_eq!(item.detail, "/, /home, /worktrees");
        assert!(matches!(item.click, ClickAction::SwitchTab { view: ProcessView::Filesystem, .. }));
    }

    fn proc_info(pid: u32, owner: Owner, cpu: f32, memory: u64) -> ProcessInfo {
        ProcessInfo {
            pid,
            parent: 1,
            started: 100,
            started_at: 0,
            name: format!("worker-{pid}"),
            args: format!("worker-{pid} --run"),
            owner,
            cpu,
            memory,
            disk: DiskUse::default(),
            net: crate::processes::NetUse::default(),
            gpu: 0.0,
            vram: 0,
            live_cwd: None,
            listening_ports: Vec::new(),
            active_connections: Vec::new(),
            open_scratch_paths: Vec::new(),
            threads: 0,
            open_fds: 0,
        }
    }

    #[test]
    fn a_remote_host_offers_nothing_that_would_act_on_this_computer() {
        let mut state = test_state();
        state.processes.snapshot.cores = 8;
        let owner = Owner::Agent { id: "gone".into(), cwd: None, workspace: None };
        state.processes.snapshot.processes = vec![proc_info(41, owner, 120.0, GIB)];
        state.processes.snapshot.space = Some(DiskSpace { total: 100 * GIB, free: 4 * GIB });
        state.units.set(vec![unit("web.service", "/w/app", UnitState::Failed)]);

        let here = collect_suggestions(&state);
        assert!(here.iter().any(|s| matches!(s.trailing, Some(TrailingAction::EndProcess { .. }))));
        assert!(here.iter().any(|s| s.key.starts_with("unit:")));

        state.connection = ConnectionState::Connected(ServerInfo {
            hostname: "another-computer".into(),
            ..Default::default()
        });
        assert!(state.is_remote_resources());
        let there = collect_suggestions(&state);
        assert_eq!(there.len(), 2, "the process and the disk");
        assert!(there.iter().all(|s| s.trailing.is_none()));
        let disk = there.iter().find(|s| s.key == "disk-pressure").expect("a row for the disk");
        assert!(matches!(disk.click, ClickAction::SwitchTab { view: ProcessView::Filesystem, .. }));
    }

    #[test]
    fn a_full_disk_is_listed_once() {
        let mut state = test_state();
        state.processes.snapshot.space = Some(DiskSpace { total: 100 * GIB, free: 4 * GIB });
        let mount = |id: &str, total: u64, health: FsHealth| MountedFs {
            id: id.into(),
            mount_point: id.into(),
            extra_mounts: Vec::new(),
            fstype: "ext4".into(),
            source: String::new(),
            options: Vec::new(),
            read_only: false,
            space: Some(FsSpace { total_bytes: total, used_bytes: total / 100 * 96, ..Default::default() }),
            device_rate: None,
            health,
            detail: FsDetail::Generic,
        };
        state.fs_stats.snapshot.filesystems = vec![
            mount("/", 100 * GIB, FsHealth::crit("Full", "96% space used")),
            mount("/broken", 100 * GIB, FsHealth::crit("Degraded", "1 pool device missing")),
            mount("/data", 50 * GIB, FsHealth::crit("Full", "96% space used")),
        ];
        let keys: Vec<_> = collect_suggestions(&state).into_iter().map(|s| s.key).collect();
        assert_eq!(keys, ["disk-pressure", "fs-health:/broken", "fs-health:/data"]);
    }

    #[test]
    fn surfaces_leftover_and_idle_agent_processes_and_skips_normal_active_ones() {
        let mut state = test_state();
        state.processes.snapshot.cores = 8;
        state.processes.snapshot.total_memory = 32 * GIB;

        let idle_snap = AgentSnapshot {
            id: "a-idle".into(),
            cwd: "/w/app".into(),
            status: "idle".into(),
            title: Some("Idle agent".into()),
            ..Default::default()
        };
        let active_snap = AgentSnapshot {
            id: "a-run".into(),
            cwd: "/w/app".into(),
            status: "running".into(),
            title: Some("Active agent".into()),
            ..Default::default()
        };
        state
            .agents
            .insert("a-idle".into(), AgentEntry::from_snapshot(idle_snap, None));
        state
            .agents
            .insert("a-run".into(), AgentEntry::from_snapshot(active_snap, None));

        state.processes.snapshot.processes = vec![
            proc_info(
                10,
                Owner::Agent {
                    id: "archived".into(),
                    cwd: Some("/w/old".into()),
                    workspace: None,
                },
                120.0,
                200 * MIB,
            ),
            proc_info(
                11,
                Owner::Agent {
                    id: "a-idle".into(),
                    cwd: Some("/w/app".into()),
                    workspace: None,
                },
                80.0,
                700 * MIB,
            ),
            proc_info(
                12,
                Owner::Agent {
                    id: "a-run".into(),
                    cwd: Some("/w/app".into()),
                    workspace: None,
                },
                80.0,
                300 * MIB,
            ),
        ];

        let items = collect_suggestions(&state);
        let keys: Vec<&str> = items.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, vec!["leftover:10:100", "idle:a-idle:11:100"]);
        assert_eq!(items[0].severity, Severity::High);
        assert_eq!(items[1].severity, Severity::Medium);
        let offer = items[1].cleanup.as_ref().expect("idle process offers prompt");
        assert_eq!(offer.agent_id, "a-idle");
        assert!(offer.prompt.contains("PID 11"));
    }

    #[test]
    fn surfaces_sessions_of_deleted_folders_and_large_agent_data_without_a_prompt() {
        use crate::agent_data::{Known, item};
        let mut state = test_state();
        let items = vec![
            item(Kind::Session, "codex", "s1", Some("/w/deleted"), 3 * GIB),
            item(Kind::Session, "claude", "s2", Some("/w/deleted"), MIB),
            item(Kind::Other, "codex", "history.sqlite", None, 9 * GIB),
            item(Kind::Other, "codex", "cache", None, GIB),
        ];
        state.agent_data.set(items, &Known::default());
        let items = collect_suggestions(&state);
        let keys: Vec<&str> = items.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, ["data-large:/data/history.sqlite", "data-gone", "data-large:/data/s1"]);
        assert_eq!(items[1].detail, "2 sessions from 1 folder");
        assert!(items.iter().all(|s| s.cleanup.is_none()));
        let find = |filter: &str| match &items[0].click {
            ClickAction::SwitchTab { view, filter: set } => *view == ProcessView::AgentData && set == filter,
            _ => false,
        };
        assert!(find("/data/history.sqlite"));
    }

    #[test]
    fn surfaces_disk_pressure_large_folders_broken_units_and_cleanup_prompts() {
        let mut state = test_state();
        state.processes.snapshot.cores = 8;
        state.processes.snapshot.space = Some(DiskSpace {
            total: 100 * GIB,
            free: 4 * GIB,
        });

        let snap = AgentSnapshot {
            id: "a1".into(),
            cwd: "/w/huge".into(),
            status: "idle".into(),
            title: Some("Huge repo".into()),
            ..Default::default()
        };
        state
            .agents
            .insert("a1".into(), AgentEntry::from_snapshot(snap, None));
        state.folder_sizes.set(&[("/w/huge", 25 * GIB)]);
        state.units.set(vec![
            unit("ok.service", "/w/huge", UnitState::Running),
            unit("bad.service", "/w/huge", UnitState::Failed),
        ]);

        let items = collect_suggestions(&state);
        assert!(items.iter().any(|s| s.key == "disk-pressure" && s.severity == Severity::High));
        let bad_unit = items
            .iter()
            .find(|s| s.key == "unit:false:bad.service" && s.severity == Severity::High)
            .expect("broken unit suggested");
        assert!(bad_unit.cleanup.as_ref().is_some_and(|c| c.prompt.contains("bad.service")));
        assert!(!items.iter().any(|s| s.key.contains("ok.service")));

        let folder_item = items
            .iter()
            .find(|s| s.key == "folder:/w/huge" && s.severity == Severity::Low)
            .expect("large folder suggested");
        let offer = folder_item.cleanup.as_ref().expect("large folder offers cleanup prompt");
        assert_eq!(offer.agent_id, "a1");
        assert!(offer.prompt.contains("/w/huge"));
    }

    #[test]
    fn workspace_cache_dirs_hits_keys_all_inputs_expires_and_bounds_entries() {
        WORKSPACE_CACHE_DIRS.with(|c| c.borrow_mut().clear());
        let t0 = Instant::now();
        let mut probes = 0usize;
        let first = cached_workspace_cache_dirs_with(
            "/w/repo",
            Some("/home/a".into()),
            None,
            t0,
            |_| {
                probes += 1;
                vec!["target".into()]
            },
        );
        assert_eq!(first, ["target"]);
        assert_eq!(probes, 1);

        // Same key within TTL hits cache.
        let hit = cached_workspace_cache_dirs_with(
            "/w/repo",
            Some("/home/a".into()),
            None,
            t0 + Duration::from_secs(2),
            |_| {
                probes += 1;
                vec!["should-not-run".into()]
            },
        );
        assert_eq!(hit, ["target"]);
        assert_eq!(probes, 1);

        // Changing HOME or CARGO_TARGET_DIR misses cache.
        let diff_home = cached_workspace_cache_dirs_with(
            "/w/repo",
            Some("/home/b".into()),
            None,
            t0 + Duration::from_secs(2),
            |_| {
                probes += 1;
                vec!["node_modules".into()]
            },
        );
        assert_eq!(diff_home, ["node_modules"]);
        assert_eq!(probes, 2);

        let diff_target = cached_workspace_cache_dirs_with(
            "/w/repo",
            Some("/home/a".into()),
            Some("/tmp/cargo-target".into()),
            t0 + Duration::from_secs(2),
            |_| {
                probes += 1;
                vec!["dist".into()]
            },
        );
        assert_eq!(diff_target, ["dist"]);
        assert_eq!(probes, 3);

        // Expiring TTL refreshes the entry.
        let expired = cached_workspace_cache_dirs_with(
            "/w/repo",
            Some("/home/a".into()),
            None,
            t0 + WORKSPACE_CACHE_TTL + Duration::from_secs(1),
            |_| {
                probes += 1;
                vec!["refreshed".into()]
            },
        );
        assert_eq!(expired, ["refreshed"]);
        assert_eq!(probes, 4);

        // Cache stays bounded at WORKSPACE_CACHE_MAX_ENTRIES.
        let base = t0 + WORKSPACE_CACHE_TTL + Duration::from_secs(2);
        for i in 0..(WORKSPACE_CACHE_MAX_ENTRIES + 12) {
            cached_workspace_cache_dirs_with(
                &format!("/w/repo-{i}"),
                None,
                None,
                base + Duration::from_millis(i as u64),
                |_| vec![],
            );
        }
        let len = WORKSPACE_CACHE_DIRS.with(|c| c.borrow().len());
        assert!(len <= WORKSPACE_CACHE_MAX_ENTRIES, "cache exceeded bound: {len}");
    }

    #[test]
    fn cleanup_modal_handles_empty_project_label_and_narrow_viewports() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let mut pending = Some(PendingCleanupPrompt {
            agent_id: "a1".into(),
            agent_title: "Cleanup Helper".into(),
            project_label: String::new(),
            agent_running: true,
            warning: "The agent may delete scratch files.".into(),
            prompt: "Clean up old caches.".into(),
        });
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 500.0))),
                ..Default::default()
            },
            |ui| {
                show_cleanup_confirm_modal(ui.ctx(), &p, SendBehavior::Queue, &mut pending);
            },
        );
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        out.drop_without_applying_deltas();
        assert!(texts.iter().any(|t| t == "To Cleanup Helper"), "{texts:?}");
        assert!(!texts.iter().any(|t| t.contains("To Cleanup Helper in")), "{texts:?}");
    }
}
