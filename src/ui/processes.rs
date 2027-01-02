//! Local agent process list and resource costs.

mod details;

pub(crate) use details::{command_line, show_process_details, show_process_details_with_parent};

use crate::clipboard::write_clipboard_text;
use crate::cpu_limit::{self, CpuLimit, DEFAULT_PERCENT, Group};
use crate::display::{error_text, home_relative, plural, provider_name};
use crate::flow;
use crate::folder_sizes::{FolderSize, workspace_folders};
use crate::gpu::{GpuInfo, summary_utilization, summary_vram};
use crate::icons::Icon;
use crate::motion;
use crate::port_forward::{PortForwardDirection, PortForwardStatus, PortForwardSummary};
#[cfg(target_os = "linux")]
use crate::io_throttle::{IoThrottleMode, IoThrottler, ThrottleLevel};
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use crate::processes::ProcessPriority;
use crate::processes::qos::{self, DecisionKind, Priority, QosEvent};
use crate::processes::{
    DiskSpace, DiskUse, NetUse, Owner, PERF_HISTORY_LEN, PerfSample, ProcessInfo,
    ROW_SPARKLINE_LEN,
};
use crate::sidebar_tree::{identity_initial, project_location};
use crate::state::{AgentEntry, AppState, ConnectionState};
use crate::theme::{Palette, identity_color, ui_font, ui_mono, ui_row};
use crate::toast::Toast;
use crate::ui::agent_data::{AgentDataPage, agent_progress_text, show_agent_data};
use crate::ui::fs_stats::{
    FsPage, GraphSeries, GraphWindow, ScrubHit, format_scrub_age, paint_area_graph,
    paint_area_graph_scrubbable, show_filesystem,
};
use crate::ui::plugins::{PAGE_WIDTH, list_card};
use crate::ui::scratch::{ScratchPage, prepare_scratch, progress_text, show_scratch};
use crate::ui::settings::{row_rule, section_gap, section_heading, setting_row, slider};
use crate::ui::suggestions::{PendingCleanupPrompt, show_cleanup_confirm_modal, show_suggestions};
use crate::ui::timeline::show_unconnected;
use crate::ui::units::show_units;
use crate::ui::widgets::{
    ButtonKind, IconButton, TextButton, Tone, card, clicked_alone, empty_state, fact_row, first_baseline, hover_fill,
    notice, toggle_switch,
    CONTROL_HEIGHT, FxHasher, cached_no_wrap_galley, muted, neutral_fill, page, page_header, paint_cached_text,
    paint_focus_ring, paint_hairline, paint_hover, paint_disclosure, paint_icon, paint_meter,
    paint_project_icon, paint_spinner, paint_status_indicator, paint_truncated_text,
    paint_vertical_rule, paint_waiting_ring, pointer_in, row_galley_top, search_field, segmented_control, selected_fill, text_tooltip,
    tooltip, truncated_galley, MenuRow, context_menu, has_open_menu, menu_caption, menu_note, menu_row, menu_separator,
    submenu_row, FieldStyle, SelectStyle, TILE_GAP, TILE_PAD, select, text_field,
};
use egui::emath::GuiRounding as _;
use crate::win2k;
use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use fastframe_fonts::Weight;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash as _, Hasher as _};
use std::path::Path;
use std::time::Duration;

pub const ROW_HEIGHT: f32 = 30.0;
const INDENT: f32 = 20.0;
pub const FIRST_CHEVRON_X: f32 = 18.0;
const ACTION_W: f32 = 36.0;
const FOLD_HOLD_SECONDS: f64 = 0.45;
const PID_W: f32 = 76.0;
const COMPACT_PID_W: f32 = 58.0;
/// The memory, disk, and network columns.
const FIGURE_W: f32 = 84.0;
const COMPACT_FIGURE_W: f32 = 74.0;
const GPU_W: f32 = 58.0;
const COMPACT_GPU_W: f32 = 48.0;
const VRAM_W: f32 = 78.0;
const COMPACT_VRAM_W: f32 = 66.0;
/// The bar in front of the CPU figure.
const BAR_W: f32 = 56.0;
const COMPACT_BAR_W: f32 = 44.0;
/// The CPU column without its bar.
const NARROW_CPU_W: f32 = 64.0;
const COMPACT_CPU_W: f32 = 52.0;
/// What each column gives up in a narrow list, so that names stay readable.
const TIGHTER_BY: f32 = 14.0;
/// What the spinner beside the tabs takes with the gap before it.
const SPINNER_ROOM: f32 = 24.0;
/// Placeholder shown when an optional metric has no sample or zero value.
const NO_VALUE: &str = "-";
/// Maximum cached workspace directory-hint entries retained across frames.
const MAX_CACHE_DIR_HINTS: usize = 256;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortColumn {
    Name,
    #[default]
    Cpu,
    Memory,
    Gpu,
    Vram,
    Disk,
    Network,
    Pid,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessView {
    #[default]
    Running,
    Folders,
    Filesystem,
    Units,
    Scratch,
    AgentData,
    Suggestions,
    AutoOptimize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourceMode {
    Simple,
    #[default]
    Standard,
    Expert,
}

impl ResourceMode {
    fn tabs(self, local: bool, remote: bool, wide: bool) -> Vec<(ProcessView, &'static str)> {
        let mut tabs = vec![(ProcessView::Running, "Running")];
        if self != Self::Simple {
            if local {
                tabs.push((ProcessView::Folders, if wide { "Disk space" } else { "Disk" }));
            }
            if local || remote {
                tabs.push((ProcessView::Filesystem, if wide { "Filesystem" } else { "FS" }));
            }
        }
        if self == Self::Expert {
            if local && cfg!(any(target_os = "linux", target_os = "macos", windows)) {
                let label = if cfg!(target_os = "macos") {
                    if wide { "Launch agents" } else { "Agents" }
                } else if cfg!(windows) {
                    if wide { "Tasks & services" } else { "Tasks" }
                } else if wide {
                    "Systemd units"
                } else {
                    "Units"
                };
                tabs.push((ProcessView::Units, label));
            }
            if local {
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                tabs.push((ProcessView::Scratch, if wide { "Scratch files" } else { "Scratch" }));
                tabs.push((ProcessView::AgentData, if wide { "Agent data" } else { "Data" }));
            }
            if local || remote {
                tabs.push((ProcessView::Suggestions, "Suggestions"));
            }
        }
        tabs
    }
}

/// Outer corner radius of cards/tiles, matching [`list_card`] across classic and modern themes.
const fn card_radius(p: &Palette) -> u8 {
    if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        4
    } else {
        8
    }
}

/// Inner corner radius of edge-to-edge rows inside [`list_card`].
const fn card_inner_radius(p: &Palette) -> u8 {
    if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        3
    } else {
        7
    }
}

/// Corner radius for inline pills, chips, bars, and charts across themes.
const fn chip_radius(p: &Palette, modern: u8) -> u8 {
    if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        if modern < 3 { modern } else { 3 }
    } else {
        modern
    }
}

/// Keys every input read by [`ProcessPage::ensure_fresh`] so cached rows never go stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProcessCacheKey {
    revision: u64,
    nested_workspaces: bool,
    agents_len: usize,
    agents_hash: u64,
    column: SortColumn,
    reversed: bool,
    agents_open: bool,
    fold_depth: Option<u8>,
    filter_hash: u64,
    toggled_hash: u64,
}

impl ProcessCacheKey {
    fn from(page: &ProcessPage, state: &AppState) -> Self {
        let mut filter_hasher = FxHasher::default();
        page.filter.trim().hash(&mut filter_hasher);
        let mut toggled_xor = 0_u64;
        let mut toggled_sum = 0_u64;
        for entry in &page.toggled {
            let mut entry_hasher = FxHasher::default();
            entry.hash(&mut entry_hasher);
            let value = entry_hasher.finish();
            toggled_xor ^= value;
            toggled_sum = toggled_sum.wrapping_add(value);
        }
        let mut toggled_hasher = FxHasher::default();
        page.toggled.len().hash(&mut toggled_hasher);
        toggled_xor.hash(&mut toggled_hasher);
        toggled_sum.hash(&mut toggled_hasher);

        let mut agents_xor = 0_u64;
        let mut agents_sum = 0_u64;
        for (id, entry) in &state.agents {
            let mut item = FxHasher::default();
            id.hash(&mut item);
            entry.snapshot.display_title().hash(&mut item);
            entry.project_label.hash(&mut item);
            entry.snapshot.cwd.hash(&mut item);
            entry.project.as_ref().and_then(|p| p.id.as_deref()).hash(&mut item);
            let value = item.finish();
            agents_xor ^= value;
            agents_sum = agents_sum.wrapping_add(value);
        }
        let mut agents_hasher = FxHasher::default();
        agents_xor.hash(&mut agents_hasher);
        agents_sum.hash(&mut agents_hasher);

        Self {
            revision: state.processes.revision,
            nested_workspaces: state.use_builtin_nested_workspaces(),
            agents_len: state.agents.len(),
            agents_hash: agents_hasher.finish(),
            column: page.column,
            reversed: page.reversed,
            agents_open: page.agents_open,
            fold_depth: page.fold_depth,
            filter_hash: filter_hasher.finish(),
            toggled_hash: toggled_hasher.finish(),
        }
    }
}

/// View state of the page, with the rows laid out for the last sample.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProcessPage {
    view: ProcessView,
    mode: ResourceMode,
    #[serde(skip)]
    summary_selection: Option<&'static str>,
    filter: String,
    column: SortColumn,
    /// Reverse of natural sort (names A-Z, numbers descending).
    reversed: bool,
    agents_open: bool,
    fold_depth: Option<u8>,
    /// Rows folded the other way than their default.
    toggled: HashSet<String>,
    /// The process whose end button waits for a second click.
    #[serde(skip)]
    confirming: Option<(u32, u64)>,
    #[serde(skip)]
    rows: Vec<Row>,
    /// What each project uses without the projects inside it, whether its row is folded or not.
    #[serde(skip)]
    shares: Vec<ResourceShare>,
    #[serde(skip)]
    max_depth: u8,
    #[serde(skip)]
    built_from: Option<ProcessCacheKey>,
    #[cfg(test)]
    #[serde(skip)]
    rebuilds: usize,
    #[serde(skip)]
    scratch: ScratchPage,
    #[serde(skip)]
    agent_data: AgentDataPage,
    #[serde(skip)]
    fs: FsPage,
    #[serde(skip)]
    storage: super::storage::StoragePage,
    #[serde(skip)]
    ui_rev: u64,
    #[serde(skip)]
    pending_prompt: Option<PendingCleanupPrompt>,
    /// The filter that a suggestion set when it opened another tab.
    #[serde(skip)]
    jump_filter: Option<String>,
    /// The suggestions as they were last shown.
    #[serde(skip)]
    suggested: Vec<String>,
    /// Cached zero-walk build/cache directory names detected inside each workspace folder.
    #[serde(skip)]
    cache_dir_hints: HashMap<String, Vec<String>>,
    /// Key of the leaf process row whose inline inspector drawer is open.
    #[serde(skip)]
    inspected: Option<String>,
    #[serde(skip)]
    qos_filter: QosFilter,
}

impl ProcessPage {
    pub(crate) fn manager_database(state: &mut AppState, ctx: &egui::Context, refresh: bool) -> serde_json::Value {
        let mut storage = std::mem::take(&mut state.process_page.storage);
        storage.poll(ctx, state, refresh, state.process_page.is_database_open());
        let data = storage.manager_summary();
        state.process_page.storage = storage;
        data
    }

    pub const fn view(&self) -> ProcessView {
        self.view
    }

    pub fn set_view(&mut self, view: ProcessView) {
        if self.view != view {
            self.view = view;
            self.ui_rev = self.ui_rev.wrapping_add(1);
        }
    }

    pub const fn has_prompt(&self) -> bool {
        self.pending_prompt.is_some()
    }

    /// Closes the details of a figure. False if none were open.
    pub fn step_back(&mut self) -> bool {
        self.summary_selection.take().is_some()
    }

    pub fn is_database_open(&self) -> bool {
        self.summary_selection == Some(DATABASE_TILE)
    }

    /// Fast hash of the local state of the Resources view: its retained pre-tessellated frame
    /// replays (>1M FPS) until an interaction changes it.
    pub fn state_hash(&self) -> u64 {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = crate::ui::widgets::FxHasher::default();
        (self.view as u8).hash(&mut h);
        (self.mode as u8).hash(&mut h);
        self.filter.hash(&mut h);
        self.summary_selection.hash(&mut h);
        (self.column as u8).hash(&mut h);
        self.reversed.hash(&mut h);
        self.agents_open.hash(&mut h);
        self.fold_depth.hash(&mut h);
        self.toggled.len().hash(&mut h);
        self.ui_rev.hash(&mut h);
        self.confirming.hash(&mut h);
        self.inspected.hash(&mut h);
        self.pending_prompt.is_some().hash(&mut h);
        self.fs.ui_revision().hash(&mut h);
        self.storage.revision().hash(&mut h);
        self.storage.is_busy().hash(&mut h);
        self.agent_data.kind().hash(&mut h);
        (self.qos_filter as u8).hash(&mut h);
        h.finish()
    }
}

#[derive(Clone, Debug)]
enum RowKind {
    Project {
        label: String,
        /// Project directory used for icon lookup.
        cwd: String,
        /// The directory of the project itself.
        folder: String,
    },
    /// The daemon, its plugins and this window.
    Paseo,
    /// Processes of agents that are no longer listed.
    Leftover,
    Agent {
        id: String,
    },
    LeftoverAgent {
        label: String,
    },
    Process {
        info: ProcessInfo,
        /// True if the parent process is absent from the list.
        is_root: bool,
    },
}

#[derive(Clone, Debug)]
struct Row {
    kind: RowKind,
    key: String,
    depth: u8,
    cpu: f32,
    memory: u64,
    gpu: f32,
    vram: u64,
    disk: DiskUse,
    net: NetUse,
    session_disk: u64,
    session_net: u64,
    listening_ports: Vec<u16>,
    /// `None` for a row with nothing below it.
    open: Option<bool>,
}

/// The use of one project, of the daemon, or of the leftover agents, for the share bar.
#[derive(Clone, Debug)]
struct ResourceShare {
    kind: RowKind,
    key: String,
    /// Whether projects inside this one have shares of their own.
    has_nested: bool,
    cpu: f32,
    memory: u64,
    gpu: f32,
    vram: u64,
    disk: u64,
    net: u64,
}

#[derive(Debug)]
struct Node {
    kind: RowKind,
    key: String,
    name: String,
    /// Totals with everything below it.
    cpu: f32,
    memory: u64,
    gpu: f32,
    vram: u64,
    disk: DiskUse,
    net: NetUse,
    session_disk: u64,
    session_net: u64,
    listening_ports: Vec<u16>,
    children: Vec<Self>,
}

impl Node {
    fn new(kind: RowKind, key: String, name: String, children: Vec<Self>) -> Self {
        Self::with_session(kind, key, name, children, 0, 0)
    }

    fn with_session(
        kind: RowKind,
        key: String,
        name: String,
        children: Vec<Self>,
        own_session_disk: u64,
        own_session_net: u64,
    ) -> Self {
        let (own_cpu, own_memory, own_gpu, own_vram, own_disk, own_net, mut listening_ports) =
            match &kind {
                RowKind::Process { info, .. } => (
                    info.cpu,
                    info.memory,
                    info.gpu,
                    info.vram,
                    info.disk,
                    info.net,
                    info.listening_ports.clone(),
                ),
                _ => (0.0, 0, 0.0, 0, DiskUse::default(), NetUse::default(), Vec::new()),
            };
        for child in &children {
            listening_ports.extend_from_slice(&child.listening_ports);
        }
        listening_ports.sort_unstable();
        listening_ports.dedup();
        Self {
            cpu: own_cpu + children.iter().map(|c| c.cpu).sum::<f32>(),
            memory: own_memory + children.iter().map(|c| c.memory).sum::<u64>(),
            gpu: own_gpu + children.iter().map(|c| c.gpu).sum::<f32>(),
            vram: own_vram + children.iter().map(|c| c.vram).sum::<u64>(),
            disk: own_disk + children.iter().map(|c| c.disk).sum(),
            net: own_net + children.iter().map(|c| c.net).sum(),
            session_disk: own_session_disk
                .saturating_add(children.iter().map(|c| c.session_disk).sum::<u64>()),
            session_net: own_session_net
                .saturating_add(children.iter().map(|c| c.session_net).sum::<u64>()),
            listening_ports,
            kind,
            key,
            name,
            children,
        }
    }

    /// Filters by `query` (matches retain their descendants).
    fn filter(mut self, query: &str) -> Option<Self> {
        let port_query = query.strip_prefix(':').unwrap_or(query);
        let port_match = port_query
            .parse::<u16>()
            .ok()
            .is_some_and(|p| self.listening_ports.contains(&p));
        let own = match &self.kind {
            RowKind::Process { info, .. } => {
                info.args.to_lowercase().contains(query) || info.pid.to_string() == query || port_match
            }
            _ => port_match,
        };
        if own || self.name.to_lowercase().contains(query) {
            return Some(self);
        }
        let children = std::mem::take(&mut self.children);
        self.children = children.into_iter().filter_map(|c| c.filter(query)).collect();
        (!self.children.is_empty()).then_some(self)
    }

    fn sort(&mut self, order: &impl Fn(&Self, &Self) -> Ordering) -> u8 {
        self.children.sort_by(order);
        self.children
            .iter_mut()
            .map(|child| child.sort(order).saturating_add(1))
            .max()
            .unwrap_or(0)
    }

    /// Adds this node and the projects inside it, each without what the others use.
    fn push_shares(&self, shares: &mut Vec<ResourceShare>) {
        let mut share = ResourceShare {
            kind: self.kind.clone(),
            key: self.key.clone(),
            has_nested: false,
            cpu: 0.0,
            memory: 0,
            gpu: 0.0,
            vram: 0,
            disk: 0,
            net: 0,
        };
        for child in &self.children {
            if matches!(child.kind, RowKind::Project { .. }) {
                share.has_nested = true;
                child.push_shares(shares);
            } else {
                share.cpu += child.cpu;
                share.memory += child.memory;
                share.gpu += child.gpu;
                share.vram += child.vram;
                share.disk += child.disk.total();
                share.net += child.net.total();
            }
        }
        shares.push(share);
    }

    fn push_rows(self, depth: u8, is_open: &impl Fn(&Self, u8) -> bool, rows: &mut Vec<Row>) {
        let open = (!self.children.is_empty()).then(|| is_open(&self, depth));
        // An open process shows its own use, since the rows below it show theirs.
        let (cpu, memory, gpu, vram, disk, net, listening_ports) = match &self.kind {
            RowKind::Process { info, .. } if open == Some(true) => (
                info.cpu,
                info.memory,
                info.gpu,
                info.vram,
                info.disk,
                info.net,
                info.listening_ports.clone(),
            ),
            _ => (
                self.cpu,
                self.memory,
                self.gpu,
                self.vram,
                self.disk,
                self.net,
                self.listening_ports,
            ),
        };
        rows.push(Row {
            kind: self.kind,
            key: self.key,
            depth,
            cpu,
            memory,
            gpu,
            vram,
            disk,
            net,
            session_disk: self.session_disk,
            session_net: self.session_net,
            listening_ports,
            open,
        });
        if open == Some(true) {
            for child in self.children {
                child.push_rows(depth.saturating_add(1), is_open, rows);
            }
        }
    }
}

/// Processes linked to the ones that started them. One whose parent is not in `processes` is a root.
fn process_nodes(processes: &[&ProcessInfo]) -> Vec<Node> {
    fn node(
        process: &ProcessInfo,
        children: &BTreeMap<u32, Vec<&ProcessInfo>>,
        depth: usize,
    ) -> Node {
        // Parents cannot form a loop, but a sample is not atomic, so bound the walk anyway.
        let below = children.get(&process.pid).filter(|_| depth < 64);
        let nodes = below
            .into_iter()
            .flatten()
            .map(|child| node(child, children, depth + 1))
            .collect();
        let key = format!("{}:{}", process.pid, process.started);
        let kind = RowKind::Process {
            info: process.clone(),
            is_root: depth == 0,
        };
        Node::new(kind, key, process.name.clone(), nodes)
    }
    let pids: HashSet<u32> = processes.iter().map(|p| p.pid).collect();
    let mut children: BTreeMap<u32, Vec<&ProcessInfo>> = BTreeMap::new();
    let mut roots = Vec::new();
    for &process in processes {
        if pids.contains(&process.parent) && process.parent != process.pid {
            children.entry(process.parent).or_default().push(process);
        } else {
            roots.push(process);
        }
    }
    roots.into_iter().map(|p| node(p, &children, 0)).collect()
}

/// Projects with their agents, by host and directory.
type Projects = BTreeMap<(String, String), (RowKind, Vec<Node>)>;

/// One node per project. With `nested`, a project sits inside the one whose directory holds its
/// own, as in the sidebar.
fn project_nodes(mut projects: Projects, nested: bool) -> Vec<Node> {
    let mut roots = Vec::new();
    // A directory sorts before the ones inside it, so from the end every project is complete.
    while let Some(((scope, dir), (kind, agents))) = projects.pop_last() {
        let name = match &kind {
            RowKind::Project { label, .. } => label.clone(),
            _ => String::new(),
        };
        let node = Node::new(kind, format!("project {scope} {dir}"), name, agents);
        let outer = projects.iter_mut().rev().find(|((s, d), _)| {
            nested
                && *s == scope
                && dir.strip_prefix(d.as_str()).is_some_and(|rest| rest.starts_with('/'))
        });
        match outer {
            Some((_, (_, children))) => children.push(node),
            None => roots.push(node),
        }
    }
    roots
}

/// Groups the last sample by project and agent.
fn build_tree(state: &AppState) -> Vec<Node> {
    let mut by_agent: BTreeMap<&str, Vec<&ProcessInfo>> = BTreeMap::new();
    let mut leftover: BTreeMap<&str, (Option<&str>, Vec<&ProcessInfo>)> = BTreeMap::new();
    let mut paseo = Vec::new();
    for process in &state.processes.snapshot.processes {
        if let Some(agent_id) = state.agent_of(&process.owner) {
            by_agent.entry(agent_id).or_default().push(process);
            continue;
        }
        let (key, cwd) = match &process.owner {
            Owner::Agent { id, cwd, .. } => (id.as_str(), cwd.as_deref()),
            Owner::Terminal { .. } => ("Terminal", None),
            Owner::Script { name, .. } => (name.as_str(), None),
            Owner::Paseo => {
                paseo.push(process);
                continue;
            }
        };
        leftover.entry(key).or_insert((cwd, Vec::new())).1.push(process);
    }

    let owner_session = |key: &str| -> (u64, u64) {
        state
            .processes
            .owner_history
            .get(key)
            .map_or((0, 0), |h| (h.total_disk, h.total_net))
    };
    let agent_node = |id: &str, below: Vec<Node>| {
        let title = state.agents[id].snapshot.display_title().to_owned();
        let key = format!("agent {id}");
        let (sd, sn) = owner_session(&key);
        Node::with_session(RowKind::Agent { id: id.to_owned() }, key, title, below, sd, sn)
    };
    // A subagent goes under the agent that the sidebar shows it with.
    let mut below: BTreeMap<&str, Vec<Node>> = BTreeMap::new();
    for (id, processes) in by_agent {
        let nodes = process_nodes(&processes);
        let listed = state.listed_agent(id);
        let under = below.entry(listed).or_default();
        if listed == id {
            under.extend(nodes);
        } else {
            under.push(agent_node(id, nodes));
        }
    }
    let mut projects = Projects::new();
    for (id, nodes) in below {
        let entry = &state.agents[id];
        let node = agent_node(id, nodes);
        let location = project_location(entry);
        projects
            .entry(location.clone())
            .or_insert_with(|| {
                let kind = RowKind::Project {
                    label: entry.project_label.clone(),
                    cwd: entry.snapshot.cwd.clone(),
                    folder: location.1,
                };
                (kind, Vec::new())
            })
            .1
            .push(node);
    }
    let mut roots = project_nodes(projects, state.use_builtin_nested_workspaces());
    if !leftover.is_empty() {
        let agents = leftover
            .into_iter()
            .map(|(id, (cwd, processes))| {
                let folder = cwd.and_then(|cwd| cwd.trim_end_matches('/').rsplit('/').next());
                let label = folder.map_or_else(|| id.to_owned(), |f| format!("Agent in {f}"));
                let kind = RowKind::LeftoverAgent {
                    label: label.clone(),
                };
                let key = format!("agent {id}");
                let (sd, sn) = owner_session(&key);
                Node::with_session(kind, key, label, process_nodes(&processes), sd, sn)
            })
            .collect();
        let name = "Not in the sidebar".to_owned();
        roots.push(Node::new(RowKind::Leftover, "leftover".into(), name, agents));
    }
    if !paseo.is_empty() {
        let nodes = process_nodes(&paseo);
        let (sd, sn) = owner_session("paseo");
        roots.push(Node::with_session(
            RowKind::Paseo,
            "paseo".into(),
            "Daemon".into(),
            nodes,
            sd,
            sn,
        ));
    }
    roots
}

impl ProcessPage {
    fn compare(&self, a: &Node, b: &Node) -> Ordering {
        match (matches!(a.kind, RowKind::Paseo), matches!(b.kind, RowKind::Paseo)) {
            (true, false) => return Ordering::Less,
            (false, true) => return Ordering::Greater,
            _ => {}
        }
        let pid = |node: &Node| match &node.kind {
            RowKind::Process { info, .. } => info.pid,
            _ => 0,
        };
        let by_name = a.name.to_lowercase().cmp(&b.name.to_lowercase());
        let order = match self.column {
            SortColumn::Name => by_name,
            // Whole percents, so idle rows do not trade places on every sample.
            SortColumn::Cpu => (b.cpu.round() as u32).cmp(&(a.cpu.round() as u32)),
            SortColumn::Memory => b.memory.cmp(&a.memory),
            SortColumn::Gpu => (b.gpu.round() as u32).cmp(&(a.gpu.round() as u32)),
            SortColumn::Vram => b.vram.cmp(&a.vram),
            SortColumn::Disk => b.disk.total().cmp(&a.disk.total()),
            SortColumn::Network => b.net.total().cmp(&a.net.total()),
            SortColumn::Pid => pid(b).cmp(&pid(a)),
        };
        let order = if self.reversed { order.reverse() } else { order };
        order.then(by_name).then_with(|| a.key.cmp(&b.key))
    }

    fn rebuild(&mut self, state: &AppState) {
        let query = self.filter.trim().to_lowercase();
        let mut roots = build_tree(state);
        if !query.is_empty() {
            roots = roots.into_iter().filter_map(|n| n.filter(&query)).collect();
        }
        let order = |a: &Node, b: &Node| self.compare(a, b);
        roots.sort_by(order);
        self.max_depth = roots
            .iter_mut()
            .map(|root| root.sort(&order))
            .max()
            .unwrap_or(0);
        let is_open = |node: &Node, depth| {
            let by_default = match self.fold_depth {
                Some(limit) => depth < limit,
                None => match node.kind {
                    RowKind::Agent { .. } | RowKind::LeftoverAgent { .. } | RowKind::Paseo => {
                        self.agents_open || !query.is_empty()
                    }
                    _ => true,
                },
            };
            by_default ^ self.toggled.contains(&node.key)
        };
        let mut rows = Vec::new();
        self.shares.clear();
        for root in roots {
            root.push_shares(&mut self.shares);
            root.push_rows(0, &is_open, &mut rows);
        }
        self.rows = rows;
    }

    fn ensure_fresh(&mut self, state: &AppState) {
        let key = ProcessCacheKey::from(self, state);
        if self.built_from != Some(key) {
            self.rebuild(state);
            self.built_from = Some(key);
            #[cfg(test)]
            {
                self.rebuilds += 1;
            }
        }
    }

    fn deepest_open_level(&self) -> Option<u8> {
        self.rows
            .iter()
            .filter(|row| row.open == Some(true))
            .map(|row| row.depth)
            .max()
    }

    fn fold_to(&mut self, depth: Option<u8>) {
        self.fold_depth = depth;
        self.agents_open = depth.is_none();
        self.toggled.clear();
        self.built_from = None;
        self.ui_rev = self.ui_rev.wrapping_add(1);
    }
}

/// Amber from one whole core, red from half of the machine.
pub(crate) fn cpu_tone(cpu: f32, cores: usize) -> Option<Tone> {
    if cpu >= (cores as f32 * 50.0).max(200.0) {
        Some(Tone::Danger)
    } else if cpu >= 100.0 {
        Some(Tone::Warning)
    } else {
        None
    }
}

pub fn format_cpu(cpu: f32) -> String {
    format!("{:.0}%", cpu.round())
}

pub fn format_memory(bytes: u64) -> String {
    let mib = bytes as f64 / 1_048_576.0;
    if mib >= 1023.5 * 1024.0 {
        format!("{:.1} TB", mib / 1_048_576.0)
    } else if mib >= 99.95 * 1024.0 {
        format!("{:.0} GB", mib / 1024.0)
    } else if mib >= 1023.5 {
        format!("{:.1} GB", mib / 1024.0)
    } else if mib >= 1.0 {
        format!("{mib:.0} MB")
    } else {
        format!("{:.0} KB", mib * 1024.0)
    }
}

/// Rate unit label and bytes/s divisor.
fn rate_unit(bytes: u64) -> (&'static str, f64) {
    const KIB: f64 = 1024.0;
    match bytes as f64 / KIB {
        kib if kib < 1023.5 => ("KB/s", KIB),
        kib if kib < 1023.5 * KIB => ("MB/s", KIB * KIB),
        _ => ("GB/s", KIB * KIB * KIB),
    }
}

/// Formats `bytes` in `size` units (1 decimal when meaningful).
fn rate_figure(bytes: u64, size: f64) -> String {
    let value = bytes as f64 / size;
    if bytes == 0 || size <= 1024.0 || value >= 9.95 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

pub(super) fn format_rate(bytes: u64) -> String {
    let (unit, size) = rate_unit(bytes);
    format!("{} {unit}", rate_figure(bytes, size))
}

/// Paints an agent's CPU use so that it ends at `right`. Returns the width it took.
pub fn paint_cpu_use(ui: &Ui, p: &Palette, right: f32, cy: f32, cpu: f32, cores: usize) -> f32 {
    let tint = cpu_tone(cpu, cores).map_or(p.foreground_muted, |tone| tone.color(p));
    let at = Pos2::new(right, cy);
    let font = ui_font(Weight::Medium, 11.0);
    let text = format_cpu(cpu);
    let width = paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, &text, font, tint).width();
    let icon_at = Pos2::new(right - width - 9.0, cy);
    paint_icon(ui, Icon::Cpu, icon_at, 12.0, tint);
    width + 15.0
}

pub enum Action {
    AgentPriority(String, Priority),
    Toggle(String),
    Inspect(String),
    /// Shows an agent.
    Open(String),
    OpenWorkspace(String),
    SwitchView(ProcessView, String),
    OpenLocalDaemonSettings,
    AskCleanup(PendingCleanupPrompt),
    SendPrompt {
        agent_id: String,
        prompt: String,
    },
    Confirm(u32, u64),
    End(u32, String),
    Port(PortPillAction),
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    SetPriority(PriorityTarget, ProcessPriority),
}

/// Actions triggered by clicking or right-clicking a listening port pill or forward entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PortPillAction {
    OpenInBrowser { port: u16, label: Option<String> },
    OpenExternal { port: u16 },
    CopyUrl(String),
    StopForward(u64),
    StartReverse { local_port: u16, remote_port: u16 },
}

/// Applies a [`PortPillAction`] against `state`, routing local ports directly to the built-in
/// browser and remote ports through the auto-reconnecting hexu network tunnel.
pub(crate) fn apply_port_pill_action(ui: &Ui, state: &mut AppState, action: PortPillAction) {
    match action {
        PortPillAction::OpenInBrowser { port, label } => {
            if state.is_local_host() {
                state.open_in_paseo_browser(format!("http://127.0.0.1:{port}"));
            } else {
                state.start_forward_port(ui.ctx(), port, true, label);
            }
        }
        PortPillAction::OpenExternal { port } => {
            let url = if state.is_local_host() {
                Some(format!("http://127.0.0.1:{port}"))
            } else {
                state
                    .port_forwards
                    .find_forward_for_remote_port(port)
                    .filter(|f| matches!(f.status, PortForwardStatus::Active))
                    .map(|f| f.local_http_url())
            };
            if let Some(url) = url {
                if let Err(err) = crate::browser::open_external_url(&url) {
                    state.show_toast(Toast::failed("Could not open the browser").detail(err));
                }
            } else {
                state.start_forward_port(ui.ctx(), port, false, None);
                state.show_toast(
                    Toast::working(format!("Forwarding port {port} of the host")).detail("Open it again once that is active"),
                );
            }
        }
        PortPillAction::CopyUrl(url) => {
            write_clipboard_text(ui.ctx(), &url);
            state.show_toast(Toast::done(format!("Copied {url}")));
        }
        PortPillAction::StopForward(id) => {
            state.stop_port_forward(id);
            state.show_toast(Toast::done("Stopped forwarding the port"));
        }
        PortPillAction::StartReverse {
            local_port,
            remote_port,
        } => {
            state.start_reverse_port(ui.ctx(), local_port, remote_port, None);
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub enum PriorityTarget {
    Process(u32, u64),
    Group(String),
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn change_priority(state: &AppState, target: PriorityTarget, priority: ProcessPriority) -> Toast {
    fn collect(nodes: &[Node], key: Option<&str>, targets: &mut Vec<(u32, u64)>) {
        for node in nodes {
            let key = key.filter(|key| *key != node.key);
            if key.is_none()
                && let RowKind::Process { info, .. } = &node.kind
            {
                targets.push((info.pid, info.started));
            }
            collect(&node.children, key, targets);
        }
    }

    let mut targets = Vec::new();
    match target {
        PriorityTarget::Process(pid, started) => targets.push((pid, started)),
        PriorityTarget::Group(key) => collect(&build_tree(state), Some(&key), &mut targets),
    }
    let label = priority.label();
    if targets.is_empty() {
        return Toast::warning("These processes have ended");
    }
    let total = targets.len();
    let mut updated = 0;
    let mut first_error = None;
    for (pid, started) in targets {
        match priority.apply(pid, started) {
            Ok(()) => updated += 1,
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    match first_error {
        None => Toast::done(format!("{label} set for {}", plural(updated, "process"))),
        Some(error) => {
            Toast::failed(format!("{label} set for {updated} of {total} processes")).detail(error_text(&error))
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn priority_menu(p: &Palette, resp: &egui::Response, row: &Row) -> Option<Action> {
    let mut selected = None;
    let mut choose = |ui: &mut egui::Ui, choices: &[(&str, &str, ProcessPriority)]| {
        for (label, detail, priority) in choices {
            if menu_row(ui, p, MenuRow { label, detail, detail_at_edge: true, ..Default::default() }).clicked() {
                selected = Some(*priority);
                ui.close();
            }
        }
    };
    context_menu(resp, |ui| {
        if !matches!(row.kind, RowKind::Process { .. }) {
            menu_note(ui, p, "For all running processes in this group");
            menu_separator(ui, p);
        }
        submenu_row(ui, p, Icon::Cpu, "CPU priority", |ui| {
            #[cfg(unix)]
            {
                choose(ui, &[
                    ("Normal", "+0", ProcessPriority::CpuNice(0)),
                    ("Low", "+5", ProcessPriority::CpuNice(5)),
                    ("Very low", "+10", ProcessPriority::CpuNice(10)),
                    ("Lowest", "+19", ProcessPriority::CpuNice(19)),
                ]);
                menu_separator(ui, p);
                menu_note(ui, p, "The system may not let you raise it again.");
            }
            #[cfg(windows)]
            {
                use windows_sys::Win32::System::Threading::{
                    ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, IDLE_PRIORITY_CLASS,
                    NORMAL_PRIORITY_CLASS,
                };
                choose(ui, &[
                    ("Above normal", "", ProcessPriority::CpuClass(ABOVE_NORMAL_PRIORITY_CLASS)),
                    ("Normal", "", ProcessPriority::CpuClass(NORMAL_PRIORITY_CLASS)),
                    ("Below normal", "", ProcessPriority::CpuClass(BELOW_NORMAL_PRIORITY_CLASS)),
                    ("Idle", "", ProcessPriority::CpuClass(IDLE_PRIORITY_CLASS)),
                ]);
            }
        });
        #[cfg(target_os = "macos")]
        submenu_row(ui, p, Icon::HardDrive, "Background mode", |ui| {
            menu_note(ui, p, "For CPU and disk I/O");
            choose(ui, &[
                ("On", "", ProcessPriority::Background(true)),
                ("Off", "", ProcessPriority::Background(false)),
            ]);
        });
        #[cfg(windows)]
        submenu_row(ui, p, Icon::HardDrive, "I/O priority", |ui| {
            use windows_sys::Wdk::Foundation::{IoPriorityLow, IoPriorityNormal, IoPriorityVeryLow};
            choose(ui, &[
                ("Normal", "", ProcessPriority::WindowsIo(IoPriorityNormal)),
                ("Low", "", ProcessPriority::WindowsIo(IoPriorityLow)),
                ("Very low", "", ProcessPriority::WindowsIo(IoPriorityVeryLow)),
            ]);
        });
        #[cfg(target_os = "linux")]
        submenu_row(ui, p, Icon::HardDrive, "Disk I/O priority", |ui| {
            choose(ui, &[
                ("System default", "", ProcessPriority::DiskDefault),
                ("High", "best effort 0", ProcessPriority::DiskBestEffort(0)),
                ("Normal", "best effort 4", ProcessPriority::DiskBestEffort(4)),
                ("Low", "best effort 7", ProcessPriority::DiskBestEffort(7)),
                ("Idle", "", ProcessPriority::DiskIdle),
            ]);
        });
    });
    selected.map(|priority| {
        let target = match &row.kind {
            RowKind::Process { info, .. } => PriorityTarget::Process(info.pid, info.started),
            _ => PriorityTarget::Group(row.key.clone()),
        };
        Action::SetPriority(target, priority)
    })
}

/// Shows the CPU limit of the daemon and offers others. `pending` is one that is being set. Returns
/// the percentage that was picked, or `None` in its place to remove the limit.
fn cpu_limit_menu(
    ui: &mut Ui,
    p: &Palette,
    limit: &CpuLimit,
    pending: Option<Option<u32>>,
    cores: usize,
) -> Option<(Group, Option<u32>)> {
    const CHOICES: [Option<u32>; 8] =
        [Some(DEFAULT_PERCENT), Some(90), Some(80), Some(70), Some(60), Some(50), Some(25), None];
    let of = |percent: Option<u32>| percent.map(|percent| cpu_limit::cores(percent, cores));
    let now = pending.map_or(limit.cores, of);
    let current = cpu_limit::label(now, cores);
    let text = if now.is_some() { format!("CPU limit {current}") } else { "No CPU limit".to_owned() };
    let style = SelectStyle {
        icon: Some(Icon::Cpu),
        tooltip: "CPU that the daemon and all it starts may use together",
        max_text_width: 170.0,
        menu_width: 250.0,
        ..Default::default()
    };
    // A narrow window has room for the icon alone.
    let text = if ui.available_width() < ui_row(200.0) { "" } else { &text };
    let mut picked = None;
    select(ui, p, "cpu_limit", text, style, |ui| {
        let Some(group) = &limit.group else {
            menu_note(ui, p, "The daemon shares its systemd unit with other programs, or the unit is \
                              not yours. To limit it, start it with hexu start or as a user service of \
                              its own.");
            return;
        };
        for choice in CHOICES {
            let label = cpu_limit::label(of(choice), cores);
            let selected = label == current;
            let label = if choice == Some(DEFAULT_PERCENT) { format!("{label} (default)") } else { label };
            let detail = of(choice).map_or_else(String::new, cpu_limit::count_text);
            let row = MenuRow { label: &label, detail: &detail, selected, ..Default::default() };
            if menu_row(ui, p, row).clicked() {
                picked = Some((group.clone(), choice));
                ui.close();
            }
        }
        menu_separator(ui, p);
        menu_note(ui, p, "Shared by the daemon, its agents, terminals and scripts, and all they start.");
    });
    picked
}

#[cfg(target_os = "linux")]
fn io_throttle_menu(ui: &mut Ui, p: &Palette, limit: &CpuLimit, control: &IoThrottler) -> Option<IoThrottleMode> {
    let style = SelectStyle {
        icon: Some(Icon::HardDrive),
        tooltip: "Disk use that the daemon and all it starts may reach together",
        max_text_width: 210.0,
        menu_width: 300.0,
        ..Default::default()
    };
    let text = if ui.available_width() < ui_row(200.0) {
        String::new()
    } else if control.pending {
        "Setting disk limit".to_owned()
    } else {
        match control.mode {
            IoThrottleMode::Off => "No disk limit".to_owned(),
            IoThrottleMode::Auto if control.level == ThrottleLevel::Calm => "Auto disk limit".to_owned(),
            IoThrottleMode::Auto => format!("Auto disk limit {}", control.level.short_cap()),
            IoThrottleMode::Manual(level) => format!("Disk limit {}", level.short_cap()),
        }
    };
    let mut picked = None;
    select(ui, p, "io_throttle", &text, style, |ui| {
        if limit.group.is_none() {
            menu_note(ui, p, "To limit its disk use, start the daemon with hexu start.");
            return;
        }
        let automatic = if control.mode == IoThrottleMode::Auto {
            control.assessment.label.as_str()
        } else {
            "While the disk is busy"
        };
        let mut row = |ui: &mut Ui, mode, label: &str, detail: &str| {
            let row = MenuRow { label, detail, selected: control.mode == mode, ..Default::default() };
            if menu_row(ui, p, row).clicked() {
                picked = Some(mode);
                ui.close();
            }
        };
        row(ui, IoThrottleMode::Auto, "Auto", automatic);
        row(ui, IoThrottleMode::Off, "No limit", "");
        menu_separator(ui, p);
        for level in [ThrottleLevel::Elevated, ThrottleLevel::Heavy, ThrottleLevel::Severe] {
            row(ui, IoThrottleMode::Manual(level), level.label(), level.cap_summary());
        }
        menu_separator(ui, p);
        if control.is_active() {
            menu_note(ui, p, &control.assessment.reason);
            menu_note(ui, p, &control.target);
        } else {
            menu_note(ui, p, "Shared by the daemon, its agents, terminals and scripts, and all they start.");
        }
    });
    picked
}

fn qos_header(ui: &mut Ui, state: &AppState, enabled: &mut bool) -> bool {
    if !state.resource_qos_available() {
        return false;
    }
    let p = &state.palette;
    super::widgets::checkbox(ui, p, enabled, "Auto-optimize");
    let report = &state.processes.qos;
    let count = report.throttled.len();
    let (icon, label) = if count > 0 && report.error.is_some() {
        (Icon::TriangleAlert, format!("{count} throttled · Limited"))
    } else if count > 0 {
        (Icon::Gauge, format!("{count} throttled"))
    } else if !*enabled {
        (Icon::CirclePause, "Off".to_owned())
    } else if report.error.is_some() {
        (Icon::TriangleAlert, "Limited".to_owned())
    } else if report.headroom.is_none() {
        (Icon::Clock, "Monitoring".to_owned())
    } else {
        (Icon::CircleCheck, "Balanced".to_owned())
    };
    let badge = TextButton::new(ButtonKind::Secondary, &label).icon(icon).show(ui, p);
    badge.widget_info(|| egui::WidgetInfo::labeled(
        egui::Role::Button, ui.is_enabled(), format!("Auto-optimize · {label} · Open decision log"),
    ));
    let clicked = badge.clicked();
    tooltip(badge, p, "Open the Auto-optimize decision log", None);
    clicked
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum QosFilter {
    #[default]
    All,
    Actions,
    Restored,
    Diagnostics,
}

impl QosFilter {
    fn includes(self, kind: DecisionKind) -> bool {
        match self {
            Self::All => true,
            Self::Actions => matches!(kind, DecisionKind::Throttled | DecisionKind::Restored | DecisionKind::PolicyChanged),
            Self::Restored => kind == DecisionKind::Restored,
            Self::Diagnostics => matches!(kind, DecisionKind::Skipped | DecisionKind::Refused | DecisionKind::Error),
        }
    }
}

/// The name of an agent, and its project, workspace and the start of its ID.
fn qos_agent(state: &AppState, id: &str) -> (String, String) {
    let folder = |path: &str| {
        let name = std::path::Path::new(path).file_name()?.to_str()?;
        Some(name.to_owned())
    };
    let short_id = id.get(..8).unwrap_or(id);
    let Some(agent) = state.agents.get(id) else {
        let left = state.processes.snapshot.processes.iter().find_map(|proc| match &proc.owner {
            Owner::Agent { id: owner, cwd: Some(cwd), .. } if owner == id => folder(cwd),
            _ => None,
        });
        return (left.unwrap_or_else(|| "Agent".into()), short_id.to_owned());
    };
    let title = agent.snapshot.display_title();
    let project = agent.project_label.as_str();
    let workspace = agent.snapshot.workspace_id.as_deref()
        .and_then(|id| state.workspaces.get(id)?.title.as_deref())
        .filter(|name| *name != project && *name != title)
        .unwrap_or_default();
    let cwd = if project.is_empty() && workspace.is_empty() { folder(&agent.snapshot.cwd) } else { None };
    let place = [project, workspace, cwd.as_deref().unwrap_or_default(), short_id];
    (title.to_owned(), place.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · "))
}

fn show_qos_log(
    ui: &mut Ui,
    state: &AppState,
    enabled: &mut bool,
    filter: &mut QosFilter,
) -> Option<Action> {
    let p = &state.palette;
    let report = &state.processes.qos;
    let mut action = None;
    card(ui, p, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let text = "Lower the CPU and disk priority of agents while the computer is under load.";
        setting_row(ui, p, "Auto-optimize", text, |ui| {
            toggle_switch(ui, p, enabled, "Auto-optimize");
        });
        row_rule(ui, p);
        if *enabled {
            let readings = report.headroom.as_deref().unwrap_or("Waiting for the first readings");
            fact_row(ui, p, "Now", readings);
        }
        for (name, value) in qos::policy_facts() {
            fact_row(ui, p, name, &value);
        }
    });
    if let Some(error) = &report.error {
        ui.add_space(6.0);
        notice(ui, p, Icon::TriangleAlert, Tone::Warning, error);
    }
    if !report.throttled.is_empty() {
        section_gap(ui);
        let hint = "Restore gives an agent High priority. You can change it on the Running tab.";
        section_heading(ui, p, "Slowed agents", hint);
        card(ui, p, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, id) in report.throttled.iter().enumerate() {
                if i > 0 {
                    row_rule(ui, p);
                }
                let priority = state.config.agent_priorities.get(id).copied().unwrap_or_default();
                let (name, place) = qos_agent(state, id);
                setting_row(ui, p, &name, &format!("{} priority · {place}", priority.label()), |ui| {
                    let can_restore =
                        *enabled && state.agents.contains_key(id) && priority != Priority::High;
                    let button = TextButton::new(ButtonKind::Secondary, "Restore").enabled(can_restore);
                    if button.show(ui, p).clicked() {
                        action = Some(Action::AgentPriority(id.clone(), Priority::High));
                    }
                });
            }
        });
    }
    section_gap(ui);
    section_heading(ui, p, "Decisions", "The latest 200 since hexu started.");
    let filters = [
        (QosFilter::All, "All"),
        (QosFilter::Actions, "Actions"),
        (QosFilter::Restored, "Restored"),
        (QosFilter::Diagnostics, "Skipped and errors"),
    ];
    if let Some(selected) = segmented_control(ui, p, &filters, *filter) {
        *filter = selected;
    }
    ui.add_space(10.0);
    let events: Vec<_> = report.recent.iter().filter(|event| filter.includes(event.kind)).collect();
    if events.is_empty() {
        let (title, detail) = if *filter != QosFilter::All {
            ("No matching decisions", "Choose All to see the others.")
        } else if *enabled {
            ("No decisions yet", "Slowed and restored agents are listed here with the reason.")
        } else {
            ("Auto-optimize is off", "Turn it on to list slowed and restored agents here.")
        };
        empty_state(ui, p, Icon::Gauge, title, detail, None);
        return action;
    }
    list_card(ui, p, |ui| {
        let zone = TimeZone::system();
        for (i, event) in events.iter().enumerate() {
            show_decision(ui, state, event, i > 0, &zone);
        }
    });
    action
}

/// A row of the decision log, `ruled` off the one above it.
fn show_decision(ui: &mut Ui, state: &AppState, event: &QosEvent, ruled: bool, zone: &TimeZone) {
    const PAD: f32 = 8.0;
    let p = &state.palette;
    let line = ui_row(18.0);
    let lines = if event.detail.is_some() { 4.0 } else { 3.0 };
    let size = Vec2::new(ui.available_width(), line * lines + 2.0 * PAD);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    if ruled {
        paint_hairline(ui, p, rect);
    }
    let (icon, tone, label) = match event.kind {
        DecisionKind::Throttled => (Icon::Gauge, Some(Tone::Info), "Slowed"),
        DecisionKind::Restored => (Icon::CircleCheck, Some(Tone::Success), "Restored"),
        DecisionKind::Skipped => (Icon::Minus, None, "Skipped"),
        DecisionKind::Refused => (Icon::TriangleAlert, Some(Tone::Warning), "Refused"),
        DecisionKind::Error => (Icon::CircleAlert, Some(Tone::Danger), "Failed"),
        DecisionKind::PolicyChanged => (Icon::SlidersHorizontal, None, "Changed"),
    };
    let (name, place) = event.agent.as_deref()
        .map_or_else(|| ("Auto-optimize".into(), String::new()), |id| qos_agent(state, id));
    let title = format!("{label} · {name}");
    let reason = match &event.measurement {
        Some(measurement) => format!("{} · {measurement}", event.trigger),
        None => event.trigger.clone(),
    };
    let time = jiff::Timestamp::from_second(event.timestamp).unwrap_or_default()
        .to_zoned_datetime(zone.clone()).strftime("%b %-d, %H:%M:%S").to_string();
    let spoken = [title.as_str(), &place, &time, &event.action, &reason, event.detail.as_deref().unwrap_or("")]
        .into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), spoken.join("\n")));

    let painter = ui.painter();
    let (left, right) = (rect.left() + 38.0, rect.right() - 14.0);
    let mut y = rect.top() + PAD + line * 0.5;
    paint_icon(ui, icon, Pos2::new(rect.left() + 22.0, y), 16.0, tone.map_or(p.foreground_muted, |tone| tone.color(p)));
    let small = ui_font(Weight::Regular, 12.0);
    let time = paint_cached_text(painter, Pos2::new(right, y), Align2::RIGHT_CENTER, &time, small.clone(), p.foreground_muted);
    let end = time.left() - 12.0;
    let title_galley = truncated_galley(painter, &title, ui_font(Weight::Medium, 13.0), p.foreground, (end - left).max(0.0));
    let mut cut = title_galley.elided;
    let x = left + 8.0 + title_galley.size().x;
    painter.galley(Pos2::new(left, row_galley_top(painter, y, &title_galley)), title_galley, p.foreground);
    if !place.is_empty() && x < end {
        let place_galley = truncated_galley(painter, &place, small.clone(), p.foreground_muted, (end - x).max(0.0));
        cut |= place_galley.elided;
        painter.galley(Pos2::new(x, row_galley_top(painter, y, &place_galley)), place_galley, p.foreground_muted);
    } else if !place.is_empty() {
        cut = true;
    }
    let body_w = (right - left).max(0.0);
    for (text, color) in [(&event.action, p.foreground), (&reason, p.foreground_muted)]
        .into_iter()
        .chain(event.detail.as_ref().map(|detail| (detail, p.foreground_muted)))
    {
        y += line;
        let galley = truncated_galley(painter, text, small.clone(), color, body_w);
        cut |= galley.elided;
        painter.galley(Pos2::new(left, row_galley_top(painter, y, &galley)), galley, color);
    }
    if cut {
        tooltip(resp, p, &spoken.join("\n"), None);
    }
}

fn agent_priority(ui: &mut Ui, p: &Palette, id: &str, current: Priority, compact: bool) -> (egui::Response, Option<Action>) {
    let mut action = None;
    let style = SelectStyle {
        icon: compact.then_some(Icon::Gauge),
        tooltip: "Agent priority for Auto-optimize",
        max_text_width: 94.0,
        menu_width: 180.0,
        ..Default::default()
    };
    let response = select(ui, p, ("qos", id), if compact { "" } else { current.label() }, style, |ui| {
        menu_caption(ui, p, "Agent priority");
        for priority in [Priority::High, Priority::Normal, Priority::Low, Priority::Background] {
            let row = MenuRow { label: priority.label(), selected: priority == current, ..Default::default() };
            if menu_row(ui, p, row).clicked() {
                action = Some(Action::AgentPriority(id.to_owned(), priority));
                ui.close();
            }
        }
    });
    response.widget_info(|| egui::WidgetInfo::labeled(
        egui::Role::ComboBox, ui.is_enabled(), format!("Agent priority, {}", current.label()),
    ));
    (response, action)
}

pub fn show_processes_screen(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    let mut view = std::mem::take(&mut state.process_page);
    let mut action = None;
    let mut new_limit = None;
    let mut auto_optimize = state.config.auto_optimize;
    #[cfg(target_os = "linux")]
    let mut new_io_mode = None;
    let mut daemon_compact = None;
    let mut refresh = false;

    page(ui, "paseo_processes_screen", PAGE_WIDTH, |ui| {
        let here = state.sees_processes();
        let remote = !here && state.is_remote_resources();
        let available = here || remote;
        let remote_host = match &state.connection {
            ConnectionState::Connected(info) => Some(info.hostname.as_str()),
            _ => None,
        };
        let snapshot = &state.processes.snapshot;
        let subtitle = if here && snapshot.cores > 0 {
            count_text(&snapshot.processes, None)
        } else if remote && snapshot.cores > 0 {
            count_text(&snapshot.processes, remote_host)
        } else if remote {
            format!(
                "Reading live resources from {}",
                remote_host.unwrap_or("remote host")
            )
        } else {
            "Inspect agent processes and their CPU, memory, and disk use.".to_owned()
        };
        page_header(ui, &p, "Resources", &subtitle, |ui| {
            if available || view.is_database_open() {
                refresh = TextButton::new(ButtonKind::Secondary, "Refresh")
                    .icon(Icon::RefreshCw)
                    .show(ui, &p)
                    .clicked();
            }
            // The smallest windows have no room beside the title.
            let fits = ui.available_width() >= ui_row(32.0);
            if here && fits && let Some(limit) = state.cpu_limit() {
                let pending = state.processes.limiter.pending();
                new_limit = cpu_limit_menu(ui, &p, limit, pending, snapshot.cores);
                #[cfg(target_os = "linux")]
                if ui.available_width() >= ui_row(36.0) {
                    new_io_mode = io_throttle_menu(ui, &p, limit, &state.processes.io_throttler);
                }
            }
        });
        let modes = [
            (ResourceMode::Simple, "Simple"),
            (ResourceMode::Standard, "Standard"),
            (ResourceMode::Expert, "Expert"),
        ];
        if let Some(mode) = segmented_control(ui, &p, &modes, view.mode) {
            view.mode = mode;
            view.summary_selection = None;
            view.confirming = None;
            view.inspected = None;
            view.ui_rev = view.ui_rev.wrapping_add(1);
        }
        if (view.mode != ResourceMode::Expert && view.column == SortColumn::Pid)
            || (view.mode == ResourceMode::Simple
                && matches!(
                    view.column,
                    SortColumn::Gpu | SortColumn::Vram | SortColumn::Disk | SortColumn::Network
                ))
        {
            view.column = SortColumn::Cpu;
            view.reversed = false;
            view.built_from = None;
        }
        ui.add_space(10.0);
        let wide = ui.available_width() >= ui_row(if view.mode == ResourceMode::Expert { 640.0 } else { 300.0 });
        let mut views = view.mode.tabs(here, remote, wide);
        if state.resource_qos_available() {
            views.push((ProcessView::AutoOptimize, if wide { "Auto-optimize" } else { "Optimize" }));
        }
        if !views.iter().any(|(tab, _)| *tab == view.view) {
            view.view = ProcessView::Running;
            view.filter.clear();
            view.fold_depth = None;
            view.built_from = None;
            view.jump_filter = None;
        }
        view.storage
            .poll(ui.ctx(), state, refresh, view.is_database_open());
        if !available {
            if has_port_forwards(state) {
                if let Some(port) = show_port_forwards_card(ui, state, &p, "resources_port_forwards") {
                    action = Some(Action::Port(port));
                }
                ui.add_space(8.0);
            }
            daemon_compact = show_database_summary_only(
                ui,
                state,
                &p,
                view.fs.graph_window(),
                &mut view.summary_selection,
                view.mode,
                &mut view.storage,
            );
            ui.add_space(10.0);
            if !show_unconnected(ui, state, &p)
                && let Some(text) = state.no_resources_text()
            {
                empty_state(ui, &p, Icon::Cpu, "Resources not available", &text, None);
            }
            return;
        }
        let sampled = state.processes.snapshot.cores != 0;
        if sampled {
            if view.mode != ResourceMode::Simple {
                ui.horizontal(|ui| {
                    ui.set_min_height(ui_row(CONTROL_HEIGHT));
                    ui.label(
                        egui::RichText::new("Performance")
                            .font(ui_font(Weight::SemiBold, 14.0))
                            .color(p.foreground),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let ranges = [
                            (GraphWindow::TwoMin, "2 min"),
                            (GraphWindow::FifteenMin, "15 min"),
                        ];
                        if segmented_control(ui, &p, &ranges, view.fs.graph_window()).is_some() {
                            view.fs.toggle_graph_window();
                            view.ui_rev = view.ui_rev.wrapping_add(1);
                        }
                    });
                });
                ui.add_space(6.0);
            }
            daemon_compact = show_summary(
                ui,
                state,
                &p,
                view.fs.graph_window(),
                &mut view.summary_selection,
                view.mode,
                &mut view.storage,
            );
            ui.add_space(10.0);
        }
        let mut looking = false;
        // Simple mode has one view, so there is nothing to choose.
        let tabs = (views.len() > 1).then(|| ui.horizontal(|ui| {
            let picked = ui.scope(|ui| {
                ui.set_max_width(ui.available_width() - SPINNER_ROOM);
                segmented_control(ui, &p, &views, view.view)
            });
            if let Some(picked) = picked.inner {
                view.set_view(picked);
                view.confirming = None;
                if view.jump_filter.take().is_some_and(|filter| filter == view.filter) {
                    view.filter.clear();
                    view.fold_depth = None;
                    view.built_from = None;
                    view.scratch.invalidate();
                    view.agent_data.invalidate();
                }
            }
            let busy = match view.view {
                ProcessView::Folders => match state.folder_sizes.left() {
                    0 => None,
                    left => Some(format!("Measuring {}", plural(left, "folder"))),
                },
                ProcessView::Scratch => progress_text(state.scratch.listing()),
                ProcessView::AgentData => agent_progress_text(state.agent_data.listing()),
                ProcessView::Suggestions => {
                    if remote {
                        (!state.remote_resources.received_fs).then(|| "Reading filesystems".to_owned())
                    } else if cfg!(target_os = "linux") && state.units.list().is_none() {
                        Some("Checking systemd units".to_owned())
                    } else if state.folder_sizes.left() > 0 {
                        Some(format!("Measuring {}", plural(state.folder_sizes.left(), "folder")))
                    } else {
                        progress_text(state.scratch.listing())
                            .or_else(|| agent_progress_text(state.agent_data.listing()))
                    }
                }
                ProcessView::Running
                | ProcessView::Filesystem
                | ProcessView::Units
                | ProcessView::AutoOptimize => None,
            };
            looking = busy.is_some();
            if let Some(busy) = busy {
                ui.add_space(4.0);
                let (rect, spin_resp) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                let color = p.foreground_muted;
                paint_spinner(ui.painter(), rect.center(), 5.0, color, state.anim_time());
                if motion::effect(motion::Effect::StatusMotion) {
                    ui.ctx().request_repaint();
                }
                if ui.available_width() >= ui_row(220.0) {
                    ui.label(muted(&p, busy));
                } else {
                    tooltip(spin_resp, &p, &busy, None);
                }
            }
        }));
        if tabs.is_some() {
            ui.add_space(10.0);
        }
        if view.view == ProcessView::AutoOptimize {
            let previous_filter = view.qos_filter;
            action = show_qos_log(ui, state, &mut auto_optimize, &mut view.qos_filter);
            if previous_filter != view.qos_filter {
                view.ui_rev = view.ui_rev.wrapping_add(1);
            }
            return;
        }
        if !sampled {
            ui.add_space((ui.available_height() * 0.36 - 20.0).max(48.0));
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::hover());
            paint_spinner(
                ui.painter(),
                rect.center(),
                8.0,
                p.foreground_muted,
                state.anim_time(),
            );
            ui.add_space(8.0);
            let loading = if remote {
                format!("Reading live resources from {}…", remote_host.unwrap_or("remote host"))
            } else {
                "Sampling processes…".to_owned()
            };
            ui.vertical_centered(|ui| {
                ui.label(muted(&p, loading));
            });
            if motion::effect(motion::Effect::StatusMotion) {
                ui.ctx().request_repaint();
            }
            return;
        }
        let hint = match view.view {
            ProcessView::Running if cfg!(any(target_os = "linux", windows)) || remote => {
                "Filter processes or :port"
            }
            ProcessView::Running => "Filter processes",
            ProcessView::Folders => "Filter folders",
            ProcessView::Filesystem if remote => "Filter filesystems",
            ProcessView::Filesystem => "Filter filesystems or worktrees",
            ProcessView::Units => "Filter units",
            ProcessView::Scratch => "Filter files",
            ProcessView::AgentData => "Filter sessions and memories",
            ProcessView::Suggestions => "Filter suggestions",
            ProcessView::AutoOptimize => unreachable!(),
        };
        let width = ui.available_width().min(ui_row(320.0));
        let has_qos = view.view == ProcessView::Running && state.resource_qos_available();
        let beside = ui.available_width() >= ui_row(560.0);
        let filter = ui.horizontal(|ui| {
            let filter = search_field(ui, &p, "process_filter", &mut view.filter, hint, width);
            if has_qos && beside {
                ui.add_space(8.0);
                if qos_header(ui, state, &mut auto_optimize) {
                    view.set_view(ProcessView::AutoOptimize);
                }
            }
            filter
        });
        if has_qos && !beside {
            ui.add_space(6.0);
            if ui.horizontal(|ui| qos_header(ui, state, &mut auto_optimize)).inner {
                view.set_view(ProcessView::AutoOptimize);
            }
        }
        if view.view == ProcessView::AutoOptimize {
            ui.ctx().request_repaint();
            return;
        }
        if filter.inner.changed() {
            view.fold_depth = None;
            view.built_from = None;
            view.scratch.invalidate();
            view.agent_data.invalidate();
        }
        view.ensure_fresh(state);
        ui.add_space(6.0);
        if cfg!(any(target_os = "linux", target_os = "macos"))
            && !remote
            && view.mode == ResourceMode::Expert
            && view.view != ProcessView::Scratch
            && tabs.is_some_and(|tabs| tabs.response.contains_pointer())
        {
            let ProcessPage { scratch, filter, toggled, .. } = &mut view;
            prepare_scratch(ui, state, &p, scratch, filter, toggled);
        }
        match view.view {
            ProcessView::Running => {}
            ProcessView::AutoOptimize => unreachable!(),
            ProcessView::Folders => {
                let ProcessPage { filter, cache_dir_hints, .. } = &mut view;
                action = show_folders(ui, state, &p, filter, cache_dir_hints);
                return;
            }
            ProcessView::Filesystem => {
                let ProcessPage { fs, filter, .. } = &mut view;
                action = show_filesystem(ui, state, &p, fs, filter);
                return;
            }
            ProcessView::Units => {
                action = show_units(ui, state, &p, &view.filter);
                return;
            }
            ProcessView::Scratch => {
                let ProcessPage { scratch, filter, toggled, .. } = &mut view;
                action = show_scratch(ui, state, &p, scratch, filter, toggled);
                return;
            }
            ProcessView::AgentData => {
                let ProcessPage { agent_data, filter, toggled, .. } = &mut view;
                action = show_agent_data(ui, state, &p, agent_data, filter, toggled);
                return;
            }
            ProcessView::Suggestions => {
                let ProcessPage { filter, confirming, suggested, .. } = &mut view;
                action = show_suggestions(ui, state, &p, filter, looking, confirming, suggested);
                return;
            }
        }
        if view.mode == ResourceMode::Expert
            && let Some(port_action) = show_listening_ports_bar(ui, state, &p, &mut view)
        {
            action = Some(port_action);
        }
        if has_port_forwards(state) {
            if let Some(fwd_action) = show_port_forwards_card(ui, state, &p, "resources_port_forwards") {
                action = Some(Action::Port(fwd_action));
            }
            ui.add_space(8.0);
        }
        if view.mode != ResourceMode::Simple {
            show_footprint_bar(ui, &p, &mut view);
        }
        if view.rows.is_empty() {
            let (title, detail) = if view.filter.trim().is_empty() {
                ("Nothing is running", "Processes show up here once an agent starts one.")
            } else {
                ("No matching processes", "Try a command, a workspace, or a PID.")
            };
            let clear = (!view.filter.trim().is_empty())
                .then(|| TextButton::new(ButtonKind::Secondary, "Clear filter"));
            if empty_state(ui, &p, Icon::Cpu, title, detail, clear) {
                view.filter.clear();
                view.fold_depth = None;
                view.built_from = None;
                ui.ctx().request_repaint();
            }
            return;
        }
        if view.confirming.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            view.confirming = None;
            view.ui_rev = view.ui_rev.wrapping_add(1);
        }
        let largest = view.rows.iter().map(|row| row.cpu).fold(100.0, f32::max);
        let show_gpu = has_gpu_telemetry(state);
        let show_net = state.processes.snapshot.has_net_io;
        let list = ListContext {
            state,
            p: &p,
            confirming: view.confirming,
            full_bar: largest,
            show_gpu,
            show_net,
            sort_column: view.column,
            mode: view.mode,
            can_end: here,
            show_qos: state.resource_qos_available(),
        };
        let mut still_asking = false;
        list_card(ui, &p, |ui| {
            let io_column = if process_io_label(state) == PROCESS_IO { "I/O" } else { "Disk" };
            show_column_titles(ui, &p, &mut view, show_gpu, show_net, io_column);
            let row_h = ui_row(ROW_HEIGHT);
            let total = view.rows.len();
            let inspected_idx = view.inspected.as_deref().and_then(|key| {
                view.rows
                    .iter()
                    .position(|row| row.key == key && matches!(row.kind, RowKind::Process { .. }))
            });
            let mut paint_slice = |ui: &mut Ui, range: std::ops::Range<usize>| {
                let count = range.len();
                if count == 0 {
                    return;
                }
                let (all, _) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), row_h * count as f32),
                    Sense::hover(),
                );
                let clip = ui.clip_rect();
                let at_y = |y: f32| ((y - all.top()) / row_h).max(0.0) as usize;
                let first = at_y(clip.top());
                let end = count.min(at_y(clip.bottom()) + 1);
                for offset in first..end {
                    let i = range.start + offset;
                    let row = &view.rows[i];
                    let top = all.top() + row_h * offset as f32;
                    let rect = Rect::from_min_size(
                        Pos2::new(all.left(), top),
                        Vec2::new(all.width(), row_h),
                    );
                    if row.depth == 0 {
                        paint_hairline(ui, &p, rect);
                    }
                    let inspected = inspected_idx == Some(i);
                    let last = i + 1 == total && !inspected;
                    let lines = if p.win2k {
                        let below = view.rows[i + 1..].iter().map(|r| r.depth.into());
                        win2k::lines_below(row.depth.into(), below)
                    } else {
                        0
                    };
                    if let Some(picked) = show_row(ui, &list, rect, row, lines, last, inspected, &mut still_asking) {
                        action = Some(picked);
                    }
                }
            };
            match inspected_idx {
                Some(at) => {
                    paint_slice(ui, 0..at + 1);
                    if let RowKind::Process { info, .. } = &view.rows[at].kind {
                        let lines = if p.win2k {
                            let below = view.rows[at + 1..].iter().map(|r| r.depth.into());
                            win2k::lines_below(view.rows[at].depth.into(), below)
                        } else {
                            0
                        };
                        show_inspected(ui, &p, info, view.rows[at].depth, lines, at + 1 == total);
                    }
                    paint_slice(ui, at + 1..total);
                }
                None => paint_slice(ui, 0..total),
            }
        });
        if !still_asking {
            view.confirming = None;
        }
    });

    if auto_optimize != state.config.auto_optimize {
        state.set_auto_optimize(auto_optimize, ui.ctx());
    }
    if let Some(mode) = daemon_compact {
        state.request_daemon_db_compact(mode);
        view.ui_rev = view.ui_rev.wrapping_add(1);
    }

    #[cfg(target_os = "linux")]
    if let Some(mode) = new_io_mode {
        let group = state.cpu_limit().and_then(|limit| limit.group.clone());
        if let Err(error) = state.processes.io_throttler.set_mode(mode, group, &state.fs_stats.snapshot, ui.ctx()) {
            state.show_toast(Toast::failed("Disk I/O limit not changed").detail(error));
        }
        view.ui_rev = view.ui_rev.wrapping_add(1);
    }
    if let Some((group, percent)) = new_limit {
        let cores = state.processes.snapshot.cores;
        state.processes.limiter.set(group, percent, cores, ui.ctx());
        view.ui_rev = view.ui_rev.wrapping_add(1);
    }
    let behavior = state.config.send_behavior;
    let sent = show_cleanup_confirm_modal(ui.ctx(), &p, behavior, &mut view.pending_prompt);
    action = sent.or(action);

    match action {
        Some(Action::Toggle(key)) => {
            if !view.toggled.remove(&key) {
                view.toggled.insert(key);
            }
            view.ui_rev = view.ui_rev.wrapping_add(1);
            view.built_from = None;
            view.scratch.invalidate();
            view.agent_data.invalidate();
        }
        Some(Action::Inspect(key)) => {
            if view.inspected.as_deref() == Some(key.as_str()) {
                view.inspected = None;
            } else {
                view.inspected = Some(key);
            }
            view.ui_rev = view.ui_rev.wrapping_add(1);
        }
        Some(Action::AgentPriority(id, priority)) => state.set_agent_priority(id, priority, ui.ctx()),
        Some(Action::Open(id)) => state.select_agent(id),
        Some(Action::OpenWorkspace(id)) => state.select_workspace(id),
        Some(Action::OpenLocalDaemonSettings) => {
            crate::ui::settings::open_local_daemon_section();
            state.active_view = crate::state::ActiveView::Settings;
        }
        Some(Action::SwitchView(target, filter)) => {
            let clearing_same = target == view.view && filter.is_empty();
            view.view = target;
            view.jump_filter = (!clearing_same).then(|| filter.clone());
            view.filter = filter;
            view.fold_depth = None;
            view.confirming = None;
            view.inspected = None;
            view.built_from = None;
            view.ui_rev = view.ui_rev.wrapping_add(1);
            view.scratch.invalidate();
            if clearing_same {
                view.agent_data.invalidate();
            } else {
                view.agent_data = AgentDataPage::default();
            }
        }
        Some(Action::AskCleanup(offer)) => {
            view.confirming = None;
            view.pending_prompt = Some(offer);
        }
        Some(Action::SendPrompt { agent_id, prompt }) => {
            state.send_prompt_to_agent(agent_id, prompt);
        }
        Some(Action::Confirm(pid, started)) => view.confirming = Some((pid, started)),
        Some(Action::End(pid, name)) => {
            view.confirming = None;
            let toast = match state.processes.end_tree(pid) {
                Ok(()) => Toast::done(format!("Ended {name}")),
                Err(error) => Toast::failed(format!("Could not end {name}")).detail(error_text(&error)),
            };
            state.show_toast(toast);
        }
        Some(Action::Port(port_action)) => {
            apply_port_pill_action(ui, state, port_action);
        }
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        Some(Action::SetPriority(target, priority)) if state.sees_processes() => {
            state.show_toast(change_priority(state, target, priority));
        }
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        Some(Action::SetPriority(..)) => {}
        None => {}
    }
    if refresh {
        view.cache_dir_hints.clear();
    }
    state.process_page = view;
    if refresh {
        state.refresh_resources(ui.ctx());
    }
}

/// Well-known build and cache directories checked in O(1) without walking a workspace tree.
const KNOWN_WORKSPACE_CACHE_DIRS: &[&str] = &[
    "target",
    "node_modules",
    ".zig-cache",
    "zig-out",
    ".next",
    "dist",
    "build",
    ".venv",
    ".turbo",
    ".parcel-cache",
    ".pytest_cache",
    ".gradle",
];

/// Returns existing build/cache directories for `folder` using only direct `stat` probes (no walk).
pub fn detect_workspace_cache_dirs(folder: &str) -> Vec<String> {
    let root = Path::new(folder);
    let mut found = Vec::new();
    for &name in KNOWN_WORKSPACE_CACHE_DIRS {
        if root.join(name).is_dir() {
            found.push(name.to_owned());
        }
    }
    if let Some(base) = root.file_name().and_then(|s| s.to_str())
        && !base.is_empty()
        && let Ok(home) = std::env::var("HOME")
    {
        let user_cache = Path::new(&home).join(".cache").join(base);
        if user_cache.is_dir() {
            found.push(format!("~/.cache/{base}"));
        }
    }
    if let Ok(cargo_target) = std::env::var("CARGO_TARGET_DIR")
        && !cargo_target.is_empty()
    {
        let ct = Path::new(&cargo_target);
        if ct.is_dir() && !ct.starts_with(root) && root.join("Cargo.toml").is_file() {
            found.push(format!("CARGO_TARGET_DIR ({})", home_relative(ct)));
        }
    }
    found
}

struct FolderRow<'a> {
    size: FolderSize,
    folder: String,
    path: String,
    /// The agent that used the folder last stands for it.
    agent: &'a AgentEntry,
}

impl FolderRow<'_> {
    const fn bytes(&self) -> u64 {
        match self.size {
            FolderSize::Known(bytes) => bytes,
            FolderSize::Pending | FolderSize::Missing => 0,
        }
    }
}

/// Workspace folders matching `query`, largest first.
fn folder_rows<'a>(state: &'a AppState, query: &str) -> Vec<FolderRow<'a>> {
    let matches = |text: &str| text.to_lowercase().contains(query);
    let mut rows: Vec<_> = workspace_folders(&state.agents)
        .into_iter()
        .filter_map(|(folder, agents)| {
            let agent = agents.into_iter().max_by_key(|a| (a.updated_secs, &a.snapshot.id))?;
            let path = home_relative(Path::new(&folder));
            (matches(&path) || matches(&agent.project_label)).then(|| FolderRow {
                size: state.folder_sizes.get(&folder),
                folder,
                path,
                agent,
            })
        })
        .collect();
    rows.sort_by(|a, b| b.bytes().cmp(&a.bytes()).then_with(|| a.path.cmp(&b.path)));
    rows
}

fn cached_workspace_cache_dirs<'a>(
    cache_hints: &'a mut HashMap<String, Vec<String>>,
    folder: &str,
) -> &'a [String] {
    if !cache_hints.contains_key(folder) {
        if cache_hints.len() >= MAX_CACHE_DIR_HINTS {
            cache_hints.clear();
        }
        cache_hints.insert(folder.to_owned(), detect_workspace_cache_dirs(folder));
    }
    cache_hints.get(folder).map_or(&[], Vec::as_slice)
}

fn show_folders(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    filter: &mut String,
    cache_hints: &mut HashMap<String, Vec<String>>,
) -> Option<Action> {
    let query = filter.trim().to_lowercase();
    let folders = folder_rows(state, &query);
    let Some(largest) = folders.first().map(FolderRow::bytes) else {
        let (title, detail) = if query.is_empty() {
            ("No workspace folders", "Folders show up here once an agent works in one.")
        } else {
            ("No matching folders", "Try a project or part of its path.")
        };
        let clear = (!query.is_empty())
            .then(|| TextButton::new(ButtonKind::Secondary, "Clear filter"));
        if empty_state(ui, p, Icon::Folder, title, detail, clear) {
            filter.clear();
            ui.ctx().request_repaint();
        }
        return None;
    };
    let mut action = show_folder_footprint_bar(ui, &folders, p, cache_hints);
    list_card(ui, p, |ui| {
        let count = folders.len();
        let row_h = ui_row(36.0);
        let inner_r = card_inner_radius(p);
        let (all, slot) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h * count as f32), Sense::hover());
        let clip = ui.clip_rect();
        let row_at = |y: f32| ((y - all.top()) / row_h).max(0.0) as usize;
        for i in row_at(clip.top())..count.min(row_at(clip.bottom()) + 1) {
            let row = &folders[i];
            let FolderRow { size, folder, path, agent } = row;
            let top = all.top() + row_h * i as f32;
            let rect = Rect::from_min_size(Pos2::new(all.left(), top), Vec2::new(all.width(), row_h));
            if i > 0 {
                paint_hairline(ui, p, rect);
            }
            let resp = ui
                .interact(rect, slot.id.with(path), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let hovered = resp.has_focus() || pointer_in(ui, rect);
            let (top_r, bottom_r) = (if i == 0 { inner_r } else { 0 }, if i + 1 == count { inner_r } else { 0 });
            let radius = CornerRadius { nw: top_r, ne: top_r, sw: bottom_r, se: bottom_r };
            paint_hover(ui, p, resp.id, rect, radius, hovered);
            paint_focus_ring(ui, p, rect, &resp);
            flow::opens(&resp);
            let cy = rect.center().y;
            let label = &agent.project_label;
            let icon_at = Pos2::new(rect.left() + 24.0, cy);
            let image = state.project_icon_for_cwd(&agent.snapshot.cwd);
            paint_project_icon(ui, icon_at, 16.0, image, agent.identity());
            let figure = match size {
                FolderSize::Known(bytes) => format_memory(*bytes),
                FolderSize::Pending => "Measuring".to_owned(),
                FolderSize::Missing => "Not found".to_owned(),
            };
            let (weight, color) = match size {
                FolderSize::Known(_) => (Weight::Medium, p.foreground),
                _ => (Weight::Regular, p.foreground_extra_muted),
            };
            let right = rect.right() - 16.0;
            let font = ui_font(weight, 12.0);
            paint_cached_text(
                ui.painter(),
                Pos2::new(right, cy),
                Align2::RIGHT_CENTER,
                figure,
                font,
                color,
            );
            let mut names_end = right - ui_row(84.0);
            if rect.width() >= ui_row(480.0) {
                const BAR_W: f32 = 120.0;
                let left = names_end - BAR_W;
                if matches!(size, FolderSize::Known(_)) {
                    let at = Pos2::new(left, (cy - 2.0).round_to_pixels(ui.pixels_per_point()));
                    let bar = Rect::from_min_size(at, Vec2::new(BAR_W, 4.0));
                    paint_meter(ui, p, bar, share(row.bytes(), largest), p.meter());
                }
                names_end = left - 16.0;
            }
            let caches = cached_workspace_cache_dirs(cache_hints, folder);
            let detail = if caches.is_empty() {
                path.clone()
            } else {
                let shown: Vec<&str> = caches.iter().take(2).map(String::as_str).collect();
                let extra = caches.len().saturating_sub(2);
                if extra > 0 {
                    format!("{path} · {} +{extra}", shown.join(", "))
                } else {
                    format!("{path} · {}", shown.join(", "))
                }
            };
            let left = rect.left() + 40.0;
            paint_name(ui, p, left, cy, names_end.max(left), (label, &detail), Weight::Medium);
            let title = agent.snapshot.display_title();
            resp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), format!("{label}, {path}"))
            });
            if resp.clicked() {
                action = Some(Action::Open(agent.snapshot.id.clone()));
            }
            let tip = if caches.is_empty() {
                format!("Open {title}")
            } else {
                format!("Open {title}\nBuild and cache folders: {}", caches.join(", "))
            };
            text_tooltip(resp, p, &tip, ui_font(Weight::Regular, 11.5));
        }
    });
    action
}

/// How a scrubbed value on a summary tile graph is formatted.
#[derive(Clone, Copy)]
enum TileScrubKind {
    Cpu,
    Memory,
    DiskRate,
    NetRate,
    DiskUsedBase(u64),
    CacheActivity,
}

/// Inline live sparkline inside a summary tile.
struct TileGraph {
    primary: Vec<f32>,
    primary_color: Color32,
    secondary: Option<(Vec<f32>, Color32)>,
    y_max: f32,
    window: GraphWindow,
    scrub: TileScrubKind,
}

impl TileGraph {
    fn series(&self) -> Vec<GraphSeries<'_>> {
        let mut series = vec![GraphSeries {
            values: &self.primary,
            color: self.primary_color,
            fill_alpha: 0.18,
        }];
        if let Some((values, color)) = &self.secondary {
            series.push(GraphSeries {
                values,
                color: *color,
                fill_alpha: 0.16,
            });
        }
        series
    }
}

/// What a tile says about the sample under the pointer.
struct PastFigures {
    value: String,
    age: String,
    /// The last line, where it changes with the value.
    foot: Option<String>,
    /// The value as a part of the latest one.
    part: f32,
}

impl PastFigures {
    fn at(graph: &TileGraph, hit: ScrubHit) -> Self {
        let first = graph.primary.get(hit.index).copied().unwrap_or(0.0);
        let second = graph
            .secondary
            .as_ref()
            .and_then(|(values, _)| values.get(hit.index).copied())
            .unwrap_or(0.0);
        let latest = graph.primary.last().copied().unwrap_or(0.0);
        let mut base = 0.0;
        let (value, foot) = match graph.scrub {
            TileScrubKind::Cpu => (format_cpu(first), None),
            TileScrubKind::Memory => (format_memory(first as u64), None),
            TileScrubKind::DiskRate => {
                let disk = DiskUse { read: first as u64, written: second as u64 };
                (format_rate(disk.total()), Some(disk_split(disk)))
            }
            TileScrubKind::NetRate => {
                let (received, sent) = (first as u64, second as u64);
                (format_rate(received + sent), Some(net_split(received, sent)))
            }
            TileScrubKind::DiskUsedBase(used) => {
                base = used as f32;
                (format_memory(used.saturating_add(first as u64)), None)
            }
            TileScrubKind::CacheActivity => {
                let share = first / (first + second).max(1.0);
                let counts = format!("{} hit, {} missed", first as u64, second as u64);
                (format!("{:.0}% hit", share * 100.0), Some(counts))
            }
        };
        let part = if base + latest > 0.0 { (base + first) / (base + latest) } else { 1.0 };
        Self { value, age: format_scrub_age(hit.samples_ago, graph.window), foot, part }
    }
}

/// One figure of the summary.
struct Tile {
    label: &'static str,
    icon: Icon,
    value: String,
    detail: String,
    foot: Foot,
    graph: Option<TileGraph>,
    tooltip: Option<String>,
}

/// The last line of a tile.
enum Foot {
    /// A filled share of something.
    Meter(f32, Color32),
    Text(String),
}

fn has_gpu_telemetry(state: &AppState) -> bool {
    !state.processes.snapshot.gpus.is_empty()
        || state
            .processes
            .snapshot
            .processes
            .iter()
            .any(|p| p.gpu > 0.0 || p.vram > 0)
}

fn format_gpu_device_line(gpu: &GpuInfo) -> String {
    let mut parts = Vec::new();
    if let Some(util) = gpu.utilization {
        parts.push(format_cpu(util));
    }
    if let (Some(used), Some(total)) = (gpu.vram_used, gpu.vram_total) {
        parts.push(format!("{} / {}", format_memory(used), format_memory(total)));
    } else if let Some(used) = gpu.vram_used {
        parts.push(format_memory(used));
    }
    if parts.is_empty() {
        format!("{} ({})", gpu.name, gpu.id)
    } else {
        format!("{} ({}): {}", gpu.name, gpu.id, parts.join(", "))
    }
}

/// How many processes there are, over which agents.
fn count_text(processes: &[ProcessInfo], remote_host: Option<&str>) -> String {
    let agents: HashSet<&str> = processes
        .iter()
        .filter_map(|p| match &p.owner {
            Owner::Agent { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    let noun = if processes.len() == 1 { "process" } else { "processes" };
    let agents = plural(agents.len(), "agent");
    match remote_host {
        Some(host) => format!("{} {noun} in {agents} on {host} (remote).", processes.len()),
        None => format!("{} {noun} in {agents} on this computer.", processes.len()),
    }
}

const DISK_ACTIVITY: &str = "Disk activity";
const PROCESS_IO: &str = "Process I/O";
const DATABASE_TILE: &str = "Database";

fn database_tile(
    p: &Palette,
    state: &AppState,
    window: GraphWindow,
    mode: ResourceMode,
    storage: &super::storage::StoragePage,
) -> Tile {
    let data = storage.tile_data(p, state, mode, window);
    let graph = (!data.primary.is_empty()).then_some(TileGraph {
        primary: data.primary,
        primary_color: data.primary_color,
        secondary: data.secondary,
        y_max: data.y_max,
        window,
        scrub: if data.scrub_is_activity {
            TileScrubKind::CacheActivity
        } else {
            TileScrubKind::DiskUsedBase(data.scrub_base)
        },
    });
    let foot = if let Some((share, color)) = data.foot_meter {
        Foot::Meter(share, color)
    } else {
        Foot::Text(data.foot_text.unwrap_or_default())
    };
    Tile {
        label: DATABASE_TILE,
        icon: Icon::Database,
        value: data.value,
        detail: data.detail,
        foot,
        graph,
        tooltip: Some(data.tooltip),
    }
}

fn show_database_summary_only(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    window: GraphWindow,
    selection: &mut Option<&'static str>,
    mode: ResourceMode,
    storage: &mut super::storage::StoragePage,
) -> Option<crate::ask::DatabaseCompactMode> {
    let tile = database_tile(p, state, window, mode, storage);
    let height = ui_row(if tile.graph.is_some() { 110.0 } else { 84.0 });
    let width = ui.available_width().min(ui_row(300.0));
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let response = ui
        .interact(rect, ui.scope_id().with(("summary", tile.label)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.clicked() {
        *selection = (*selection != Some(tile.label)).then_some(tile.label);
    }
    let selected = *selection == Some(tile.label);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, tile.label));
    let border = if selected {
        Stroke::new(2.0, p.accent_text())
    } else if response.hovered() || response.has_focus() {
        Stroke::new(1.0, p.border_accent)
    } else {
        Stroke::new(1.0, p.border)
    };
    let fill = tile_fill(p, selected, response.hovered() || response.has_focus());
    let scrubbing = paint_tile(ui, p, response.rect, &tile, fill, border);
    paint_focus_ring(ui, p, response.rect, &response);
    paint_icon(
        ui,
        if selected { Icon::ChevronDown } else { Icon::ChevronRight },
        Pos2::new(response.rect.right() - 18.0, response.rect.top() + ui_row(20.0)),
        14.0,
        if selected { p.accent_text() } else { p.foreground_muted },
    );
    if !scrubbing
        && let Some(tip) = &tile.tooltip
        && response.hovered()
    {
        text_tooltip(response, p, tip, ui_mono(11.0));
    }
    if selected {
        ui.add_space(8.0);
        let outcome = storage.show_detail(ui, p, state, window);
        if outcome.close {
            *selection = None;
            ui.ctx().request_repaint();
        }
        return outcome.daemon_compact;
    }
    None
}

fn process_io_label(state: &AppState) -> &'static str {
    if cfg!(windows) && state.sees_processes() {
        PROCESS_IO
    } else {
        DISK_ACTIVITY
    }
}

/// Totals over all tracked processes.
fn show_summary(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    window: GraphWindow,
    selection: &mut Option<&'static str>,
    mode: ResourceMode,
    storage: &mut super::storage::StoragePage,
) -> Option<crate::ask::DatabaseCompactMode> {
    let snapshot = &state.processes.snapshot;
    let cpu: f32 = snapshot.processes.iter().map(|p| p.cpu).sum();
    let memory: u64 = snapshot.processes.iter().map(|p| p.memory).sum();
    let disk: DiskUse = snapshot.processes.iter().map(|p| p.disk).sum();
    let proc_gpu: f32 = snapshot.processes.iter().map(|p| p.gpu).sum();
    let proc_vram: u64 = snapshot.processes.iter().map(|p| p.vram).sum();
    let gpu_util =
        summary_utilization(&snapshot.gpus).or_else(|| (proc_gpu > 0.0).then_some(proc_gpu));
    let vram_pair =
        summary_vram(&snapshot.gpus).or_else(|| (proc_vram > 0).then_some((proc_vram, 0)));
    let cores = snapshot.cores;
    let share_color = |share: f32| match share {
        0.95.. => Tone::Danger.fill(p),
        0.9.. => Tone::Warning.fill(p),
        _ => p.meter(),
    };
    let cpu_share = cpu / (cores as f32 * 100.0);
    let memory_share = share(memory, snapshot.total_memory);
    let (history, win_tag) = match window {
        GraphWindow::FifteenMin if state.processes.history_15m.len() >= 2 => {
            (&state.processes.history_15m, "15m")
        }
        _ => (&state.processes.history, "2m"),
    };
    let has_graph = mode != ResourceMode::Simple && history.len() >= 2;

    let mut cpu_vals = Vec::new();
    let mut mem_vals = Vec::new();
    let mut read_vals = Vec::new();
    let mut write_vals = Vec::new();
    let mut gpu_vals = Vec::new();
    let mut vram_vals = Vec::new();
    let (mut peak_cpu, mut peak_mem, mut peak_r, mut peak_w) = (0.0f32, 0u64, 0u64, 0u64);
    let (mut peak_gpu, mut peak_vram) = (0.0f32, 0u64);
    if has_graph {
        cpu_vals.reserve(history.len());
        mem_vals.reserve(history.len());
        read_vals.reserve(history.len());
        write_vals.reserve(history.len());
        gpu_vals.reserve(history.len());
        vram_vals.reserve(history.len());
        for s in history {
            cpu_vals.push(s.cpu);
            mem_vals.push(s.memory as f32);
            read_vals.push(s.disk_read as f32);
            write_vals.push(s.disk_write as f32);
            let g = s.gpu.unwrap_or(0.0);
            let v = s.vram.unwrap_or(0);
            gpu_vals.push(g);
            vram_vals.push(v as f32);
            peak_cpu = peak_cpu.max(s.cpu);
            peak_mem = peak_mem.max(s.memory);
            peak_r = peak_r.max(s.disk_read);
            peak_w = peak_w.max(s.disk_write);
            peak_gpu = peak_gpu.max(g);
            peak_vram = peak_vram.max(v);
        }
    }
    let n = history.len();

    let (cpu_graph, cpu_tip) = if has_graph {
        let cpu_y_max = (peak_cpu * 1.15).max(100.0);
        (
            Some(TileGraph {
                primary: cpu_vals,
                primary_color: share_color(cpu_share),
                secondary: None,
                y_max: cpu_y_max,
                window,
                scrub: TileScrubKind::Cpu,
            }),
            Some(format!(
                "CPU history ({win_tag}, {n} samples)\nCurrent: {}\nPeak: {}",
                format_cpu(cpu),
                format_cpu(peak_cpu),
            )),
        )
    } else {
        (None, None)
    };

    let (mem_graph, mem_tip) = if has_graph {
        let mem_y_max = (peak_mem as f32 * 1.15).max(64.0 * 1_048_576.0);
        (
            Some(TileGraph {
                primary: mem_vals,
                primary_color: share_color(memory_share),
                secondary: None,
                y_max: mem_y_max,
                window,
                scrub: TileScrubKind::Memory,
            }),
            Some(format!(
                "Memory history ({win_tag}, {n} samples)\nCurrent: {}\nPeak: {}",
                format_memory(memory),
                format_memory(peak_mem),
            )),
        )
    } else {
        (None, None)
    };

    let (disk_graph, disk_tip) = if has_graph {
        let disk_y_max = (peak_r.max(peak_w) as f32 * 1.15).max(64.0 * 1024.0);
        (
            Some(TileGraph {
                primary: read_vals,
                primary_color: Tone::Info.fill(p),
                secondary: Some((write_vals, Tone::Warning.fill(p))),
                y_max: disk_y_max,
                window,
                scrub: TileScrubKind::DiskRate,
            }),
            Some(format!(
                "{} history ({win_tag}, {n} samples)\nCurrent: {}\nPeak: {} read, {} written",
                process_io_label(state),
                disk_text(disk),
                format_rate(peak_r),
                format_rate(peak_w),
            )),
        )
    } else {
        (None, None)
    };

    let mut tiles = vec![
        Tile {
            label: "CPU",
            icon: Icon::Cpu,
            value: format_cpu(cpu),
            detail: format!("{:.1} of {cores} cores", cpu / 100.0),
            foot: Foot::Meter(cpu_share, share_color(cpu_share)),
            graph: cpu_graph,
            tooltip: cpu_tip,
        },
        Tile {
            label: "Memory",
            icon: Icon::MemoryStick,
            value: format_memory(memory),
            detail: match snapshot.total_memory {
                0 => String::new(),
                total => format!("of {}", format_memory(total)),
            },
            foot: Foot::Meter(memory_share, share_color(memory_share)),
            graph: mem_graph,
            tooltip: mem_tip,
        },
        Tile {
            label: process_io_label(state),
            icon: Icon::Activity,
            value: format_rate(disk.total()),
            detail: String::new(),
            foot: Foot::Text(disk_split(disk)),
            graph: disk_graph,
            tooltip: disk_tip,
        },
    ];

    if let Some(util) = gpu_util {
        let gpu_share = (util / 100.0).clamp(0.0, 1.0);
        let util_gpus: Vec<&GpuInfo> = snapshot
            .gpus
            .iter()
            .filter(|g| g.utilization.is_some())
            .collect();
        let detail = match util_gpus.as_slice() {
            [only] => only.name.clone(),
            many if many.len() > 1 => format!("{} GPUs", many.len()),
            _ => "tracked processes".to_owned(),
        };
        let mut tip_lines = if has_graph {
            vec![
                format!("GPU history ({win_tag}, {n} samples)"),
                format!(
                    "Current: {}\nPeak: {}",
                    format_cpu(util),
                    format_cpu(peak_gpu)
                ),
            ]
        } else {
            vec![format!("GPU: {}", format_cpu(util))]
        };
        for gpu in &snapshot.gpus {
            tip_lines.push(format_gpu_device_line(gpu));
        }
        if proc_gpu >= 0.5 {
            tip_lines.push(format!("Tracked processes: {}", format_cpu(proc_gpu)));
        }
        let gpu_graph = has_graph.then(|| TileGraph {
            primary: gpu_vals,
            primary_color: share_color(gpu_share),
            secondary: None,
            y_max: (peak_gpu * 1.15).max(100.0),
            window,
            scrub: TileScrubKind::Cpu,
        });
        tiles.push(Tile {
            label: "GPU",
            icon: Icon::Gpu,
            value: format_cpu(util),
            detail,
            foot: Foot::Meter(gpu_share, share_color(gpu_share)),
            graph: gpu_graph,
            tooltip: Some(tip_lines.join("\n")),
        });
    }

    if let Some((vram_used, vram_total)) = vram_pair {
        let vram_share = share(vram_used, vram_total);
        let detail = if vram_total > 0 {
            format!("of {}", format_memory(vram_total))
        } else {
            "tracked".to_owned()
        };
        let mut tip_lines = if has_graph {
            let cur = if vram_total > 0 {
                format!(
                    "{} of {}",
                    format_memory(vram_used),
                    format_memory(vram_total)
                )
            } else {
                format_memory(vram_used)
            };
            vec![
                format!("VRAM history ({win_tag}, {n} samples)"),
                format!("Current: {cur}\nPeak: {}", format_memory(peak_vram)),
            ]
        } else {
            vec![format!("VRAM: {} {detail}", format_memory(vram_used))]
        };
        for gpu in &snapshot.gpus {
            if gpu.vram_used.is_some() || gpu.vram_total.is_some() {
                tip_lines.push(format_gpu_device_line(gpu));
            }
        }
        if proc_vram > 0 {
            tip_lines.push(format!("Tracked processes: {}", format_memory(proc_vram)));
        }
        let vram_graph = has_graph.then(|| TileGraph {
            primary: vram_vals,
            primary_color: share_color(vram_share),
            secondary: None,
            y_max: (peak_vram as f32 * 1.15).max(64.0 * 1_048_576.0),
            window,
            scrub: TileScrubKind::Memory,
        });
        let foot = if vram_total > 0 {
            Foot::Meter(vram_share, share_color(vram_share))
        } else {
            Foot::Text(String::new())
        };
        tiles.push(Tile {
            label: "VRAM",
            icon: Icon::Microchip,
            value: format_memory(vram_used),
            detail,
            foot,
            graph: vram_graph,
            tooltip: Some(tip_lines.join("\n")),
        });
    }

    if let Some(space) = snapshot.space {
        let used = space.total.saturating_sub(space.free);
        let used_share = share(used, space.total);
        let samples = disk_samples(history, space);
        let min_used = samples
            .iter()
            .map(|(_, sample)| sample.total.saturating_sub(sample.free))
            .min();
        let graph = min_used.filter(|_| has_graph && samples.len() >= 2).map(|min_used| {
            let baseline = min_used.saturating_sub(1024);
            let values: Vec<f32> = samples
                .iter()
                .map(|(_, sample)| (sample.total.saturating_sub(sample.free) - baseline) as f32)
                .collect();
            let peak = values.iter().copied().fold(0.0, f32::max);
            TileGraph {
                primary: values,
                primary_color: share_color(used_share),
                secondary: None,
                // A few megabytes are no slope on a disk.
                y_max: (peak * 1.15).max(1024.0_f32.powi(3)),
                window,
                scrub: TileScrubKind::DiskUsedBase(baseline),
            }
        });
        tiles.push(Tile {
            label: "Disk used",
            icon: Icon::HardDrive,
            value: format_memory(used),
            detail: format!("{} free", format_memory(space.free)),
            foot: Foot::Meter(used_share, share_color(used_share)),
            graph,
            tooltip: Some(format!(
                "{} free on the home filesystem",
                format_memory(space.free)
            )),
        });
    }

    let net = &state.fs_stats.snapshot.kernel.net;
    let tracked_net: NetUse = snapshot.processes.iter().map(|p| p.net).sum();
    let use_tracked_net = net.ifaces.is_empty() && snapshot.has_net_io;
    let net_history = match window {
        GraphWindow::FifteenMin if state.fs_stats.history_15m.len() >= 2 => {
            &state.fs_stats.history_15m
        }
        _ => &state.fs_stats.history,
    };
    let net_graph = if mode != ResourceMode::Simple && net_history.len() >= 2 && !net.ifaces.is_empty() {
        let peak = net_history
            .iter()
            .map(|s| s.rx_bps.max(s.tx_bps))
            .max()
            .unwrap_or(0);
        Some(TileGraph {
            primary: net_history.iter().map(|s| s.rx_bps as f32).collect(),
            primary_color: Tone::Info.fill(p),
            secondary: Some((
                net_history.iter().map(|s| s.tx_bps as f32).collect(),
                Tone::Warning.fill(p),
            )),
            y_max: (peak as f32 * 1.15).max(1024.0),
            window,
            scrub: TileScrubKind::NetRate,
        })
    } else if has_graph && use_tracked_net {
        let peak = history
            .iter()
            .map(|s| s.net_rx.max(s.net_tx))
            .max()
            .unwrap_or(0);
        Some(TileGraph {
            primary: history.iter().map(|s| s.net_rx as f32).collect(),
            primary_color: Tone::Info.fill(p),
            secondary: Some((
                history.iter().map(|s| s.net_tx as f32).collect(),
                Tone::Warning.fill(p),
            )),
            y_max: (peak as f32 * 1.15).max(1024.0),
            window,
            scrub: TileScrubKind::NetRate,
        })
    } else {
        None
    };
    let (net_rx_shown, net_tx_shown, has_any_net) = if !net.ifaces.is_empty() {
        (net.rx_bps, net.tx_bps, true)
    } else if use_tracked_net {
        (tracked_net.rx, tracked_net.tx, true)
    } else {
        (0, 0, false)
    };
    let (net_detail, net_tip) = if !net.ifaces.is_empty() && snapshot.has_net_io && tracked_net.total() > 0 {
        let rate = format_rate(tracked_net.total());
        (format!("{rate} TCP"), Some(format!("{rate} is TCP traffic of the processes in the list")))
    } else if use_tracked_net {
        ("TCP only".to_owned(), Some("TCP traffic of the processes in the list".to_owned()))
    } else {
        (String::new(), None)
    };
    tiles.push(Tile {
        label: "Network",
        icon: Icon::Network,
        value: if !has_any_net {
            NO_VALUE.to_owned()
        } else {
            format_rate(net_rx_shown.saturating_add(net_tx_shown))
        },
        detail: net_detail,
        foot: Foot::Text(if !has_any_net {
            String::new()
        } else {
            net_split(net_rx_shown, net_tx_shown)
        }),
        graph: net_graph,
        tooltip: net_tip,
    });

    tiles.push(database_tile(p, state, window, mode, storage));

    if selection.is_some_and(|label| !tiles.iter().any(|tile| tile.label == label)) {
        *selection = None;
    }
    let in_row = match ui.available_width() {
        width if width >= ui_row(800.0) && tiles.len() <= 5 => tiles.len(),
        width if width >= ui_row(640.0) && tiles.len() == 6 => 3,
        width if width >= ui_row(640.0) => tiles.len().min(4),
        _ => 2,
    };
    let height = ui_row(if tiles.iter().any(|tile| tile.graph.is_some()) {
        110.0
    } else {
        84.0
    });
    let mut cards = Vec::with_capacity(tiles.len());
    for (i, row_tiles) in tiles.chunks(in_row).enumerate() {
        if i > 0 {
            ui.add_space(TILE_GAP - ui.spacing().item_spacing.y);
        }
        let (row, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
        let width = ((row.width() + TILE_GAP) / row_tiles.len() as f32 - TILE_GAP).floor();
        for (i, tile) in row_tiles.iter().enumerate() {
            let left = row.left() + i as f32 * (width + TILE_GAP);
            let right = if i + 1 == row_tiles.len() {
                row.right()
            } else {
                left + width
            };
            let rect =
                Rect::from_min_max(Pos2::new(left, row.top()), Pos2::new(right, row.bottom()));
            let response = ui
                .interact(
                    rect,
                    ui.scope_id().with(("summary", tile.label)),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if response.clicked() {
                *selection = (*selection != Some(tile.label)).then_some(tile.label);
            }
            cards.push((tile, response));
        }
    }

    for (tile, response) in cards {
        let selected = *selection == Some(tile.label);
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, tile.label)
        });
        let border = if selected {
            Stroke::new(2.0, p.accent_text())
        } else if response.hovered() || response.has_focus() {
            Stroke::new(1.0, p.border_accent)
        } else {
            Stroke::new(1.0, p.border)
        };
        let fill = tile_fill(p, selected, response.hovered() || response.has_focus());
        let scrubbing = paint_tile(ui, p, response.rect, tile, fill, border);
        paint_focus_ring(ui, p, response.rect, &response);
        let disclosure = if selected {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        paint_icon(
            ui,
            disclosure,
            Pos2::new(
                response.rect.right() - 18.0,
                response.rect.top() + ui_row(20.0),
            ),
            14.0,
            if selected {
                p.accent_text()
            } else {
                p.foreground_muted
            },
        );
        if !scrubbing
            && let Some(tip) = &tile.tooltip
            && response.hovered()
        {
            text_tooltip(response, p, tip, ui_mono(11.0));
        }
    }

    let mut daemon_compact = None;
    if let Some(tile) = tiles.iter().find(|tile| *selection == Some(tile.label)) {
        ui.add_space(8.0);
        let close = if tile.label == DATABASE_TILE {
            let outcome = storage.show_detail(ui, p, state, window);
            daemon_compact = outcome.daemon_compact;
            outcome.close
        } else {
            show_summary_detail(ui, state, p, tile, history, window)
        };
        if close {
            *selection = None;
            ui.ctx().request_repaint();
        }
    }
    daemon_compact
}

fn disk_samples(
    history: &std::collections::VecDeque<PerfSample>,
    space: DiskSpace,
) -> Vec<(crate::time::Instant, DiskSpace)> {
    let mut samples: Vec<_> = history
        .iter()
        .rev()
        .map_while(|sample| {
            sample
                .disk_space
                .filter(|(_, disk)| disk.total == space.total)
        })
        .collect();
    samples.reverse();
    samples
}

fn disk_growth(samples: &[(crate::time::Instant, DiskSpace)]) -> Option<(f64, f64)> {
    let (start, initial) = samples.first()?;
    let elapsed = samples.last()?.0.duration_since(*start).as_secs_f64();
    if elapsed < 60.0 || samples.len() < 4 {
        return None;
    }

    let n = samples.len() as f64;
    let (mut sum_t, mut sum_y, mut sum_tt, mut sum_ty) = (0.0, 0.0, 0.0, 0.0);
    for (time, space) in samples {
        let t = time.duration_since(*start).as_secs_f64();
        let y = (i128::from(initial.free) - i128::from(space.free)) as f64;
        sum_t += t;
        sum_y += y;
        sum_tt += t * t;
        sum_ty += t * y;
    }
    let slope = (sum_ty - sum_t * sum_y / n) / (sum_tt - sum_t * sum_t / n);
    Some((slope, elapsed))
}

fn disk_forecast(free: u64, growth: Option<(f64, f64)>) -> String {
    if free == 0 {
        return "Full".to_owned();
    }
    let Some((rate, _)) = growth else {
        return "Collecting at least one minute of history".to_owned();
    };
    if rate <= 0.0 {
        return "No fill time at the current trend".to_owned();
    }
    let seconds = free as f64 / rate;
    if seconds < 60.0 {
        "Under 1 min".to_owned()
    } else if seconds < 3600.0 {
        format!("About {} min", (seconds / 60.0).round() as u64)
    } else if seconds < 86400.0 {
        format!("About {:.1} hours", seconds / 3600.0)
    } else {
        format!("About {:.1} days", seconds / 86400.0)
    }
}

fn summary_stat(ui: &mut Ui, p: &Palette, name: &str, value: impl Into<String>) {
    let font = ui_font(Weight::Regular, 12.5);
    ui.label(egui::RichText::new(name).font(font.clone()).color(p.foreground_muted));
    ui.label(egui::RichText::new(value.into()).font(font).color(p.foreground));
    ui.end_row();
}

fn show_summary_history(ui: &mut Ui, p: &Palette, tile: &Tile) {
    let Some(graph) = &tile.graph else {
        if tile.value != NO_VALUE {
            ui.label(muted(p, "Collecting history"));
        }
        return;
    };
    let n = graph.primary.len();
    if n == 0 {
        return;
    }

    let (primary, secondary, format): (_, _, fn(f32) -> String) = match tile.label {
        "CPU" => ("Tracked CPU", "", format_cpu),
        "Memory" => ("Resident memory", "", |n| format_memory(n as u64)),
        "GPU" => ("GPU utilization", "", format_cpu),
        "VRAM" => ("VRAM used", "", |n| format_memory(n as u64)),
        DISK_ACTIVITY | PROCESS_IO => ("Read", "Write", |n| format_rate(n as u64)),
        "Network" => ("Receive", "Transmit", |n| format_rate(n as u64)),
        _ => ("Change in used space", "", |n| {
            let sign = if n < 0.0 {
                "−"
            } else if n > 0.0 {
                "+"
            } else {
                ""
            };
            format!("{sign}{}", format_memory(n.abs() as u64))
        }),
    };

    let (_, chart_rect) = ui.allocate_space(Vec2::new(ui.available_width(), ui_row(138.0)));
    let plot = Rect::from_min_max(
        chart_rect.min + Vec2::new(12.0, ui_row(34.0)),
        chart_rect.max - Vec2::new(12.0, ui_row(25.0)),
    );
    let painter = ui.painter_at(chart_rect);
    painter.rect(
        chart_rect,
        CornerRadius::same(chip_radius(p, 6)),
        p.surface0,
        Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );
    crate::render_cache::record_scrub_rect(plot);
    let hit = paint_area_graph_scrubbable(
        &painter,
        p,
        plot,
        PERF_HISTORY_LEN,
        graph.y_max,
        &graph.series(),
        &[],
        ui.ctx().pointer_hover_pos(),
    );
    let index = hit.map_or(n - 1, |hit| hit.index.min(n - 1));

    let primary_value = if tile.label == "Disk used" {
        graph.primary[index] - graph.primary[0]
    } else {
        graph.primary[index]
    };
    let mut legend = egui::text::LayoutJob::default();
    for (name, value, color) in std::iter::once((primary, primary_value, graph.primary_color))
        .chain(
            graph
                .secondary
                .iter()
                .map(|(values, color)| (secondary, values.get(index).copied().unwrap_or(0.0), *color)),
        )
    {
        let font = ui_font(Weight::Medium, 12.0);
        legend.append("● ", 0.0, egui::TextFormat::simple(font.clone(), color));
        legend.append(
            &format!("{name}  {}    ", format(value)),
            0.0,
            egui::TextFormat::simple(font, p.foreground),
        );
    }
    legend.wrap.max_width = plot.width();
    legend.wrap.max_rows = 1;
    let legend = painter.layout_job(legend);
    painter.galley(
        chart_rect.min + Vec2::new(12.0, ui_row(9.0)),
        legend,
        p.foreground,
    );
    let context = if let Some(hit) = hit {
        let age = format_scrub_age(hit.samples_ago, graph.window);
        format!("Sample {} of {n} · {age}", index + 1)
    } else {
        format!("{} window · {n} samples", graph.window.label())
    };
    let foot_y = chart_rect.bottom() - ui_row(8.0);
    let foot_font = ui_mono(11.0);
    let now_rect = paint_cached_text(
        &painter,
        Pos2::new(plot.right(), foot_y),
        Align2::RIGHT_BOTTOM,
        "Now",
        foot_font.clone(),
        p.foreground_muted,
    );
    let max_ctx_w = (now_rect.left() - plot.left() - 8.0).max(0.0);
    let ctx_galley = truncated_galley(&painter, &context, foot_font, p.foreground_muted, max_ctx_w);
    painter.galley(
        Pos2::new(plot.left(), foot_y - ctx_galley.size().y),
        ctx_galley,
        p.foreground_muted,
    );
}

/// The name column of the lists in the details, so that their values line up.
const DETAIL_NAME_WIDTH: f32 = 210.0;

/// The icon and title of the details below the figures.
pub(super) fn detail_heading(ui: &mut Ui, p: &Palette, icon: Icon, title: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
    paint_icon(ui, icon, rect.center(), 16.0, p.foreground_muted);
    ui.label(egui::RichText::new(title).font(super::settings::heading_font()).color(p.foreground));
}

fn show_summary_detail(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    tile: &Tile,
    history: &std::collections::VecDeque<PerfSample>,
    window: GraphWindow,
) -> bool {
    let label = tile.label;
    let snapshot = &state.processes.snapshot;
    let fs = &state.fs_stats.snapshot;
    let kernel = &fs.kernel;
    let peak = |get: fn(&PerfSample) -> u64| history.iter().map(get).max().unwrap_or(0);

    let mut close = false;
    card(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(ui_row(24.0));
                detail_heading(ui, p, tile.icon, &format!("{label} details"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close = IconButton::new(Icon::X, "Close resource details")
                        .small()
                        .show(ui, p)
                        .clicked();
                });
            });
            ui.add_space(8.0);
            show_summary_history(ui, p, tile);
            ui.add_space(10.0);
            let max_col = (ui.available_width() * 0.48).max(1.0);
            let min_col = ui_row(DETAIL_NAME_WIDTH).min(max_col);
            egui::Grid::new(("summary_details", label))
                .num_columns(2)
                .min_col_width(min_col)
                .max_col_width(max_col)
                .spacing([16.0, 5.0])
                .show(ui, |ui| {
                    let stat = |ui: &mut Ui, name, value: String| summary_stat(ui, p, name, value);
                    let bytes = |ui: &mut Ui, name, value| stat(ui, name, format_memory(value));
                    let rate = |ui: &mut Ui, name, value| stat(ui, name, format_rate(value));
                    let pressure = |ui: &mut Ui, psi: Option<crate::fs_stats::PsiIo>| {
                        if let Some(psi) = psi {
                            stat(
                                ui,
                                "Host stall time (10s / 1m / 5m)",
                                format!(
                                    "{:.2}% / {:.2}% / {:.2}%",
                                    psi.some_avg10, psi.some_avg60, psi.some_avg300,
                                ),
                            );
                        }
                    };
                    match label {
                        "CPU" => {
                            let cpu: f32 = snapshot.processes.iter().map(|p| p.cpu).sum();
                            let peak_cpu =
                                history.iter().map(|sample| sample.cpu).fold(0.0, f32::max);
                            stat(ui, "Tracked CPU", format_cpu(cpu));
                            stat(ui, "Peak tracked CPU", format_cpu(peak_cpu));
                            stat(ui, "Logical cores", snapshot.cores.to_string());
                            stat(
                                ui,
                                "Tracked processes",
                                snapshot.processes.len().to_string(),
                            );
                            pressure(ui, kernel.psi_cpu);
                        }
                        "Memory" => {
                            bytes(
                                ui,
                                "Tracked resident memory",
                                snapshot.processes.iter().map(|p| p.memory).sum(),
                            );
                            bytes(ui, "Peak tracked resident memory", peak(|s| s.memory));
                            bytes(ui, "Installed memory", snapshot.total_memory);
                            if fs.sampled_secs != 0 && kernel.mem.swap_total_bytes > 0 {
                                bytes(ui, "Host swap used", kernel.mem.swap_used_bytes);
                                bytes(ui, "Host swap capacity", kernel.mem.swap_total_bytes);
                            }
                            if fs.sampled_secs != 0
                                && (if state.is_remote_resources() { kernel.is_linux() } else { cfg!(target_os = "linux") })
                            {
                                bytes(ui, "Host dirty pages", kernel.mem.dirty_bytes);
                                bytes(ui, "Host writeback", kernel.mem.writeback_bytes);
                                stat(
                                    ui,
                                    "Host OOM kills since last sample",
                                    kernel.swap.oom_kills_delta.to_string(),
                                );
                                pressure(ui, kernel.psi_mem);
                            }
                            if !snapshot.workspace_cgroups.is_empty() {
                                let total_cg_mem: u64 =
                                    snapshot.workspace_cgroups.iter().map(|c| c.memory_bytes).sum();
                                stat(
                                    ui,
                                    "Workspace cgroups",
                                    format!(
                                        "{} active · {}",
                                        snapshot.workspace_cgroups.len(),
                                        format_memory(total_cg_mem),
                                    ),
                                );
                                for cg in snapshot.workspace_cgroups.iter().take(6) {
                                    let label = cg
                                        .workspace_id
                                        .as_deref()
                                        .and_then(|id| state.workspaces.get(id))
                                        .and_then(|ws| ws.title.as_deref())
                                        .or(cg.workspace_id.as_deref())
                                        .unwrap_or(&cg.name);
                                    let mem = match cg.memory_max_bytes {
                                        Some(max) => {
                                            format!("{} / {}", format_memory(cg.memory_bytes), format_memory(max))
                                        }
                                        None => format_memory(cg.memory_bytes),
                                    };
                                    let pids = match cg.pids_max {
                                        Some(max) => format!("{}/{} pids", cg.pids_current, max),
                                        None => format!("{} pids", cg.pids_current),
                                    };
                                    let oom = if cg.oom_kills > 0 {
                                        format!(" · OOM {}", cg.oom_kills)
                                    } else {
                                        String::new()
                                    };
                                    stat(ui, label, format!("{mem} · {pids}{oom}"));
                                }
                            }
                        }
                        DISK_ACTIVITY | PROCESS_IO => {
                            let disk: DiskUse = snapshot.processes.iter().map(|p| p.disk).sum();
                            rate(ui, "Tracked reads", disk.read);
                            rate(ui, "Tracked writes", disk.written);
                            rate(ui, "Peak tracked reads", peak(|s| s.disk_read));
                            rate(ui, "Peak tracked writes", peak(|s| s.disk_write));
                            pressure(ui, kernel.psi_io);
                            for device in &kernel.devices {
                                let busy = device
                                    .busy_pct
                                    .map_or(String::new(), |busy| format!(" · {busy:.1}% busy"));
                                summary_stat(
                                    ui,
                                    p,
                                    &device.name,
                                    format!(
                                        "{} read · {} written · queue {}{}",
                                        format_rate(device.read_bps),
                                        format_rate(device.write_bps),
                                        device.queue_depth,
                                        busy,
                                    ),
                                );
                            }
                        }
                        "Disk used" => {
                            if let Some(space) = snapshot.space {
                                let used = space.total.saturating_sub(space.free);
                                bytes(ui, "Home filesystem capacity", space.total);
                                bytes(ui, "Home filesystem used or reserved", used);
                                stat(
                                    ui,
                                    "Available to the user",
                                    format!("{} ({} bytes)", format_memory(space.free), space.free),
                                );
                                stat(
                                    ui,
                                    "Used or reserved",
                                    format!("{:.2}%", share(used, space.total) * 100.0),
                                );
                                let fine = disk_samples(&state.processes.history, space);
                                let coarse = disk_samples(&state.processes.history_15m, space);
                                let mut samples = coarse;
                                if let Some(&(start, _)) = fine.first() {
                                    samples.retain(|(time, _)| *time < start);
                                    samples.extend(fine);
                                }
                                let growth = disk_growth(&samples);
                                stat(
                                    ui,
                                    "Estimated time until full",
                                    disk_forecast(space.free, growth),
                                );
                                if let Some((slope, span)) = growth {
                                    let direction = if slope > 0.0 { "added" } else { "freed" };
                                    stat(
                                        ui,
                                        "Recent trend",
                                        format!(
                                            "{} {direction} per hour over {:.1} min",
                                            format_memory((slope.abs() * 3600.0) as u64),
                                            span / 60.0,
                                        ),
                                    );
                                }
                            }
                            for mount in &fs.filesystems {
                                if let Some(space) = mount.space {
                                    let inodes = space.inode_pct().map_or(String::new(), |used| {
                                        format!(" · {used:.1}% inodes used")
                                    });
                                    summary_stat(
                                        ui,
                                        p,
                                        &mount.mount_point,
                                        format!(
                                            "{} · {} available of {}{}",
                                            mount.fstype,
                                            format_memory(space.avail_bytes),
                                            format_memory(space.total_bytes),
                                            inodes,
                                        ),
                                    );
                                }
                            }
                        }
                        "Network" => {
                            let net = &kernel.net;
                            if snapshot.has_net_io {
                                let tracked: NetUse =
                                    snapshot.processes.iter().map(|p| p.net).sum();
                                rate(ui, "Tracked TCP receive", tracked.rx);
                                rate(ui, "Tracked TCP transmit", tracked.tx);
                                rate(ui, "Peak tracked receive", peak(|s| s.net_rx));
                                rate(ui, "Peak tracked transmit", peak(|s| s.net_tx));
                            }
                            if net.ifaces.is_empty() {
                                if !snapshot.has_net_io {
                                    stat(
                                        ui,
                                        "Host network",
                                        if fs.sampled_secs == 0 {
                                            "Waiting for telemetry".to_owned()
                                        } else {
                                            "No interface telemetry available".to_owned()
                                        },
                                    );
                                }
                            } else {
                                rate(ui, "Host receive", net.rx_bps);
                                rate(ui, "Host transmit", net.tx_bps);
                                let network_history = match window {
                                    GraphWindow::FifteenMin if state.fs_stats.history_15m.len() >= 2 => {
                                        &state.fs_stats.history_15m
                                    }
                                    _ => &state.fs_stats.history,
                                };
                                rate(
                                    ui,
                                    "Peak host receive",
                                    network_history.iter().map(|s| s.rx_bps).max().unwrap_or(0),
                                );
                                rate(
                                    ui,
                                    "Peak host transmit",
                                    network_history.iter().map(|s| s.tx_bps).max().unwrap_or(0),
                                );
                                for iface in &net.ifaces {
                                    let errors = if state.sees_processes() {
                                        format!(
                                            " · {} RX errors · {} TX errors",
                                            iface.rx_errs, iface.tx_errs
                                        )
                                    } else {
                                        String::new()
                                    };
                                    summary_stat(
                                        ui,
                                        p,
                                        &iface.name,
                                        format!(
                                            "{} received · {} sent{errors}",
                                            format_rate(iface.rx_bps),
                                            format_rate(iface.tx_bps),
                                        ),
                                    );
                                }
                            }
                        }
                        "GPU" | "VRAM" => {
                            for gpu in &snapshot.gpus {
                                let slot = gpu.pci_slot.as_deref().unwrap_or(&gpu.id);
                                summary_stat(
                                    ui,
                                    p,
                                    &gpu.name,
                                    format!(
                                        "{} · {slot} · {} GPU · {} / {} VRAM",
                                        gpu.driver,
                                        gpu.utilization.map_or(NO_VALUE.to_owned(), format_cpu),
                                        gpu.vram_used.map_or(NO_VALUE.to_owned(), format_memory),
                                        gpu.vram_total.map_or(NO_VALUE.to_owned(), format_memory),
                                    ),
                                );
                            }
                            if label == "GPU" {
                                stat(
                                    ui,
                                    "Peak GPU utilization",
                                    format_cpu(
                                        history.iter().filter_map(|s| s.gpu).fold(0.0, f32::max),
                                    ),
                                );
                            } else {
                                bytes(ui, "Peak VRAM used", peak(|s| s.vram.unwrap_or(0)));
                            }
                        }
                        _ => {}
                    }
                });

            let process_metric: Option<fn(&ProcessInfo) -> (f64, String)> = match label {
                "CPU" => Some(|p| (f64::from(p.cpu), format_cpu(p.cpu))),
                "Memory" => Some(|p| (p.memory as f64, format_memory(p.memory))),
                DISK_ACTIVITY | PROCESS_IO => Some(|p| {
                    (
                        p.disk.total() as f64,
                        format!(
                            "{} read · {} written",
                            format_rate(p.disk.read),
                            format_rate(p.disk.written),
                        ),
                    )
                }),
                "GPU" => Some(|p| (f64::from(p.gpu), format_cpu(p.gpu))),
                "VRAM" => Some(|p| (p.vram as f64, format_memory(p.vram))),
                "Network" if snapshot.has_net_io => {
                    Some(|p| (p.net.total() as f64, net_split(p.net.rx, p.net.tx)))
                }
                _ => None,
            };
            if let Some(metric) = process_metric {
                let mut top: Vec<_> = snapshot
                    .processes
                    .iter()
                    .filter_map(|process| {
                        let (value, text) = metric(process);
                        (value > 0.0).then_some((process, value, text))
                    })
                    .collect();
                top.sort_unstable_by(|a, b| {
                    b.1.total_cmp(&a.1).then_with(|| a.0.pid.cmp(&b.0.pid))
                });
                if !top.is_empty() {
                    ui.add_space(10.0);
                    ui.label(
                        egui::RichText::new("Top tracked processes")
                            .font(ui_font(Weight::Medium, 13.0))
                            .color(p.foreground),
                    );
                    ui.add_space(4.0);
                    let max_col = (ui.available_width() * 0.48).max(1.0);
                    let min_col = ui_row(DETAIL_NAME_WIDTH).min(max_col);
                    egui::Grid::new(("summary_processes", label))
                        .num_columns(2)
                        .min_col_width(min_col)
                        .max_col_width(max_col)
                        .spacing([16.0, 5.0])
                        .show(ui, |ui| {
                            for (process, _, text) in top.into_iter().take(5) {
                                summary_stat(
                                    ui,
                                    p,
                                    &format!("{} · PID {}", process.name, process.pid),
                                    text,
                                );
                            }
                        });
                }
            }
        });
    close
}

fn share(part: u64, whole: u64) -> f32 {
    if whole == 0 {
        0.0
    } else {
        (part as f64 / whole as f64) as f32
    }
}

pub(crate) fn disk_text(disk: DiskUse) -> String {
    let (read, written) = (format_rate(disk.read), format_rate(disk.written));
    format!("{read} read, {written} written")
}

/// Both directions in the unit of the larger one.
pub(crate) fn net_split(received: u64, sent: u64) -> String {
    let (unit, size) = rate_unit(received.max(sent));
    format!("↓ {}  ↑ {} {unit}", rate_figure(received, size), rate_figure(sent, size))
}

/// Both directions in the unit that [`format_rate`] picks for their total.
fn disk_split(disk: DiskUse) -> String {
    let (_, size) = rate_unit(disk.total());
    let (read, written) = (rate_figure(disk.read, size), rate_figure(disk.written, size));
    format!("{read} read, {written} written")
}

/// The graphs of a tile need a light ground, so the frame alone marks it in the Windows 2000 theme.
fn tile_fill(p: &Palette, selected: bool, hovered: bool) -> Color32 {
    if selected && !p.win2k {
        p.surface_selected
    } else if hovered {
        p.surface1.blend(hover_fill(p))
    } else {
        p.surface1
    }
}

fn paint_tile(
    ui: &Ui,
    p: &Palette,
    rect: Rect,
    tile: &Tile,
    fill: Color32,
    border: Stroke,
) -> bool {
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(card_radius(p)),
        fill,
        border,
        egui::StrokeKind::Inside,
    );
    let x = rect.left() + TILE_PAD;
    let max = rect.width() - 2.0 * TILE_PAD;
    let muted = p.foreground_muted;
    let small = ui_font(Weight::Medium, 12.0);
    let label_y = rect.top() + ui_row(20.0);
    const LABEL_X: f32 = 20.0;
    paint_icon(ui, tile.icon, Pos2::new(x + 7.0, label_y), 14.0, muted);
    let label_max = (max - 16.0 - LABEL_X).max(0.0);
    paint_truncated_text(painter, x + LABEL_X, label_y, label_max, tile.label, small, muted);
    let mut past = None;
    if let Some(graph) = &tile.graph {
        let foot_top = match &tile.foot {
            Foot::Meter(_, _) => (rect.bottom() - ui_row(22.0)).round_to_pixels(ui.pixels_per_point()),
            Foot::Text(_) => (rect.bottom() - ui_row(26.0)).round_to_pixels(ui.pixels_per_point()),
        };
        let graph_top = (rect.top() + ui_row(58.0)).round_to_pixels(ui.pixels_per_point());
        if foot_top - graph_top >= 12.0 {
            let graph_rect = Rect::from_min_max(
                Pos2::new(x, graph_top),
                Pos2::new(rect.right() - TILE_PAD, foot_top),
            );
            crate::render_cache::record_scrub_rect(graph_rect);
            let pointer = ui.ctx().pointer_hover_pos();
            if let Some(hit) = paint_area_graph_scrubbable(
                painter,
                p,
                graph_rect,
                PERF_HISTORY_LEN,
                graph.y_max,
                &graph.series(),
                &[],
                pointer,
            ) {
                past = Some(PastFigures::at(graph, hit));
            }
        }
    }
    let (value, detail) = past
        .as_ref()
        .map_or((&tile.value, &tile.detail), |past| (&past.value, &past.age));
    let y = rect.top() + ui_row(44.0);
    let large = ui_font(Weight::SemiBold, 18.0);
    let value = truncated_galley(painter, value, large, p.foreground, max);
    let value_top = row_galley_top(painter, y, &value);
    // The detail is left out where only a stub of it would fit.
    let regular = ui_font(Weight::Regular, 12.0);
    let detail_x = x + value.size().x + TILE_DETAIL_GAP;
    let detail_max = rect.right() - TILE_PAD - detail_x;
    if !detail.is_empty() && detail_max > 0.0 {
        let full = cached_no_wrap_galley(painter, detail, regular.clone(), muted);
        let detail = if full.size().x <= detail_max {
            Some(full)
        } else if detail_max >= 72.0 {
            Some(truncated_galley(
                painter,
                detail,
                regular.clone(),
                muted,
                detail_max,
            ))
        } else {
            None
        };
        if let Some(detail) = detail {
            let detail_top = value_top + first_baseline(&value) - first_baseline(&detail);
            painter.galley(Pos2::new(detail_x, detail_top), detail, muted);
        }
    }
    painter.galley(Pos2::new(x, value_top), value, p.foreground);
    match &tile.foot {
        Foot::Meter(share, color) => {
            let bar = Rect::from_min_size(
                Pos2::new(x, (rect.bottom() - ui_row(18.0)).round_to_pixels(ui.pixels_per_point())),
                Vec2::new(max, 4.0),
            );
            let share = share * past.as_ref().map_or(1.0, |past| past.part);
            paint_meter(ui, p, bar, share, *color);
        }
        Foot::Text(text) => {
            let y = rect.bottom() - ui_row(16.0);
            let text = past.as_ref().and_then(|past| past.foot.as_ref()).unwrap_or(text);
            paint_truncated_text(painter, x, y, max, text, regular, muted);
        }
    }
    past.is_some()
}

/// Between the figure of a tile and its detail.
const TILE_DETAIL_GAP: f32 = 6.0;

/// Right edges of the columns in a row, and whether the CPU column has room for its bar.
struct Columns {
    cpu: f32,
    memory: Option<f32>,
    gpu: Option<f32>,
    vram: Option<f32>,
    disk: Option<f32>,
    net: Option<f32>,
    pid: Option<f32>,
    name: f32,
    bars: bool,
    bar_w: f32,
    cpu_w: f32,
}

impl Columns {
    fn new(row: Rect, show_gpu: bool, show_net: bool, mode: ResourceMode) -> Self {
        let at_least = |width: f32| row.width() >= ui_row(width);
        let mut right = row.right() - ACTION_W;
        if !show_gpu || mode == ResourceMode::Simple {
            let bars = mode != ResourceMode::Simple && at_least(640.0);
            let pid = (mode == ResourceMode::Expert && bars).then_some(right);
            if pid.is_some() {
                right -= ui_row(PID_W);
            }
            let less = if at_least(480.0) { 0.0 } else { TIGHTER_BY };
            let figure_w = ui_row(FIGURE_W - less);
            let net = (show_net && mode != ResourceMode::Simple && at_least(520.0)).then_some(right);
            if net.is_some() {
                right -= figure_w;
            }
            // In a narrow window names need the room more.
            let disk = (mode != ResourceMode::Simple && at_least(400.0)).then_some(right);
            if disk.is_some() {
                right -= figure_w;
            }
            let memory = at_least(280.0).then_some(right);
            let cpu = if memory.is_some() { right - figure_w } else { right };
            let cpu_text_w = ui_row(NARROW_CPU_W - less);
            let cpu_w = if bars { BAR_W + 12.0 } else { 0.0 } + cpu_text_w;
            return Self {
                cpu,
                memory,
                gpu: None,
                vram: None,
                disk,
                net,
                pid,
                name: cpu - cpu_w,
                bars,
                bar_w: BAR_W,
                cpu_w: cpu_text_w,
            };
        }

        let compact = show_net && !at_least(960.0);
        let bar_w = if compact { COMPACT_BAR_W } else { BAR_W };
        let pid_w = ui_row(if compact { COMPACT_PID_W } else { PID_W });
        let base_fig_w = if compact { COMPACT_FIGURE_W } else { FIGURE_W };
        let gpu_w = ui_row(if compact { COMPACT_GPU_W } else { GPU_W });
        let vram_w = ui_row(if compact { COMPACT_VRAM_W } else { VRAM_W });
        let base_cpu_w = if compact { COMPACT_CPU_W } else { NARROW_CPU_W };

        let bars = at_least(if compact { 760.0 } else { 780.0 });
        let pid = (mode == ResourceMode::Expert && at_least(720.0)).then_some(right);
        if pid.is_some() {
            right -= pid_w;
        }
        let less = if at_least(540.0) { 0.0 } else { TIGHTER_BY };
        let figure_w = ui_row(base_fig_w - less);
        let net = (show_net && at_least(660.0)).then_some(right);
        if net.is_some() {
            right -= figure_w;
        }
        let disk = at_least(620.0).then_some(right);
        if disk.is_some() {
            right -= figure_w;
        }
        let vram = at_least(520.0).then_some(right);
        if vram.is_some() {
            right -= vram_w;
        }
        let gpu = at_least(460.0).then_some(right);
        if gpu.is_some() {
            right -= gpu_w;
        }
        let memory = at_least(340.0).then_some(right);
        let cpu = if memory.is_some() { right - figure_w } else { right };
        let cpu_text_w = ui_row(base_cpu_w - less);
        let cpu_w = if bars { bar_w + 10.0 } else { 0.0 } + cpu_text_w;
        Self {
            cpu,
            memory,
            gpu,
            vram,
            disk,
            net,
            pid,
            name: cpu - cpu_w,
            bars,
            bar_w,
            cpu_w: cpu_text_w,
        }
    }
}

struct ListeningPortItem {
    port: u16,
    pid: u32,
    process: String,
    owner_label: String,
}

fn show_listening_ports_bar(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    view: &mut ProcessPage,
) -> Option<Action> {
    let mut seen: HashSet<u16> = HashSet::new();
    let mut items: Vec<ListeningPortItem> = Vec::new();
    for proc in &state.processes.snapshot.processes {
        for &port in &proc.listening_ports {
            if !seen.insert(port) {
                continue;
            }
            let agent_id = state.agent_of(&proc.owner).map(|id| state.listed_agent(id).to_owned());
            let owner_label = match agent_id.as_deref().and_then(|id| state.agents.get(id)) {
                Some(entry) => entry.snapshot.display_title().to_owned(),
                None => match &proc.owner {
                    Owner::Paseo => "Daemon".to_owned(),
                    Owner::Terminal { .. } => "Terminal".to_owned(),
                    Owner::Script { name, .. } => name.clone(),
                    Owner::Agent { id, .. } => id.clone(),
                },
            };
            items.push(ListeningPortItem {
                port,
                pid: proc.pid,
                process: proc.name.clone(),
                owner_label,
            });
        }
    }
    if items.is_empty() {
        return None;
    }
    items.sort_by_key(|i| i.port);

    let mut action = None;
    list_card(ui, p, |ui| {
        let (rect, slot) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(34.0)), Sense::hover());
        let cy = rect.center().y;
        let mut x = rect.left() + 16.0;
        let label_w = paint_cached_text(
            ui.painter(),
            Pos2::new(x, cy),
            Align2::LEFT_CENTER,
            "Listening",
            ui_font(Weight::Medium, 11.5),
            p.foreground_muted,
        )
        .width();
        x += label_w + 12.0;

        let right_limit = rect.right() - 16.0;
        let chip_font = ui_mono(11.0);
        let chip_h = ui_row(20.0);
        let chip_r = CornerRadius::same(chip_radius(p, 5));
        let mut shown = 0usize;
        for item in &items {
            let chip_label = format!(":{} · {}", item.port, item.process);
            let max_text_w = (right_limit - x - 12.0).clamp(16.0, ui_row(150.0));
            let galley = truncated_galley(ui.painter(), &chip_label, chip_font.clone(), p.foreground, max_text_w);
            let cw = (galley.size().x + 12.0).ceil().min((right_limit - x).max(24.0));
            if x + cw > right_limit - 36.0 && shown > 0 {
                let rem = items.len() - shown;
                let text_rect = paint_cached_text(
                    ui.painter(),
                    Pos2::new(x, cy),
                    Align2::LEFT_CENTER,
                    format!("+{rem}"),
                    ui_mono(10.5),
                    p.foreground_extra_muted,
                );
                let more_resp = ui.interact(text_rect.expand(4.0), slot.id.with("ports_more"), Sense::hover());
                let hidden: Vec<String> = items[shown..]
                    .iter()
                    .map(|i| format!(":{} · {} ({})", i.port, i.process, i.owner_label))
                    .collect();
                text_tooltip(more_resp, p, &hidden.join("\n"), ui_font(Weight::Regular, 11.5));
                break;
            }
            let crect = Rect::from_min_size(
                Pos2::new(x, (cy - chip_h * 0.5).round_to_pixels(ui.pixels_per_point())),
                Vec2::new(cw, chip_h),
            );
            let resp = ui
                .interact(crect, slot.id.with(("port", item.port)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let is_local = state.is_local_host();
            let active_fwd = (!is_local)
                .then(|| state.port_forwards.find_forward_for_remote_port(item.port))
                .flatten();
            let active_filter = view.filter.trim() == format!(":{}", item.port);
            let hot = resp.hovered() || resp.has_focus() || has_open_menu(ui, &resp);
            let fill = if active_fwd.is_some() {
                if hot {
                    Tone::Success.color(p).gamma_multiply(if p.dark { 0.30 } else { 0.22 })
                } else {
                    Tone::Success.badge_fill(p)
                }
            } else if active_filter {
                Tone::Info.fill(p).gamma_multiply(if hot { 0.32 } else { 0.24 })
            } else if hot {
                hover_fill(p)
            } else {
                neutral_fill(p)
            };
            let border = if resp.has_focus() {
                p.border_focus
            } else if active_fwd.is_some() {
                Tone::Success.color(p)
            } else if active_filter {
                Tone::Info.fill(p)
            } else if hot {
                p.border_accent
            } else {
                p.border
            };
            ui.painter().rect(
                crect,
                chip_r,
                fill,
                Stroke::new(1.0, border),
                egui::StrokeKind::Inside,
            );
            let text_col = if active_fwd.is_some() {
                p.status_text(Tone::Success.color(p), p.surface1.blend(fill))
            } else if active_filter {
                p.status_text(Tone::Info.color(p), p.surface1.blend(fill))
            } else {
                p.foreground
            };
            let text_pos = Pos2::new(
                (crect.center().x - galley.size().x * 0.5).round(),
                row_galley_top(ui.painter(), crect.center().y, &galley),
            );
            ui.painter().galley(text_pos, galley, text_col);
            let spoken = if is_local {
                format!("Open local port {} ({}) in built-in browser", item.port, item.process)
            } else if let Some(fwd) = active_fwd {
                format!(
                    "Open forwarded port {} via local port {} in built-in browser",
                    item.port, fwd.local_port
                )
            } else {
                format!("Forward remote port {} ({}) to built-in browser", item.port, item.process)
            };
            resp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), spoken.clone())
            });
            if resp.clicked() {
                action = Some(Action::Port(PortPillAction::OpenInBrowser {
                    port: item.port,
                    label: Some(item.process.clone()),
                }));
            }
            context_menu(&resp, |ui| {
                if let Some(picked) = port_menu(ui, p, is_local, active_fwd, item.port, Some(&item.process)) {
                    action = Some(Action::Port(picked));
                }
            });
            let tip = if is_local {
                format!(
                    "http://127.0.0.1:{}\n{} (PID {}) · {}\nClick to open in built-in browser · Right-click for options",
                    item.port, item.process, item.pid, item.owner_label
                )
            } else if let Some(fwd) = active_fwd {
                format!(
                    "Remote :{} → {}\n{} (PID {}) · {}\nClick to open in built-in browser · Right-click for options",
                    item.port, fwd.local_http_url(), item.process, item.pid, item.owner_label
                )
            } else {
                format!(
                    "Remote :{}\n{} (PID {}) · {}\nClick to forward and open in built-in browser · Right-click for options",
                    item.port, item.process, item.pid, item.owner_label
                )
            };
            text_tooltip(resp, p, &tip, ui_font(Weight::Regular, 11.5));
            x += cw + 6.0;
            shown += 1;
        }
    });
    ui.add_space(10.0);
    action
}

struct FootprintSlice {
    key: String,
    label: String,
    filter_key: String,
    value: f64,
    formatted: String,
    detail: String,
    color: Color32,
}

/// Proportional strip of the projects that use the active resource. A project inside another has
/// its own slice.
fn show_footprint_bar(ui: &mut Ui, p: &Palette, view: &mut ProcessPage) {
    let metric = match view.column {
        SortColumn::Cpu => SortColumn::Cpu,
        SortColumn::Gpu => SortColumn::Gpu,
        SortColumn::Vram => SortColumn::Vram,
        SortColumn::Disk => SortColumn::Disk,
        SortColumn::Network => SortColumn::Network,
        SortColumn::Memory | SortColumn::Name | SortColumn::Pid => SortColumn::Memory,
    };
    let (metric_label, total_fmt): (&'static str, fn(f64) -> String) = match metric {
        SortColumn::Cpu => ("CPU share", |v| format_cpu(v as f32)),
        SortColumn::Gpu => ("GPU share", |v| format_cpu(v as f32)),
        SortColumn::Vram => ("VRAM share", |v| format_memory(v as u64)),
        SortColumn::Disk => ("Disk share", |v| format_rate(v as u64)),
        SortColumn::Network => ("Network share", |v| format_rate(v as u64)),
        _ => ("RAM share", |v| format_memory(v as u64)),
    };

    let mut slices: Vec<FootprintSlice> = Vec::new();
    for share in &view.shares {
        let val = match metric {
            SortColumn::Cpu => f64::from(share.cpu),
            SortColumn::Gpu => f64::from(share.gpu),
            SortColumn::Vram => share.vram as f64,
            SortColumn::Disk => share.disk as f64,
            SortColumn::Network => share.net as f64,
            _ => share.memory as f64,
        };
        if val <= 0.0 {
            continue;
        }
        let (label, filter_key, color) = match &share.kind {
            RowKind::Project { label, .. } => (
                label.clone(),
                label.clone(),
                if p.eink { crate::eink::grey(identity_color(label)) } else { identity_color(label) },
            ),
            RowKind::Paseo => ("Daemon".to_owned(), "daemon".to_owned(), p.accent_bright),
            RowKind::Leftover => (
                "Not in the sidebar".to_owned(),
                "not in the sidebar".to_owned(),
                leftover_color(p),
            ),
            _ => continue,
        };
        let nested = if share.has_nested { "\nWithout the projects inside it" } else { "" };
        slices.push(FootprintSlice {
            key: share.key.clone(),
            label,
            filter_key,
            value: val,
            formatted: total_fmt(val),
            detail: format!(
                "({} CPU · {}){nested}",
                format_cpu(share.cpu),
                format_memory(share.memory)
            ),
            color,
        });
    }
    if slices.len() < 2 {
        return;
    }
    slices.sort_by(|a, b| b.value.total_cmp(&a.value));
    let total: f64 = slices.iter().map(|s| s.value).sum();
    if total <= 0.0 {
        return;
    }

    list_card(ui, p, |ui| {
        let (rect, slot) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(34.0)), Sense::hover());
        let cy = rect.center().y;
        let x = rect.left() + 16.0;
        let lw = paint_cached_text(
            ui.painter(),
            Pos2::new(x, cy),
            Align2::LEFT_CENTER,
            metric_label,
            ui_font(Weight::Medium, 11.5),
            p.foreground_muted,
        )
        .width();

        let bar_left = x + lw + 12.0;
        let bar_right = rect.right() - 16.0;
        let bar_w = (bar_right - bar_left).max(1.0);
        let bar_h = ui_row(18.0);
        let bar_top = (cy - bar_h * 0.5).round_to_pixels(ui.pixels_per_point());
        let bar_bg = Rect::from_min_size(Pos2::new(bar_left, bar_top), Vec2::new(bar_w, bar_h));
        let outer_r = chip_radius(p, 4);
        let inner_r = chip_radius(p, 2);
        ui.painter()
            .rect_filled(bar_bg, CornerRadius::same(outer_r), neutral_fill(p));

        let mut cur_x = bar_left;
        let count = slices.len();
        for (i, slice) in slices.iter().enumerate() {
            let frac = (slice.value / total) as f32;
            let raw_w = if i + 1 == count {
                (bar_right - cur_x).max(0.0)
            } else {
                (bar_w * frac).max(4.0).min((bar_right - cur_x).max(0.0))
            };
            if raw_w < 2.0 {
                continue;
            }
            let gap = if i + 1 == count { 0.0 } else { 1.5 };
            let seg = Rect::from_min_size(
                Pos2::new(cur_x, bar_top),
                Vec2::new((raw_w - gap).max(2.0), bar_h),
            );
            let resp = ui
                .interact(seg, slot.id.with(("fp", &slice.key)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let active = view.filter.trim().eq_ignore_ascii_case(&slice.filter_key);
            let hot = active || resp.hovered() || resp.has_focus();
            let alpha = if hot { 0.88 } else { 0.68 };
            let cr = CornerRadius {
                nw: if i == 0 { outer_r } else { inner_r },
                sw: if i == 0 { outer_r } else { inner_r },
                ne: if i + 1 == count { outer_r } else { inner_r },
                se: if i + 1 == count { outer_r } else { inner_r },
            };
            ui.painter()
                .rect_filled(seg, cr, slice.color.gamma_multiply(alpha));
            if resp.has_focus() {
                ui.painter()
                    .rect_stroke(seg, cr, Stroke::new(1.0, p.border_focus), egui::StrokeKind::Inside);
            } else if hot {
                ui.painter()
                    .rect_stroke(seg, cr, Stroke::new(1.0, p.foreground), egui::StrokeKind::Inside);
            }
            let pct = (frac * 100.0).round() as u32;
            resp.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), active, format!("{}, {pct}%", slice.label))
            });
            paint_share_label(ui.painter(), seg, &slice.label, &format!("{pct}%"), share_text(p, slice.color, alpha));
            if resp.clicked() {
                if active {
                    view.filter.clear();
                } else {
                    view.filter = slice.filter_key.clone();
                }
                view.fold_depth = None;
                view.built_from = None;
                view.ui_rev = view.ui_rev.wrapping_add(1);
            }
            let pct = frac * 100.0;
            let tip = format!(
                "{} · {pct:.1}% of {metric_label}\n{} {}\nClick to filter",
                slice.label, slice.formatted, slice.detail
            );
            text_tooltip(resp, p, &tip, ui_font(Weight::Regular, 11.5));
            cur_x += raw_w;
        }
    });
    ui.add_space(10.0);
}

/// The share of what no project owns, quieter than the projects beside it.
fn leftover_color(p: &Palette) -> Color32 {
    p.foreground_muted.lerp_to_gamma(p.surface1, 0.4)
}

/// The label colour on a segment of the share bar, over its card and track.
fn share_text(p: &Palette, color: Color32, alpha: f32) -> Color32 {
    let under = p.surface1.blend(neutral_fill(p)).blend(color.gamma_multiply(alpha));
    p.status_text(p.foreground, under)
}

/// The name and the figure in a segment of a share bar. A long name is cut, the figure never is.
fn paint_share_label(painter: &egui::Painter, seg: Rect, name: &str, figure: &str, color: Color32) {
    let font = ui_font(Weight::Medium, 10.5);
    let figure = cached_no_wrap_galley(painter, figure, font.clone(), color);
    let room = seg.width() - 16.0 - figure.size().x;
    let name = truncated_galley(painter, name, font, color, room.max(0.0));
    if room < 8.0 || (name.elided && room < 28.0) {
        return;
    }
    let left = seg.left() + 6.0;
    let end = left + name.size().x + 4.0;
    for (x, galley) in [(left, name), (end, figure)] {
        painter.galley(Pos2::new(x, row_galley_top(painter, seg.center().y, &galley)), galley, color);
    }
}

/// Proportional disk-share bar above the Disk space folder list.
fn show_folder_footprint_bar(
    ui: &mut Ui,
    folders: &[FolderRow<'_>],
    p: &Palette,
    cache_hints: &mut HashMap<String, Vec<String>>,
) -> Option<Action> {
    let known: Vec<&FolderRow<'_>> = folders.iter().filter(|f| f.bytes() > 0).collect();
    if known.len() < 2 {
        return None;
    }
    let total: u64 = known.iter().map(|f| f.bytes()).sum();
    if total == 0 {
        return None;
    }
    let mut action = None;
    list_card(ui, p, |ui| {
        let (rect, slot) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(34.0)), Sense::hover());
        let cy = rect.center().y;
        let x = rect.left() + 16.0;
        let head = format!("Total {}", format_memory(total));
        let lw = paint_cached_text(
            ui.painter(),
            Pos2::new(x, cy),
            Align2::LEFT_CENTER,
            &head,
            ui_font(Weight::Medium, 11.5),
            p.foreground_muted,
        )
        .width();

        let bar_left = x + lw + 12.0;
        let bar_right = rect.right() - 16.0;
        let bar_w = (bar_right - bar_left).max(1.0);
        let bar_h = ui_row(18.0);
        let bar_top = (cy - bar_h * 0.5).round_to_pixels(ui.pixels_per_point());
        let bar_bg = Rect::from_min_size(Pos2::new(bar_left, bar_top), Vec2::new(bar_w, bar_h));
        let outer_r = chip_radius(p, 4);
        let inner_r = chip_radius(p, 2);
        ui.painter()
            .rect_filled(bar_bg, CornerRadius::same(outer_r), neutral_fill(p));

        let shown = known.len().min(8);
        let has_rest = known.len() > shown;
        let mut cur_x = bar_left;
        for (i, row) in known.iter().take(shown).enumerate() {
            let frac = (row.bytes() as f64 / total as f64) as f32;
            let is_last = i + 1 == shown && !has_rest;
            let raw_w = if is_last {
                (bar_right - cur_x).max(0.0)
            } else {
                (bar_w * frac).max(4.0).min((bar_right - cur_x).max(0.0))
            };
            if raw_w < 2.0 {
                continue;
            }
            let gap = if is_last { 0.0 } else { 1.5 };
            let seg = Rect::from_min_size(
                Pos2::new(cur_x, bar_top),
                Vec2::new((raw_w - gap).max(2.0), bar_h),
            );
            let color = identity_color(&row.agent.project_label);
            let color = if p.eink { crate::eink::grey(color) } else { color };
            let resp = ui
                .interact(seg, slot.id.with(("dfp", &row.folder)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let cr = CornerRadius {
                nw: if i == 0 { outer_r } else { inner_r },
                sw: if i == 0 { outer_r } else { inner_r },
                ne: if is_last { outer_r } else { inner_r },
                se: if is_last { outer_r } else { inner_r },
            };
            let hot = resp.hovered() || resp.has_focus();
            let alpha = if hot { 0.88 } else { 0.68 };
            ui.painter()
                .rect_filled(seg, cr, color.gamma_multiply(alpha));
            if resp.has_focus() {
                ui.painter()
                    .rect_stroke(seg, cr, Stroke::new(1.0, p.border_focus), egui::StrokeKind::Inside);
            } else if hot {
                ui.painter()
                    .rect_stroke(seg, cr, Stroke::new(1.0, p.foreground), egui::StrokeKind::Inside);
            }
            let size = format_memory(row.bytes());
            resp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), format!("{}, {size}", row.agent.project_label))
            });
            paint_share_label(ui.painter(), seg, &row.agent.project_label, &size, share_text(p, color, alpha));
            if resp.clicked() {
                action = Some(Action::Open(row.agent.snapshot.id.clone()));
            }
            let pct = frac * 100.0;
            let caches = cached_workspace_cache_dirs(cache_hints, &row.folder);
            let tip = if caches.is_empty() {
                format!(
                    "{} · {} ({pct:.1}%)\n{}\nClick to open workspace",
                    row.agent.project_label,
                    format_memory(row.bytes()),
                    row.path
                )
            } else {
                format!(
                    "{} · {} ({pct:.1}%)\n{}\nCaches: {}\nClick to open workspace",
                    row.agent.project_label,
                    format_memory(row.bytes()),
                    row.path,
                    caches.join(", ")
                )
            };
            text_tooltip(resp, p, &tip, ui_font(Weight::Regular, 11.5));
            cur_x += raw_w;
        }
        if has_rest {
            let rest_w = (bar_right - cur_x).max(0.0);
            let rest_bytes: u64 = known[shown..].iter().map(|r| r.bytes()).sum();
            if rest_w >= 2.0 && rest_bytes > 0 {
                let seg = Rect::from_min_size(Pos2::new(cur_x, bar_top), Vec2::new(rest_w, bar_h));
                let resp = ui.interact(seg, slot.id.with("dfp_other"), Sense::hover());
                let color = leftover_color(p);
                let alpha = if resp.hovered() { 0.88 } else { 0.68 };
                let cr = CornerRadius { nw: inner_r, sw: inner_r, ne: outer_r, se: outer_r };
                ui.painter().rect_filled(seg, cr, color.gamma_multiply(alpha));
                let rest_count = known.len() - shown;
                let size = format_memory(rest_bytes);
                let label = plural(rest_count, "other folder");
                paint_share_label(ui.painter(), seg, &label, &size, share_text(p, color, alpha));
                let pct = (rest_bytes as f64 / total as f64) * 100.0;
                text_tooltip(
                    resp,
                    p,
                    &format!("{label} · {size} ({pct:.1}%)"),
                    ui_font(Weight::Regular, 11.5),
                );
            }
        }
    });
    ui.add_space(10.0);
    action
}

pub(crate) fn format_uptime(started_at: i64) -> Option<String> {
    if started_at <= 0 {
        return None;
    }
    let now = jiff::Timestamp::now().as_second();
    Some(crate::display::format_duration_secs(now - started_at))
}

/// The details of a process under its row.
fn show_inspected(ui: &mut Ui, p: &Palette, info: &ProcessInfo, depth: u8, lines: u32, last: bool) {
    let bottom = if last { card_inner_radius(p) } else { 0 };
    let radius = CornerRadius { nw: 0, ne: 0, sw: bottom, se: bottom };
    let inset = FIRST_CHEVRON_X + f32::from(depth) * INDENT + 14.0;
    let rect = show_process_details(ui, p, info, None, inset, radius);
    paint_guides(ui, p, rect, None, depth, lines);
}

fn is_process(row: &Row) -> bool {
    matches!(row.kind, RowKind::Process { .. })
}

/// The icon of a process that runs a terminal or a script.
fn process_icon(row: &Row) -> Option<Icon> {
    match &row.kind {
        RowKind::Process { info, is_root: true } => match info.owner {
            Owner::Terminal { .. } => Some(Icon::SquareTerminal),
            Owner::Script { .. } => Some(Icon::Play),
            _ => None,
        },
        _ => None,
    }
}

/// The middle of the icon of a row `depth` deep.
fn icon_x(rect: Rect, depth: u8) -> f32 {
    rect.left() + FIRST_CHEVRON_X + f32::from(depth) * INDENT + 22.0
}

/// Paints a guide for each row around this one. The Windows 2000 theme joins the last one to the
/// row at `end`; `lines` are those that go on below.
fn paint_guides(ui: &Ui, p: &Palette, rect: Rect, end: Option<Pos2>, depth: u8, lines: u32) {
    if p.win2k {
        let center = Pos2::new(icon_x(rect, depth), end.map_or(rect.top(), |end| end.y));
        let icon = Rect::from_center_size(center, Vec2::splat(16.0));
        let to = end.map(|end| end.x);
        return win2k::paint_tree_lines(ui.painter(), icon, to, rect.y_range(), INDENT, depth.into(), lines);
    }
    for level in 0..depth {
        let x = rect.left() + FIRST_CHEVRON_X + f32::from(level) * INDENT;
        paint_vertical_rule(ui, x.floor(), rect.y_range(), p.tree_guide);
    }
}

fn show_column_titles(
    ui: &mut Ui,
    p: &Palette,
    view: &mut ProcessPage,
    show_gpu: bool,
    show_net: bool,
    io_column: &str,
) {
    let size = Vec2::new(ui.available_width(), ui_row(32.0));
    let (row, slot) = ui.allocate_exact_size(size, Sense::hover());
    let cy = row.center().y;
    let columns = Columns::new(row, show_gpu, show_net, view.mode);
    if p.win2k {
        win2k::paint_bevel(ui.painter(), row, win2k::FACE, win2k::Edge::Raised);
    }
    let font = ui_font(Weight::Medium, 12.0);
    let titles = [
        (SortColumn::Name, "Name", Some(row.left() + 16.0)),
        (SortColumn::Cpu, "CPU", Some(columns.cpu)),
        (SortColumn::Memory, "Memory", columns.memory),
        (SortColumn::Gpu, "GPU", columns.gpu),
        (SortColumn::Vram, "VRAM", columns.vram),
        (SortColumn::Disk, io_column, columns.disk),
        (SortColumn::Network, "Net", columns.net),
        (SortColumn::Pid, "PID", columns.pid),
    ];
    for (column, title, at) in titles {
        let Some(x) = at else { continue };
        let galley = cached_no_wrap_galley(ui.painter(), title, font.clone(), Color32::PLACEHOLDER);
        let text_w = galley.size().x;
        let left = if column == SortColumn::Name { x } else { x - text_w };
        let sorted = view.column == column;
        // The arrow stands on the free side of the title, so titles stay in line with the figures.
        let arrow_x = if column == SortColumn::Name {
            left + text_w + 10.0
        } else {
            left - 10.0
        };
        let hit = Rect::from_x_y_ranges(
            left.min(arrow_x - 6.0) - 4.0..=(left + text_w).max(arrow_x + 6.0) + 4.0,
            row.y_range(),
        );
        let resp = ui
            .interact(hit, slot.id.with(title), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        paint_focus_ring(ui, p, hit, &resp);
        let color = if sorted || resp.hovered() || resp.has_focus() {
            p.foreground
        } else {
            p.foreground_muted
        };
        let pos = Pos2::new(left, row_galley_top(ui.painter(), cy, &galley));
        ui.painter()
            .galley_with_override_text_color(pos, galley, color);
        if sorted {
            let from_top = (column == SortColumn::Name) == view.reversed;
            let arrow = match (from_top, p.win2k) {
                (true, false) => Icon::ArrowDown,
                (false, false) => Icon::ArrowUp,
                (true, true) => Icon::ChevronDown,
                (false, true) => Icon::ChevronUp,
            };
            paint_icon(ui, arrow, Pos2::new(arrow_x, cy), 12.0, color);
        }
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), sorted, title)
        });
        if resp.clicked() {
            view.reversed = sorted && !view.reversed;
            view.column = column;
            view.built_from = None;
        }
    }
    let depth = view.deepest_open_level();
    let (icon, tip) = if depth.is_some() {
        (
            Icon::ListChevronsDownUp,
            "Collapse one level. Hold to set depth.",
        )
    } else {
        (Icon::ListChevronsUpDown, "Expand all. Hold to set depth.")
    };
    let center = Pos2::new(row.right() - ACTION_W * 0.5, cy);
    let button = IconButton::new(icon, tip)
        .small()
        .show_at(ui, p, center, slot.id.with("fold"));
    let hold_id = button.id.with("held");
    let held = ui
        .ctx()
        .data(|data| data.get_temp::<bool>(hold_id))
        .unwrap_or(false);
    let remaining = ui.input(|input| {
        if button.is_pointer_button_down_on() && input.pointer.primary_down() {
            input
                .pointer
                .press_start_time()
                .map(|start| FOLD_HOLD_SECONDS - (input.time - start))
        } else {
            None
        }
    });
    let mut open = None;
    if let Some(remaining) = remaining {
        if !held {
            if remaining > 0.0 {
                ui.ctx().request_repaint_after(Duration::from_secs_f64(remaining));
            } else {
                ui.ctx().data_mut(|data| data.insert_temp(hold_id, true));
                open = Some(egui::SetOpenCommand::Bool(true));
            }
        }
    } else {
        if held {
            ui.ctx().data_mut(|data| data.remove::<bool>(hold_id));
        } else if button.clicked() {
            view.fold_to(depth);
            open = Some(egui::SetOpenCommand::Bool(false));
        }
    }

    egui::Popup::from_response(&button)
        .open_memory(open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .gap(4.0)
        .show(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.set_width(ui_row(176.0));
            menu_caption(ui, p, "Tree depth");
            let selected = depth.map_or(0, |depth| depth.saturating_add(1));
            let mut wanted = f32::from(selected);
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                slider(ui, p, &mut wanted, 0.0..=f32::from(view.max_depth.max(1)), 1.0, "Tree depth");
                ui.add_space(4.0);
                ui.label(muted(p, selected.to_string()));
                ui.add_space(8.0);
            });
            ui.add_space(4.0);
            let wanted = wanted as u8;
            if wanted != selected {
                view.fold_to(Some(wanted));
                ui.ctx().request_repaint();
            }
        });
}

/// What every row needs to draw itself.
struct ListContext<'a> {
    state: &'a AppState,
    p: &'a Palette,
    confirming: Option<(u32, u64)>,
    /// CPU use that fills a row's bar.
    full_bar: f32,
    show_gpu: bool,
    show_net: bool,
    sort_column: SortColumn,
    mode: ResourceMode,
    can_end: bool,
    show_qos: bool,
}

/// Sets `still_asking` when the pointer is on the row whose end button waits for a second click.
#[allow(clippy::too_many_arguments)]
fn show_row(
    ui: &mut Ui,
    list: &ListContext<'_>,
    rect: Rect,
    row: &Row,
    lines: u32,
    last: bool,
    inspected: bool,
    still_asking: &mut bool,
) -> Option<Action> {
    let (state, p) = (list.state, list.p);
    let is_leaf_process = row.open.is_none() && is_process(row);
    let is_clickable = row.open.is_some() || is_leaf_process;
    let sense = if is_clickable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let mut resp = ui.interact(rect, ui.scope_id().with(&row.key), sense);
    if is_clickable {
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    let hovered = resp.has_focus()
        || ui.ctx().memory(|m| {
            m.has_focus(resp.id.with("end"))
                || m.has_focus(resp.id.with("end").with("confirm"))
                || m.has_focus(resp.id.with("open"))
        })
        || pointer_in(ui, rect);
    let bottom = if last { card_inner_radius(p) } else { 0 };
    let radius = CornerRadius { nw: 0, ne: 0, sw: bottom, se: bottom };
    if inspected {
        ui.painter().rect_filled(rect, radius, selected_fill(p));
    }
    let is_lit = (hovered || has_open_menu(ui, &resp)) && !inspected;
    paint_hover(ui, p, resp.id, rect, radius, is_lit);
    paint_focus_ring(ui, p, rect, &resp);
    let p = &p.when_selected(inspected);
    flow::opens(&resp);
    let columns = Columns::new(rect, list.show_gpu, list.show_net, list.mode);
    let cy = rect.center().y;
    let mut left = rect.left() + FIRST_CHEVRON_X + f32::from(row.depth) * INDENT;
    // Most processes have no icon, so their name begins there.
    let gap = if process_icon(row).is_none() && is_process(row) { 3.0 } else { 0.0 };
    paint_guides(ui, p, rect, Some(Pos2::new(left + 14.0 - gap, cy)), row.depth, lines);
    if let Some(open) = row.open {
        let tint = if hovered {
            p.foreground
        } else {
            p.foreground_muted
        };
        // The boxes of the Windows 2000 theme stand on the lines.
        let x = if p.win2k { icon_x(rect, row.depth) - INDENT + 0.5 } else { left };
        paint_disclosure(ui, p, Pos2::new(x, cy), open, tint);
    }
    left += 14.0;

    let mut action = if resp.clicked() {
        if row.open.is_some() {
            Some(Action::Toggle(row.key.clone()))
        } else if is_leaf_process {
            Some(Action::Inspect(row.key.clone()))
        } else {
            None
        }
    } else {
        None
    };
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    // Inside a Flatpak a priority cannot be set, and this menu has nothing else.
    if list.can_end && !crate::host::is_flatpak() && let Some(picked) = priority_menu(p, &resp, row) {
        action = Some(picked);
    }
    let mut right = columns.name;
    if let RowKind::Agent { id } = &row.kind && list.show_qos && right - left >= ui_row(64.0) {
        let compact = right - left < ui_row(210.0);
        let size = Vec2::new(if compact { 32.0 } else { 132.0 }, ui_row(CONTROL_HEIGHT));
        let area = Rect::from_center_size(Pos2::new(right - size.x * 0.5, cy), size);
        let mut field = ui.new_child(egui::UiBuilder::new().id_salt(resp.id.with("qos"))
            .max_rect(area).layout(egui::Layout::right_to_left(egui::Align::Center)));
        let current = state.config.agent_priorities.get(id).copied().unwrap_or_default();
        let (response, chosen) = agent_priority(&mut field, p, id, current, compact);
        right = response.rect.left() - 4.0;
        if response.contains_pointer() || chosen.is_some() {
            action = chosen;
        }
    }
    let mut port_hit = false;
    if right - left >= ui_row(150.0) {
        let mut port_action = None;
        let label = match &row.kind {
            RowKind::Process { info, .. } => Some(info.name.as_str()),
            _ => None,
        };
        let (used, hit) = paint_interactive_ports(
            ui,
            p,
            list.state,
            resp.id.with("ports"),
            &row.listening_ports,
            label,
            left + 80.0..=right,
            cy,
            &mut port_action,
        );
        right -= used;
        port_hit = hit;
        if let Some(pa) = port_action {
            action = Some(Action::Port(pa));
        }
    }
    if port_hit && matches!(action, Some(Action::Toggle(_) | Action::Inspect(_))) {
        action = None;
    }
    let icon_at = Pos2::new(left + 8.0, cy);
    let name_at = left + 24.0;
    let mut pid = None;
    let mut end_confirming = false;
    let mut full_command = None;
    let name = match &row.kind {
        RowKind::Process { info, is_root } => {
            pid = Some(info.pid);
            if hovered && list.can_end && info.owner != Owner::Paseo {
                let id = (info.pid, info.started);
                let asked = list.confirming == Some(id);
                *still_asking |= asked;
                if asked {
                    pid = None;
                    end_confirming = true;
                }
                let has_children = row.open.is_some();
                if end_button(ui, p, rect, asked, has_children, resp.id.with("end")) {
                    action = Some(if asked {
                        Action::End(info.pid, info.name.clone())
                    } else {
                        Action::Confirm(id.0, id.1)
                    });
                }
            }
            let command = command_line(info);
            let (name, detail) = match &info.owner {
                Owner::Terminal { .. } if *is_root => ("Terminal", command.as_str()),
                Owner::Script { name, .. } if *is_root => (name.as_str(), command.as_str()),
                _ => (info.name.as_str(), info.args.as_str()),
            };
            let mut x = left;
            if let Some(icon) = process_icon(row) {
                paint_icon(ui, icon, icon_at, 14.0, p.foreground_muted);
                x = name_at;
            }
            let cut = paint_command(ui, p, x, cy, right, name, detail.trim());
            full_command = cut.then_some(command);
            info.name.as_str()
        }
        RowKind::Agent { id } => {
            let entry = state.agents.get(id)?;
            let snap = &entry.snapshot;
            let status = state.agent_status(id);
            paint_status_indicator(ui.painter(), icon_at, status, p, state.anim_time());
            if hovered {
                let center = Pos2::new(rect.right() - ACTION_W * 0.5, cy);
                let open = IconButton::new(Icon::ArrowRight, "Open agent").small();
                if open.show_at(ui, p, center, resp.id.with("open")).clicked() {
                    action = Some(Action::Open(id.clone()));
                }
            }
            let provider = provider_name(&state.providers, &snap.provider);
            let title = snap.display_title();
            paint_name(ui, p, name_at, cy, right, (title, &provider), Weight::Regular);
            title
        }
        RowKind::LeftoverAgent { label } => {
            paint_status_indicator(ui.painter(), icon_at, crate::protocol::AgentStatus::Idle, p, state.anim_time());
            paint_name(ui, p, name_at, cy, right, (label, ""), Weight::Regular);
            label
        }
        RowKind::Project { label, cwd, folder } => {
            let fallback = (identity_color(label), identity_initial(label));
            let image = state.project_icon_for_cwd(cwd);
            paint_project_icon(ui, icon_at, 16.0, image, fallback);
            let size = match state.folder_sizes.get(folder) {
                FolderSize::Known(bytes) => format!("{} on disk", format_memory(bytes)),
                _ => String::new(),
            };
            paint_name(ui, p, name_at, cy, right, (label, &size), Weight::Medium);
            label
        }
        RowKind::Leftover => {
            paint_icon(ui, Icon::Archive, icon_at, 16.0, p.foreground_muted);
            let text = ("Not in the sidebar", "archived agents");
            paint_name(ui, p, name_at, cy, right, text, Weight::Medium);
            text.0
        }
        RowKind::Paseo => {
            paint_icon(ui, Icon::Server, icon_at, 16.0, p.foreground_muted);
            let title = "Daemon";
            let detail = if list.can_end { "with plugins and hexu" } else { "with plugins" };
            let width = paint_truncated_text(
                ui.painter(),
                name_at,
                cy,
                right - name_at,
                title,
                ui_font(Weight::Medium, 13.0),
                p.foreground,
            );
            // Windows 2000 has no icon smaller than 16.
            let half = if p.win2k { 8.0 } else { 6.0 };
            let star_x = name_at + width + 6.0 + half;
            let detail_x = if star_x + half <= right {
                paint_icon(ui, Icon::Star, Pos2::new(star_x, cy), 12.0, p.status_warning);
                star_x + half + 6.0
            } else {
                name_at + width + 8.0
            };
            paint_detail(ui, p, detail_x, cy, right, detail);
            title
        }
    };

    let figure_limit = end_confirming.then(|| rect.right() - ui_row(78.0));
    paint_figures(ui, p, list, &columns, cy, row, pid, figure_limit);
    if let Some(open) = row.open {
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::DisclosureTriangle, ui.is_enabled(), open, name)
        });
    } else if is_leaf_process {
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), inspected, name)
        });
    }
    let disk_left = columns.vram.or(columns.gpu).or(columns.memory);
    let disk = disk_left
        .zip(columns.disk)
        .filter(|_| row.disk.total() >= 512 || row.session_disk >= 1024);
    let disk = disk.map(|(left, disk)| Rect::from_x_y_ranges(left + 12.0..=disk, rect.y_range()));
    let net_left = columns.disk.or(disk_left);
    let net = net_left
        .zip(columns.net)
        .filter(|_| row.net.total() >= 512 || row.session_net >= 1024);
    let net = net.map(|(left, net)| Rect::from_x_y_ranges(left + 12.0..=net, rect.y_range()));
    if let Some(net) = net.filter(|net| pointer_in(ui, *net)) {
        let resp = ui.interact(net, resp.id.with("net"), Sense::hover());
        let mut tip = net_split(row.net.rx, row.net.tx);
        if row.session_net >= 1024 {
            tip.push_str(&format!("\nSession total: {}", format_memory(row.session_net)));
        }
        tooltip(resp, p, &tip, None);
    } else if let Some(disk) = disk.filter(|disk| pointer_in(ui, *disk)) {
        let resp = ui.interact(disk, resp.id.with("disk"), Sense::hover());
        let mut tip = disk_text(row.disk);
        if row.session_disk >= 1024 {
            tip.push_str(&format!("\nSession total: {}", format_memory(row.session_disk)));
        }
        tooltip(resp, p, &tip, None);
    } else if let Some(command) = full_command {
        text_tooltip(resp, p, &command, ui_mono(12.0));
    }
    action
}

/// Paints interactive clickable port pills right-aligned inside `room`.
/// Left-click opens local ports directly in the built-in browser or starts a remote forward.
/// Right-click opens a context menu with built-in browser, external browser, copy URL, and stop.
/// Returns `(width_used, pointer_in_any_pill)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_interactive_ports(
    ui: &Ui,
    p: &Palette,
    state: &AppState,
    id_salt: egui::Id,
    ports: &[u16],
    process_label: Option<&str>,
    room: std::ops::RangeInclusive<f32>,
    cy: f32,
    action: &mut Option<PortPillAction>,
) -> (f32, bool) {
    if ports.is_empty() {
        return (0.0, false);
    }
    let is_local = state.is_local_host();
    let mut cursor_right = *room.end();
    let mut any_hit = false;

    // Show optional "+N" overflow chip when more than 2 ports exist.
    let pill_h = ui_row(16.0);
    let pill_r = CornerRadius::same(chip_radius(p, 4));
    let visible = if ports.len() > 2 { &ports[..1] } else { ports };
    let extra_count = ports.len().saturating_sub(visible.len());
    if extra_count > 0 {
        let extra_text = format!("+{extra_count}");
        let fill = neutral_fill(p);
        let color = p.foreground_muted;
        let galley = truncated_galley(ui.painter(), &extra_text, ui_mono(10.0), color, 40.0);
        let w = (galley.size().x + 8.0).ceil();
        let left = cursor_right - w;
        if left - 8.0 > *room.start() {
            let top = (cy - pill_h * 0.5).round_to_pixels(ui.pixels_per_point());
            let pill = Rect::from_min_size(Pos2::new(left, top), Vec2::new(w, pill_h));
            ui.painter().rect_filled(pill, pill_r, fill);
            let pos = Pos2::new(
                (pill.center().x - galley.size().x * 0.5).round(),
                row_galley_top(ui.painter(), cy, &galley),
            );
            ui.painter().galley(pos, galley, color);
            let extra_resp = ui.interact(pill, id_salt.with("more_ports"), Sense::hover());
            if extra_resp.hovered() || pointer_in(ui, pill) {
                any_hit = true;
            }
            let hidden = ports[visible.len()..]
                .iter()
                .map(|port| format!(":{port}"))
                .collect::<Vec<_>>()
                .join(", ");
            tooltip(extra_resp, p, &format!("Also listening on {hidden}"), None);
            cursor_right = left - 4.0;
        }
    }

    for &port in visible.iter().rev() {
        let active_fwd = (!is_local)
            .then(|| state.port_forwards.find_forward_for_remote_port(port))
            .flatten();
        let (tone, text, show_spinner) = match active_fwd.map(|f| &f.status) {
            Some(PortForwardStatus::Active) => {
                let fwd = active_fwd.unwrap();
                (
                    Tone::Success,
                    format!(":{port}→:{}", fwd.local_port),
                    false,
                )
            }
            Some(PortForwardStatus::Starting | PortForwardStatus::Reconnecting { .. }) => {
                (Tone::Warning, format!(":{port}"), true)
            }
            Some(PortForwardStatus::Error(_)) => (Tone::Danger, format!(":{port}!"), false),
            None => (Tone::Info, format!(":{port}"), false),
        };
        let base_fill = tone.badge_fill(p);
        let color = p.status_text(tone.color(p), p.surface1.blend(base_fill));
        let galley = truncated_galley(ui.painter(), &text, ui_mono(10.5), color, 108.0);
        let spin_w = if show_spinner { 12.0 } else { 0.0 };
        let width = (galley.size().x + 10.0 + spin_w).ceil();
        let left = cursor_right - width;
        if left - 8.0 <= *room.start() {
            break;
        }
        let top = (cy - pill_h * 0.5).round_to_pixels(ui.pixels_per_point());
        let pill = Rect::from_min_size(Pos2::new(left, top), Vec2::new(width, pill_h));
        let resp = ui
            .interact(pill, id_salt.with(port), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let hot = resp.hovered() || resp.has_focus() || has_open_menu(ui, &resp);
        if hot || pointer_in(ui, pill) {
            any_hit = true;
        }
        let fill = if hot {
            tone.color(p).gamma_multiply(if p.dark { 0.30 } else { 0.22 })
        } else {
            base_fill
        };
        ui.painter().rect_filled(pill, pill_r, fill);
        if resp.has_focus() {
            ui.painter().rect_stroke(
                pill,
                pill_r,
                Stroke::new(1.0, p.border_focus),
                egui::StrokeKind::Inside,
            );
        } else if hot {
            ui.painter().rect_stroke(
                pill,
                pill_r,
                Stroke::new(1.0, tone.color(p).gamma_multiply(0.55)),
                egui::StrokeKind::Inside,
            );
        }
        if show_spinner {
            let center = Pos2::new(pill.left() + 8.0, cy);
            if motion::effect(motion::Effect::StatusMotion) {
                paint_spinner(ui.painter(), center, 4.0, color, state.anim_time());
            } else {
                paint_waiting_ring(ui.painter(), center, 4.0, color);
            }
            ui.painter().galley(
                Pos2::new(pill.left() + 15.0, row_galley_top(ui.painter(), cy, &galley)),
                galley,
                color,
            );
        } else {
            let pos = Pos2::new(
                (pill.center().x - galley.size().x * 0.5).round(),
                row_galley_top(ui.painter(), cy, &galley),
            );
            ui.painter().galley(pos, galley, color);
        }

        let spoken = if is_local {
            format!("Open port {port} in built-in browser")
        } else if let Some(fwd) = active_fwd {
            match &fwd.status {
                PortForwardStatus::Active => format!(
                    "Open forwarded remote port {port} via local port {} in built-in browser",
                    fwd.local_port
                ),
                PortForwardStatus::Reconnecting { .. } => {
                    format!("Remote port {port} forward reconnecting")
                }
                PortForwardStatus::Starting => format!("Starting remote port {port} forward"),
                PortForwardStatus::Error(err) => {
                    format!("Remote port {port} forward error: {err}")
                }
            }
        } else {
            format!("Forward remote port {port} to built-in browser")
        };
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), spoken.clone())
        });

        if resp.clicked() {
            *action = Some(PortPillAction::OpenInBrowser {
                port,
                label: process_label.map(str::to_owned),
            });
        }

        context_menu(&resp, |ui| {
            if let Some(picked) = port_menu(ui, p, is_local, active_fwd, port, process_label) {
                *action = Some(picked);
            }
        });

        let tip = if is_local {
            format!("Open http://127.0.0.1:{port} in built-in browser\nRight-click for external browser or copy URL")
        } else if let Some(fwd) = active_fwd {
            match &fwd.status {
                PortForwardStatus::Active => format!(
                    "Forwarded :{port} → {}\nClick to open in built-in browser · Right-click to stop",
                    fwd.local_http_url()
                ),
                PortForwardStatus::Starting => format!("Starting to forward remote :{port}"),
                PortForwardStatus::Reconnecting { attempt, reason } => format!(
                    "Reconnecting forward for remote :{port} (attempt {attempt}){}",
                    reason
                        .as_deref()
                        .map(|r| format!(": {r}"))
                        .unwrap_or_default()
                ),
                PortForwardStatus::Error(err) => {
                    format!("Forward for remote :{port} failed: {err}")
                }
            }
        } else {
            format!("Click to forward remote :{port} and open it in the built-in browser\nRight-click for options")
        };
        tooltip(resp, p, &tip, None);
        cursor_right = left - 4.0;
    }

    let used = (*room.end() - cursor_right).max(0.0);
    (if used > 0.0 { used + 4.0 } else { 0.0 }, any_hit)
}

/// The rows of a port's menu. A port of another host has an address on this computer only while it is
/// forwarded.
fn port_menu(
    ui: &mut Ui,
    p: &Palette,
    is_local: bool,
    forward: Option<&PortForwardSummary>,
    port: u16,
    label: Option<&str>,
) -> Option<PortPillAction> {
    let mut picked = None;
    let mut row = |ui: &mut Ui, icon, label, danger, action: PortPillAction| {
        if menu_row(ui, p, MenuRow { icon: Some(icon), label, danger, ..Default::default() }).clicked() {
            picked = Some(action);
            ui.close();
        }
    };
    let is_here = is_local || forward.is_some();
    let open = if is_here { "Open in built-in browser" } else { "Forward and open in built-in browser" };
    row(ui, Icon::Globe, open, false, PortPillAction::OpenInBrowser { port, label: label.map(str::to_owned) });
    if is_here {
        row(ui, Icon::ExternalLink, "Open in external browser", false, PortPillAction::OpenExternal { port });
        let url = forward.map_or_else(|| format!("http://127.0.0.1:{port}"), PortForwardSummary::local_http_url);
        row(ui, Icon::Copy, "Copy URL", false, PortPillAction::CopyUrl(url));
    }
    if let Some(forward) = forward {
        menu_separator(ui, p);
        row(ui, Icon::X, "Stop forwarding", true, PortPillAction::StopForward(forward.id));
    }
    picked
}

/// What is typed into the form of [`show_port_forwards_card`].
#[derive(Clone, Debug, Default)]
struct PortForwardForm {
    /// Offers a port of this computer to the host, not the other way round.
    is_reverse: bool,
    port: String,
    /// The port on the host for [`Self::is_reverse`], which is `port` when empty.
    host_port: String,
    /// Whether the first field got the focus.
    is_focused: bool,
}

impl PortForwardForm {
    /// What the form asks for, once its ports are numbers.
    fn action(&self) -> Option<PortPillAction> {
        let number = |text: &str| text.trim().parse::<u16>().ok();
        let port = number(&self.port).filter(|port| *port > 0)?;
        if !self.is_reverse {
            return Some(PortPillAction::OpenInBrowser { port, label: None });
        }
        let remote_port = if self.host_port.trim().is_empty() { port } else { number(&self.host_port)? };
        Some(PortPillAction::StartReverse { local_port: port, remote_port })
    }
}

/// Whether [`show_port_forwards_card`] has something to show.
pub(crate) fn has_port_forwards(state: &AppState) -> bool {
    !state.port_forwards.forwards.is_empty() || !state.is_local_host() && state.features().network_tunnel
}

/// The forwarded ports, and a form for another one. `salt` tells apart the cards of two views.
pub(crate) fn show_port_forwards_card(ui: &mut Ui, state: &AppState, p: &Palette, salt: &str) -> Option<PortPillAction> {
    let form_id = egui::Id::unique((salt, "port_forward_form"));
    let mut form = ui.data(|d| d.get_temp::<PortForwardForm>(form_id));
    let can_add = !state.is_local_host() && state.features().network_tunnel;
    let host = match &state.connection {
        ConnectionState::Connected(info) if !info.hostname.is_empty() => info.hostname.as_str(),
        _ => "the host",
    };
    let mut action = None;
    let radius = card_radius(p);
    let fill = if p.win2k || p.nextstep {
        Color32::TRANSPARENT
    } else if p.glass.is_some() {
        Color32::from_rgba_unmultiplied(p.surface1.r(), p.surface1.g(), p.surface1.b(), 212)
    } else {
        p.surface1
    };
    let frame = egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(radius))
        .inner_margin(egui::Margin::symmetric(12, 6));
    let shown = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 6.0;
        let row = Vec2::new(ui.available_width(), ui_row(CONTROL_HEIGHT));
        ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let add = TextButton::new(ButtonKind::Secondary, "Forward a port").icon(Icon::Plus);
            if can_add && form.is_none() && add.show(ui, p).clicked() {
                form = Some(PortForwardForm::default());
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let title = egui::RichText::new("Port forwarding").font(ui_font(Weight::Medium, 13.0));
                ui.add(egui::Label::new(title.color(p.foreground)).truncate());
            });
        });
        for forward in &state.port_forwards.forwards {
            if let Some(picked) = show_port_forward(ui, p, forward, host, state.anim_time()) {
                action = Some(picked);
            }
        }
        if can_add
            && let Some(draft) = &mut form
            && let Some(answer) = show_port_forward_form(ui, p, draft, host, state.features().reverse_network_tunnel)
        {
            action = answer.or(action.take());
            form = None;
        }
    });
    if let Some(g) = p.glass {
        super::glass::paint_glass_overlay_chrome(ui.painter(), shown.response.rect, f32::from(radius), g, 0.78);
    }
    ui.data_mut(|d| match form {
        Some(form) => {
            d.insert_temp(form_id, form);
        }
        None => d.remove::<PortForwardForm>(form_id),
    });
    action
}

fn show_port_forward(
    ui: &mut Ui,
    p: &Palette,
    forward: &PortForwardSummary,
    host: &str,
    anim_time: f64,
) -> Option<PortPillAction> {
    let mut picked = None;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(26.0)), Sense::hover());
    let cy = rect.center().y;
    let id = ui.scope_id().with(("port_forward", forward.id));
    let is_active = matches!(forward.status, PortForwardStatus::Active);
    let is_reverse = forward.direction == PortForwardDirection::Reverse;
    let address = if is_reverse { format!("127.0.0.1:{}", forward.remote_port) } else { forward.local_http_url() };
    let buttons = [
        (Icon::X, "Stop forwarding", Some(PortPillAction::StopForward(forward.id))),
        (Icon::Copy, "Copy address", is_active.then_some(PortPillAction::CopyUrl(address))),
        (
            Icon::Globe,
            "Open in built-in browser",
            (is_active && !is_reverse).then(|| PortPillAction::OpenInBrowser {
                port: forward.remote_port,
                label: forward.label.clone(),
            }),
        ),
    ];
    let mut right = rect.right();
    let mut any_button = false;
    for (icon, tip, action) in buttons {
        let Some(action) = action else { continue };
        let button = IconButton::new(icon, tip).small();
        let button = if icon == Icon::X { button.danger() } else { button };
        if button.show_at(ui, p, Pos2::new(right - 12.0, cy), id.with(tip)).clicked() {
            picked = Some(action);
        }
        right -= 26.0;
        any_button = true;
    }
    if any_button {
        right -= 6.0;
    }
    let (tone, state) = match &forward.status {
        PortForwardStatus::Active => (Tone::Success, forward.label.clone().unwrap_or_default()),
        PortForwardStatus::Starting => (Tone::Warning, "Starting".to_owned()),
        PortForwardStatus::Reconnecting { attempt, reason } => {
            let reason = reason.as_ref().map(|reason| format!(": {reason}")).unwrap_or_default();
            (Tone::Warning, format!("Reconnecting, attempt {attempt}{reason}"))
        }
        PortForwardStatus::Error(error) => (Tone::Danger, format!("Failed: {error}")),
    };
    let mark = Pos2::new(rect.left() + 6.0, cy);
    match &forward.status {
        PortForwardStatus::Active => {
            ui.painter().circle_filled(mark, 3.5, tone.fill(p));
        }
        PortForwardStatus::Error(_) => paint_icon(ui, Icon::CircleAlert, mark, 14.0, tone.color(p)),
        _ if motion::effect(motion::Effect::StatusMotion) => paint_spinner(ui.painter(), mark, 5.0, tone.fill(p), anim_time),
        _ => paint_waiting_ring(ui.painter(), mark, 5.0, tone.fill(p)),
    }
    let there = if forward.remote_port > 0 { format!("{host}:{}", forward.remote_port) } else { host.to_owned() };
    let here = format!("localhost:{}", forward.local_port);
    let route = if is_reverse { format!("{here} → {there}") } else { format!("{there} → {here}") };
    let left = rect.left() + 20.0;
    let width = paint_truncated_text(
        ui.painter(),
        left,
        cy,
        (right - left).max(0.0),
        &route,
        ui_mono(12.0),
        p.foreground,
    );
    let left = left + width + 10.0;
    let color = if tone == Tone::Success { p.foreground_muted } else { tone.color(p) };
    let galley = truncated_galley(ui.painter(), &state, ui_font(Weight::Regular, 12.0), color, (right - left).max(0.0));
    let is_cut = galley.elided;
    ui.painter().galley(Pos2::new(left, row_galley_top(ui.painter(), cy, &galley)), galley, color);
    let spoken = if is_active { format!("{route}, active") } else { format!("{route}, {state}") };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), spoken.as_str()));
    if is_cut {
        tooltip(resp, p, &state, None);
    }
    picked
}

/// Returns what to do once the form is sent, or nothing to do once it is cancelled.
fn show_port_forward_form(
    ui: &mut Ui,
    p: &Palette,
    draft: &mut PortForwardForm,
    host: &str,
    can_reverse: bool,
) -> Option<Option<PortPillAction>> {
    const GAP: f32 = 6.0;
    let to_host = format!("To {host}");
    let sides = [(false, "To this computer"), (true, to_host.as_str())];
    let width = ((ui.available_width() - GAP) * 0.5).clamp(72.0, ui_row(150.0)).floor();
    let mut answer = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(GAP);
        if !can_reverse {
            draft.is_reverse = false;
            let note = ui.label(muted(p, "To this computer only"));
            tooltip(note, p, "Reverse forwarding requires hexu on the remote host", None);
        } else if let Some(is_reverse) = segmented_control(ui, p, &sides, draft.is_reverse) {
            draft.is_reverse = is_reverse;
            draft.is_focused = false;
        }
        let hint = if draft.is_reverse { "Port here".to_owned() } else { format!("Port on {host}") };
        let mut fields = vec![text_field(ui, p, "port", &mut draft.port, &hint, width, FieldStyle::default())];
        if !std::mem::replace(&mut draft.is_focused, true) {
            fields[0].request_focus();
        }
        if draft.is_reverse {
            let hint = format!("Same on {host}");
            fields.push(text_field(ui, p, "host_port", &mut draft.host_port, &hint, width, FieldStyle::default()));
        }
        let was_entered = fields.iter().any(egui::Response::lost_focus) && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let was_escaped = fields.iter().any(egui::Response::lost_focus) && ui.input(|i| i.key_pressed(egui::Key::Escape));
        let action = draft.action();
        let label = if draft.is_reverse { "Forward" } else { "Forward and open" };
        let send = TextButton::new(ButtonKind::Primary, label).enabled(action.is_some());
        if send.show(ui, p).clicked() || was_entered && action.is_some() {
            answer = Some(action);
        }
        if was_escaped || TextButton::new(ButtonKind::Secondary, "Cancel").show(ui, p).clicked() {
            answer = Some(None);
        }
    });
    let invalid_port = draft.action().is_none()
        && (!draft.port.trim().is_empty()
            || (draft.is_reverse && !draft.host_port.trim().is_empty()));
    if invalid_port {
        ui.label(
            egui::RichText::new("Enter a valid port number (1-65535).")
                .font(ui_font(Weight::Regular, 11.5))
                .color(p.status_danger),
        );
    }
    ui.add_space(2.0);
    answer
}

/// Asks to end a process, then does it: a cross first, and a worded button after a click on it.
pub fn end_button(
    ui: &Ui,
    p: &Palette,
    row: Rect,
    asked: bool,
    has_children: bool,
    id: egui::Id,
) -> bool {
    let cy = row.center().y;
    if !asked {
        let tip = if has_children {
            "End this process and everything under it"
        } else {
            "End this process"
        };
        let center = Pos2::new(row.right() - ACTION_W * 0.5, cy);
        let button = IconButton::new(Icon::X, tip).small().danger();
        return button.show_at(ui, p, center, id).clicked();
    }
    let label = if has_children { "End all" } else { "End" };
    let font = ui_font(Weight::Medium, 12.0);
    let galley = cached_no_wrap_galley(ui.painter(), label, font, Color32::PLACEHOLDER);
    let height = ui_row(22.0);
    let size = Vec2::new((galley.size().x + 16.0).ceil(), height);
    let right = row.right() - 6.0;
    let button = Rect::from_min_size(
        Pos2::new(right - size.x, (cy - height * 0.5).round_to_pixels(ui.pixels_per_point())),
        size,
    );
    let resp = ui
        .interact(button, id.with("confirm"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let alpha = if resp.hovered() || resp.has_focus() { 0.28 } else { 0.16 };
    let tint = p.status_danger.gamma_multiply(alpha);
    let fill = p.surface1.blend(tint);
    let radius = CornerRadius::same(chip_radius(p, 5));
    ui.painter().rect(
        button,
        radius,
        fill,
        Stroke::new(1.0, p.status_danger.gamma_multiply(0.5)),
        egui::StrokeKind::Inside,
    );
    paint_focus_ring(ui, p, button, &resp);
    let ink = p.status_text(p.status_danger, fill);
    let pos = Pos2::new(
        (button.center().x - galley.size().x * 0.5).round(),
        row_galley_top(ui.painter(), button.center().y, &galley),
    );
    ui.painter().galley_with_override_text_color(pos, galley, ink);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    let confirmed = clicked_alone(&resp);
    tooltip(resp, p, "Click to confirm, or press Escape to cancel", None);
    confirmed
}

/// Paints title and muted detail clipped at `right`.
pub fn paint_name(
    ui: &Ui,
    p: &Palette,
    left: f32,
    cy: f32,
    right: f32,
    (title, detail): (&str, &str),
    weight: Weight,
) {
    let font = ui_font(weight, 13.0);
    let width = paint_truncated_text(
        ui.painter(),
        left,
        cy,
        right - left,
        title,
        font,
        p.foreground,
    );
    paint_detail(ui, p, left + width + 8.0, cy, right, detail);
}

fn paint_detail(ui: &Ui, p: &Palette, x: f32, cy: f32, right: f32, detail: &str) {
    if detail.is_empty() || right <= x {
        return;
    }
    let font = ui_font(Weight::Regular, 12.0);
    let color = p.foreground_extra_muted;
    // A few words that end in dots say nothing.
    let fits = || {
        let galley = cached_no_wrap_galley(ui.painter(), detail, font.clone(), color);
        galley.size().x <= right - x
    };
    if right - x >= ui_row(120.0) || fits() {
        paint_truncated_text(ui.painter(), x, cy, right - x, detail, font, color);
    }
}

/// Paints a program and its arguments. Returns whether they did not fit.
pub(crate) fn paint_command(
    ui: &Ui,
    p: &Palette,
    left: f32,
    cy: f32,
    right: f32,
    name: &str,
    args: &str,
) -> bool {
    let font = ui_font(Weight::Regular, 13.0);
    let painter = ui.painter();
    let name_w = paint_truncated_text(painter, left, cy, right - left, name, font, p.foreground);
    if args.is_empty() {
        return false;
    }
    let x = left + name_w + 8.0;
    let mono = ui_mono(12.0);
    let needed = cached_no_wrap_galley(painter, args, mono.clone(), Color32::PLACEHOLDER)
        .size()
        .x;
    let color = p.foreground_extra_muted;
    paint_truncated_text(painter, x, cy, right - x, args, mono, color);
    needed > right - x
}

#[allow(clippy::too_many_arguments)]
fn paint_figures(
    ui: &Ui,
    p: &Palette,
    list: &ListContext<'_>,
    columns: &Columns,
    cy: f32,
    row: &Row,
    pid: Option<u32>,
    max_x: Option<f32>,
) {
    let fits = |x: f32| max_x.is_none_or(|limit| x <= limit);
    let tone = cpu_tone(row.cpu, list.state.processes.snapshot.cores);
    let idle = row.cpu < 0.5;
    if columns.bars && fits(columns.cpu) {
        let left = columns.cpu - columns.cpu_w - columns.bar_w + 8.0;
        let owner_hist = list.state.processes.owner_history.get(&row.key);
        let spark_series: Option<(Vec<f32>, f32, f32, Color32)> = owner_hist.and_then(|h| {
            match list.sort_column {
                SortColumn::Disk if h.disk.len() >= 2 => {
                    let vals: Vec<f32> = h.disk.iter().map(|&v| v as f32).collect();
                    let peak = vals.iter().copied().fold(0.0f32, f32::max);
                    (peak >= 512.0).then_some((vals, peak, 64.0 * 1024.0, Tone::Info.fill(p)))
                }
                SortColumn::Network if h.net.len() >= 2 => {
                    let vals: Vec<f32> = h.net.iter().map(|&v| v as f32).collect();
                    let peak = vals.iter().copied().fold(0.0f32, f32::max);
                    (peak >= 512.0).then_some((vals, peak, 16.0 * 1024.0, p.meter()))
                }
                SortColumn::Gpu if h.gpu.len() >= 2 => {
                    let vals: Vec<f32> = h.gpu.iter().copied().collect();
                    let peak = vals.iter().copied().fold(0.0f32, f32::max);
                    (peak >= 0.5).then_some((vals, peak, 50.0, p.meter()))
                }
                _ if h.cpu.len() >= 2 => {
                    let vals: Vec<f32> = h.cpu.iter().copied().collect();
                    let peak = vals.iter().copied().fold(0.0f32, f32::max);
                    let color = tone.map_or(p.meter(), |t| t.fill(p));
                    (peak >= 0.5).then_some((vals, peak, 50.0, color))
                }
                _ => None,
            }
        });
        if let Some((vals, spark_peak, floor, color)) = spark_series {
            let spark_rect = Rect::from_min_size(
                Pos2::new(left, (cy - 6.0).round_to_pixels(ui.pixels_per_point())),
                Vec2::new(columns.bar_w, 12.0),
            );
            let y_max = (spark_peak * 1.15).max(floor);
            paint_area_graph(
                ui.painter(),
                p,
                spark_rect,
                ROW_SPARKLINE_LEN,
                y_max,
                &[GraphSeries {
                    values: &vals,
                    color,
                    fill_alpha: 0.20,
                }],
            );
        } else if !idle {
            let bar = Rect::from_min_size(
                Pos2::new(left, (cy - 2.0).round_to_pixels(ui.pixels_per_point())),
                Vec2::new(columns.bar_w, 4.0),
            );
            let share = row.cpu / list.full_bar;
            let color = tone.map_or(p.meter(), |tone| tone.fill(p));
            paint_meter(ui, p, bar, share, color);
        }
    }
    let color = if idle {
        p.foreground_extra_muted
    } else {
        tone.map_or(p.foreground, |tone| tone.color(p))
    };
    let figure = ui_font(Weight::Regular, 12.0);
    let paint = |x: f32, text: String, color: Color32| {
        if !fits(x) {
            return;
        }
        let at = Pos2::new(x, cy);
        paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, text, figure.clone(), color);
    };
    paint(columns.cpu, format_cpu(row.cpu), color);
    if let Some(x) = columns.memory {
        paint(x, format_memory(row.memory), p.foreground_muted);
    }
    if let Some(x) = columns.gpu {
        if row.gpu < 0.5 {
            paint(x, NO_VALUE.to_owned(), p.foreground_extra_muted);
        } else {
            let gpu_color = match row.gpu {
                95.0.. => Tone::Danger.color(p),
                80.0.. => Tone::Warning.color(p),
                _ => p.foreground,
            };
            paint(x, format_cpu(row.gpu), gpu_color);
        }
    }
    if let Some(x) = columns.vram {
        if row.vram == 0 {
            paint(x, NO_VALUE.to_owned(), p.foreground_extra_muted);
        } else {
            let vram_color = if row.vram >= 1 << 30 {
                p.foreground
            } else {
                p.foreground_muted
            };
            paint(x, format_memory(row.vram), vram_color);
        }
    }
    let disk = row.disk.total();
    let color = match disk {
        ..512 => p.foreground_extra_muted,
        512..1_048_576 => p.foreground_muted,
        _ => p.foreground,
    };
    if let Some(x) = columns.disk {
        paint(x, format_rate(disk), color);
    }
    if let Some(x) = columns.net {
        let net = row.net.total();
        let net_color = match net {
            ..512 => p.foreground_extra_muted,
            512..1_048_576 => p.foreground_muted,
            _ => p.foreground,
        };
        paint(x, format_rate(net), net_color);
    }
    if let (Some(x), Some(pid)) = (columns.pid, pid) {
        paint(x, pid.to_string(), p.foreground_extra_muted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::AgentSnapshot;
    use crate::state::AgentEntry;
    use crate::theme::{ThemeKind, contrast};
    use crate::ui::widgets::text_baselines;

    fn process(pid: u32, parent: u32, agent: &str, name: &str, cpu: f32) -> ProcessInfo {
        ProcessInfo {
            pid,
            parent,
            started: 1,
            started_at: 0,
            name: name.into(),
            args: String::new(),
            owner: Owner::Agent {
                id: agent.into(),
                cwd: Some("/w/old".into()),
                workspace: None,
            },
            cpu,
            memory: 1_048_576,
            disk: DiskUse {
                read: 1024,
                written: u64::from(pid),
            },
            net: NetUse::default(),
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

    /// The texts that `show` paints, and the names that a screen reader gets.
    fn texts_of(ctx: &egui::Context, mut show: impl FnMut(&mut Ui)) -> (Vec<String>, Vec<String>) {
        ctx.enable_accesskit();
        let mut out = egui::FullOutput::default();
        for _ in 0..2 {
            out = ctx.run_ui(Default::default(), |ui| show(ui));
            out.textures_delta.clear();
        }
        let painted = out.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        });
        let update = out.platform_output.accesskit_update.take().expect("the accessible tree");
        let named = |(_, node): &(_, egui::accesskit::Node)| node.label().or(node.value()).map(str::to_owned);
        (painted.collect(), update.nodes.iter().filter_map(named).collect())
    }

    fn forward(id: u64, direction: PortForwardDirection, status: PortForwardStatus) -> PortForwardSummary {
        let (local_port, remote_port) = (46293, 5173);
        PortForwardSummary { id, direction, local_port, remote_port, label: None, status, active_connections: 0 }
    }

    #[test]
    fn a_forwarded_port_names_both_ends_and_its_state() {
        let mut st = state();
        st.daemon_url = "ws://10.0.0.7:6767/ws".into();
        let info = crate::protocol::ServerInfo { hostname: "buildbox".into(), ..Default::default() };
        st.connection = ConnectionState::Connected(info);
        assert!(!has_port_forwards(&st), "the host serves no tunnel and nothing is forwarded");
        st.port_forwards.forwards = vec![
            forward(1, PortForwardDirection::Forward, PortForwardStatus::Active),
            forward(2, PortForwardDirection::Reverse, PortForwardStatus::Error("Permission denied".into())),
            forward(3, PortForwardDirection::Reverse, PortForwardStatus::Active),
        ];
        assert!(has_port_forwards(&st));
        let p = Palette::for_theme(ThemeKind::Light);
        let (painted, spoken) = texts_of(&egui::Context::default(), |ui| {
            show_port_forwards_card(ui, &st, &p, "test");
        });
        for text in ["buildbox:5173 → localhost:46293", "localhost:46293 → buildbox:5173", "Failed: Permission denied"] {
            assert!(painted.iter().any(|painted| painted == text), "{text}: {painted:?}");
        }
        assert!(!painted.iter().any(|text| text == "Forward a port"), "{painted:?}");
        for name in [
            "buildbox:5173 → localhost:46293, active",
            "localhost:46293 → buildbox:5173, Failed: Permission denied",
        ] {
            assert!(spoken.iter().any(|spoken| spoken == name), "{name}: {spoken:?}");
        }
        // Only the active one that leads here opens in the browser.
        assert_eq!(spoken.iter().filter(|name| *name == "Open in built-in browser").count(), 1);
    }

    #[test]
    fn a_port_of_another_host_has_an_address_only_while_it_is_forwarded() {
        let p = Palette::for_theme(ThemeKind::Light);
        let active = forward(1, PortForwardDirection::Forward, PortForwardStatus::Active);
        let rows = |is_local, forward: Option<&PortForwardSummary>| {
            texts_of(&egui::Context::default(), |ui| {
                port_menu(ui, &p, is_local, forward, 5173, None);
            })
            .0
        };
        let has = |rows: &[String], text| rows.iter().any(|row| row == text);
        let away = rows(false, None);
        assert!(has(&away, "Forward and open in built-in browser") && !has(&away, "Copy URL"), "{away:?}");
        let here = rows(false, Some(&active));
        assert!(has(&here, "Copy URL") && has(&here, "Stop forwarding"), "{here:?}");
        let local = rows(true, None);
        assert!(has(&local, "Copy URL") && !has(&local, "Stop forwarding"), "{local:?}");
    }

    #[test]
    fn the_port_form_takes_only_ports() {
        let form = |is_reverse, port: &str, host_port: &str| {
            let form = PortForwardForm { is_reverse, port: port.into(), host_port: host_port.into(), is_focused: true };
            form.action()
        };
        for port in ["", "0", "65536", "http"] {
            assert!(form(false, port, "").is_none() && form(true, port, "").is_none(), "{port}");
        }
        assert!(form(true, "3000", "x").is_none());
        assert!(matches!(form(false, " 5173 ", ""), Some(PortPillAction::OpenInBrowser { port: 5173, .. })));
        let reverse = |host_port| match form(true, "3000", host_port) {
            Some(PortPillAction::StartReverse { local_port: 3000, remote_port }) => remote_port,
            _ => panic!("no reverse forward"),
        };
        assert_eq!((reverse(""), reverse("0"), reverse("8080")), (3000, 0, 8080));
    }

    #[test]
    fn a_foreign_project_does_not_claim_a_local_process_with_the_same_agent_id() {
        let mut st = state();
        let owner = &st.processes.snapshot.processes[0].owner;
        st.agents.get_mut("a").unwrap().project = Some(crate::protocol::ProjectPlacement {
            id: Some("host:other:/w/app".into()),
            ..Default::default()
        });
        assert_eq!(st.agent_of(owner), None);
        let roots = build_tree(&st);
        assert!(!roots.iter().any(|root| root.name == "app"));
    }

    #[test]
    fn duplicate_processes_contribute_once_to_each_level_and_owner_history() {
        let mut st = state();
        let first = process(10, 1, "a", "one", 7.0);
        let second = process(11, 10, "a", "two", 11.0);
        st.processes.apply_remote(crate::processes::ProcessSnapshot {
            processes: vec![first.clone(), first, second.clone(), second],
            cores: 4,
            ..Default::default()
        });
        let mut page = ProcessPage { agents_open: true, ..Default::default() };
        page.rebuild(&st);
        assert_eq!(st.processes.owner_history.len(), 1);
        assert_eq!(st.processes.owner_history["agent a"].cpu[0], 18.0);
        assert_eq!(summary(&page), [
            (0, "app".into(), 18.0),
            (1, "a".into(), 18.0),
            (2, "one".into(), 7.0),
            (3, "two".into(), 11.0),
        ]);
    }

    #[test]
    fn project_rows_roll_up_network_and_session_totals() {
        let mut st = state();
        let make_agent = |id: &str| {
            let snap = AgentSnapshot {
                id: id.into(),
                cwd: "/w/proj".into(),
                status: "running".into(),
                title: Some(format!("Agent {id}")),
                ..Default::default()
            };
            let mut entry = AgentEntry::from_snapshot(snap, None);
            entry.project_label = "Proj".into();
            entry
        };
        st.agents.insert("a1".into(), make_agent("a1"));
        st.agents.insert("a2".into(), make_agent("a2"));
        let mut p1 = process(10, 1, "a1", "node", 10.0);
        p1.net = NetUse { rx: 4000, tx: 1000 };
        let mut p2 = process(20, 1, "a2", "python", 20.0);
        p2.net = NetUse { rx: 2000, tx: 3000 };
        st.processes.apply_remote(crate::processes::ProcessSnapshot {
            processes: vec![p1, p2],
            cores: 8,
            total_memory: 16 << 30,
            has_net_io: true,
            ..Default::default()
        });
        let mut page = ProcessPage::default();
        page.rebuild(&st);
        let proj = page
            .rows
            .iter()
            .find(|r| matches!(r.kind, RowKind::Project { .. }))
            .expect("project row");
        assert_eq!(proj.net, NetUse { rx: 6000, tx: 4000 });
        assert!(proj.session_net >= 10_000, "session_net={}", proj.session_net);
        assert!(proj.session_disk > 0, "session_disk={}", proj.session_disk);
    }

    #[test]
    fn resource_cards_switch_and_close_the_detail_panel() {
        let mut state = state();
        state.processes.snapshot.space = Some(DiskSpace { total: 1024, free: 512 });
        let ctx = egui::Context::default();
        let fonts = fastframe_fonts::FontSetup::default().primary(fastframe_fonts::Primary::Inter);
        ctx.set_fonts(fonts.definitions());
        let p = state.palette;
        let mut selected = None;
        let mut storage = crate::ui::storage::StoragePage::default();
        let mut frame = |events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
                events,
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| {
                show_summary(
                    ui,
                    &state,
                    &p,
                    GraphWindow::TwoMin,
                    &mut selected,
                    ResourceMode::Standard,
                    &mut storage,
                );
            });
            if let Some(label) = selected {
                let heading = format!("{label} details");
                assert!(output.shapes.iter().any(|shape| {
                    matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == heading)
                }));
                assert!(output.shapes.iter().any(|shape| {
                    matches!(&shape.shape, egui::Shape::Rect(rect) if rect.stroke == Stroke::new(2.0, p.accent_text()))
                }));
            }
            output.drop_without_applying_deltas();
            selected
        };
        frame(Vec::new());
        for (pos, expected) in [
            (Pos2::new(70.0, 30.0), Some("CPU")),
            (Pos2::new(450.0, 140.0), Some("Network")),
            (Pos2::new(780.0, 140.0), Some("Database")),
            (Pos2::new(780.0, 140.0), None),
        ] {
            frame(vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                let selected = frame(vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }]);
                if !pressed {
                    assert_eq!(selected, expected);
                }
            }
        }
    }

    #[test]
    fn a_cpu_limit_is_picked_from_the_menu() {
        let p = Palette::for_theme(ThemeKind::Light);
        let ctx = egui::Context::default();
        let fonts = fastframe_fonts::FontSetup::default().primary(fastframe_fonts::Primary::Inter);
        ctx.set_fonts(fonts.definitions());
        let run = |limit: &CpuLimit, pending, click: Option<Pos2>| {
            let mut picked = None;
            let mut texts = Vec::new();
            // Down, up, and one frame in which an opened menu has its size.
            for pressed in [Some(true), Some(false), None] {
                let events = click.zip(pressed).map_or_else(Vec::new, |(pos, pressed)| {
                    let button = egui::PointerButton::Primary;
                    let modifiers = egui::Modifiers::NONE;
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton { pos, button, pressed, modifiers },
                    ]
                });
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 500.0))),
                    events,
                    ..Default::default()
                };
                let output = ctx.run_ui(input, |ui| {
                    if let Some((_, percent)) = cpu_limit_menu(ui, &p, limit, pending, 32) {
                        picked = Some(percent);
                    }
                });
                texts = output.shapes.iter().filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.visual_bounding_rect().center())),
                    _ => None,
                }).collect();
                output.drop_without_applying_deltas();
            }
            (picked, texts)
        };
        let at = |texts: &[(String, Pos2)], label: &str| {
            let found = texts.iter().find(|(text, _)| text == label);
            found.unwrap_or_else(|| panic!("{label} is not in {texts:?}")).1
        };

        let own = cpu_limit::limit(&[6767], Some(30.4), Some("paseo.service"));
        let (_, texts) = run(&own, None, None);
        let (_, menu) = run(&own, None, Some(at(&texts, "CPU limit 95%")));
        at(&menu, "95% (default)");
        at(&menu, "16 cores");
        assert_eq!(run(&own, None, Some(at(&menu, "50%"))).0, Some(Some(50)));
        let (_, menu) = run(&own, None, Some(at(&texts, "CPU limit 95%")));
        assert_eq!(run(&own, None, Some(at(&menu, "No limit"))).0, Some(None));
        // What is being set shows before systemd is done.
        at(&run(&own, Some(Some(50)), None).1, "CPU limit 50%");
        at(&run(&own, Some(None), None).1, "No CPU limit");

        let shared = cpu_limit::limit(&[6767], None, None);
        let (_, menu) = run(&shared, None, Some(at(&texts, "CPU limit 95%")));
        at(&menu, "No CPU limit");
        assert!(menu.iter().all(|(text, _)| text != "50%"), "{menu:?}");
        assert!(menu.iter().any(|(text, _)| text.contains("hexu start")), "{menu:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn disk_limits_are_only_offered_for_the_local_daemon_group() {
        let p = Palette::for_theme(ThemeKind::Light);
        let ctx = egui::Context::default();
        let fonts = fastframe_fonts::FontSetup::default().primary(fastframe_fonts::Primary::Inter);
        ctx.set_fonts(fonts.definitions());
        let control = IoThrottler::default();
        let run = |limit: &CpuLimit, click: Option<Pos2>| {
            let mut picked = None;
            let mut texts = Vec::new();
            // Down, up, and one frame in which an opened menu has its size.
            for pressed in [Some(true), Some(false), None] {
                let events = click.zip(pressed).map_or_else(Vec::new, |(pos, pressed)| {
                    let button = egui::PointerButton::Primary;
                    let modifiers = egui::Modifiers::NONE;
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton { pos, button, pressed, modifiers },
                    ]
                });
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 500.0))),
                    events,
                    ..Default::default()
                };
                let output = ctx.run_ui(input, |ui| {
                    if let Some(mode) = io_throttle_menu(ui, &p, limit, &control) {
                        picked = Some(mode);
                    }
                });
                texts = output.shapes.iter().filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.visual_bounding_rect().center())),
                    _ => None,
                }).collect();
                output.drop_without_applying_deltas();
            }
            (picked, texts)
        };
        let at = |texts: &[(String, Pos2)], label: &str| {
            let found = texts.iter().find(|(text, _)| text == label);
            found.unwrap_or_else(|| panic!("{label} is not in {texts:?}")).1
        };

        let own = cpu_limit::limit(&[6768], None, Some("test.scope"));
        let (_, texts) = run(&own, None);
        let open = at(&texts, "No disk limit");
        let (_, menu) = run(&own, Some(open));
        assert_eq!(run(&own, Some(at(&menu, "Auto"))).0, Some(IoThrottleMode::Auto));
        let shared = cpu_limit::limit(&[6768], None, None);
        let (_, menu) = run(&shared, Some(open));
        assert!(menu.iter().all(|(text, _)| text != "Auto"));
        assert!(menu.iter().any(|(text, _)| text.contains("hexu start")));
    }

    #[test]
    fn the_cpu_limit_is_that_of_the_connected_daemon() {
        let mut state = state();
        let port = |state: &AppState| state.cpu_limit().map(|limit| limit.ports[0]);
        state.daemon_url = "ws://127.0.0.1:6767/ws".into();
        assert_eq!(port(&state), None);
        let limits = [(7000, "a.service"), (7001, "a.service"), (6767, "b.service")];
        let limits = limits.map(|(port, unit)| cpu_limit::limit(&[port], None, Some(unit)));
        state.processes.snapshot.cpu_limits = limits.to_vec();
        assert_eq!(port(&state), Some(6767));
        state.daemon_url = "ws://127.0.0.1:6800/ws".into();
        assert_eq!(port(&state), None);
        state.daemon_url = "unix:///run/user/1000/paseo.sock".into();
        assert_eq!(port(&state), None);
        state.processes.snapshot.cpu_limits.pop();
        assert_eq!(port(&state), Some(7000));
    }

    #[test]
    fn resource_history_shows_the_sample_under_the_pointer() {
        let p = Palette::for_theme(ThemeKind::Light);
        let tile = Tile {
            label: "Disk used",
            icon: Icon::HardDrive,
            value: "4 TB".into(),
            detail: String::new(),
            foot: Foot::Meter(0.8, p.meter()),
            graph: Some(TileGraph {
                primary: vec![4096.0, 2048.0, 1024.0],
                primary_color: p.meter(),
                secondary: None,
                y_max: 8192.0,
                window: GraphWindow::TwoMin,
                scrub: TileScrubKind::DiskUsedBase(0),
            }),
            tooltip: None,
        };
        let ctx = egui::Context::default();
        let fonts = fastframe_fonts::FontSetup::default().primary(fastframe_fonts::Primary::Inter);
        ctx.set_fonts(fonts.definitions());
        let draw = |events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0))),
                events,
                ..Default::default()
            };
            ctx.run_ui(input, |ui| show_summary_history(ui, &p, &tile))
        };
        draw(Vec::new()).drop_without_applying_deltas();
        let output = draw(vec![egui::Event::PointerMoved(Pos2::new(382.0, 70.0))]);
        let has_text = |needle: &str| {
            output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains(needle))
            })
        };
        let (sample, value) = (has_text("Sample 2 of 3"), has_text("−2 KB"));
        output.drop_without_applying_deltas();
        assert!(sample);
        assert!(value);
    }

    #[test]
    fn a_tile_shows_the_sample_under_the_pointer_in_its_own_figures() {
        const MB: f32 = 1_048_576.0;
        let at = |scrub, index, samples_ago| {
            let graph = TileGraph {
                primary: vec![3.0 * MB, MB],
                primary_color: Color32::RED,
                secondary: Some((vec![5.0 * MB, MB], Color32::RED)),
                y_max: 8.0 * MB,
                window: GraphWindow::TwoMin,
                scrub,
            };
            let past = PastFigures::at(&graph, ScrubHit { index, samples_ago, marked: false });
            (past.value, past.age, past.foot.unwrap_or_default(), past.part)
        };
        let disk = at(TileScrubKind::DiskRate, 0, 40);
        assert_eq!(disk, ("8.0 MB/s".into(), "1m 20s ago".into(), "3.0 read, 5.0 written".into(), 3.0));
        let network = at(TileScrubKind::NetRate, 1, 0);
        assert_eq!(network, ("2.0 MB/s".into(), "now".into(), "↓ 1.0  ↑ 1.0 MB/s".into(), 1.0));
        let memory = at(TileScrubKind::Memory, 0, 1);
        assert_eq!(memory, ("3 MB".into(), "2s ago".into(), String::new(), 3.0));
    }

    #[test]
    fn disk_forecast_uses_elapsed_time_and_ignores_a_falling_trend() {
        let start = crate::time::Instant::now();
        let samples = [0, 10, 25, 80].map(|seconds| {
            (
                start + std::time::Duration::from_secs(seconds),
                DiskSpace {
                    total: 100_000,
                    free: 20_000 - seconds * 100,
                },
            )
        });
        let (rate, elapsed) = disk_growth(&samples).unwrap();
        assert!((rate - 100.0).abs() < 0.001);
        assert_eq!(elapsed, 80.0);
        assert_eq!(disk_forecast(12_000, Some((rate, elapsed))), "About 2 min");
        assert_eq!(disk_growth(&samples[..3]), None);
        assert_eq!(
            disk_forecast(12_000, Some((-rate, elapsed))),
            "No fill time at the current trend"
        );
        assert_eq!(disk_forecast(0, None), "Full");
    }

    #[test]
    fn the_network_tile_has_room_for_its_detail_in_a_row_of_four() {
        let ctx = egui::Context::default();
        // The included font, as the one of the system differs between machines.
        let fonts = fastframe_fonts::FontSetup::default().primary(fastframe_fonts::Primary::Inter);
        ctx.set_fonts(fonts.definitions());
        let mut room = 0.0;
        let output = ctx.run_ui(Default::default(), |ui| {
            let width = |text: &str, font| ui.painter().layout_no_wrap(text.into(), font, Color32::WHITE).size().x;
            let figure = width("888 MB/s", ui_font(Weight::SemiBold, 18.0));
            let detail = width("888 MB/s TCP", ui_font(Weight::Regular, 12.0));
            room = 206.0 - 2.0 * TILE_PAD - figure - TILE_DETAIL_GAP - detail;
        });
        output.drop_without_applying_deltas();
        assert!(room >= 0.0, "{room}");
    }

    #[test]
    fn the_detail_of_a_tile_stands_on_the_baseline_of_its_figure() {
        let p = Palette::for_theme(ThemeKind::Light);
        let tile = Tile {
            label: "CPU",
            icon: Icon::Cpu,
            value: "85%".to_owned(),
            detail: "0.9 of 32 cores".to_owned(),
            foot: Foot::Meter(0.1, p.meter()),
            graph: None,
            tooltip: None,
        };
        for ppp in [1.0, 1.25, 1.5, 1.75, 2.0] {
            for top in [40.0, 131.2] {
                let rect = Rect::from_min_size(Pos2::new(20.0, top), Vec2::new(220.0, 84.0));
                let baselines = text_baselines(ppp, |ui| {
                    paint_tile(ui, &p, rect, &tile, p.surface1, Stroke::new(1.0, p.border));
                });
                assert_eq!(baselines.len(), 3);
                assert_eq!(baselines[1], baselines[2], "at {ppp}, {top}");
            }
        }
    }

    fn state() -> AppState {
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            ThemeKind::PaseoDark,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        for (id, cwd) in [("a", "/w/app"), ("b", "/w/lib")] {
            let snapshot = AgentSnapshot {
                id: id.into(),
                cwd: cwd.into(),
                title: Some(format!("Task {id}")),
                ..Default::default()
            };
            let entry = AgentEntry::from_snapshot(snapshot, None);
            state.agents.insert(id.into(), entry);
        }
        state.rebuild_sorted_agents();
        state.processes.snapshot.cores = 8;
        state.processes.snapshot.processes = vec![
            process(10, 1, "a", "claude", 5.0),
            process(11, 10, "a", "zsh", 0.0),
            process(12, 11, "a", "cargo", 90.0),
            process(20, 1, "b", "codex", 200.0),
            process(30, 1, "gone", "vite", 1.0),
        ];
        state
    }

    #[test]
    fn empty_resources_filter_can_be_cleared_from_the_results() {
        let mut state = state();
        let ctx = egui::Context::default();
        state.connection = ConnectionState::Connected(crate::protocol::ServerInfo {
            hostname: state.processes.hostname().to_owned(), ..Default::default()
        });
        state.process_page.filter = "no-process-matches-this".into();
        let mut frame = |events| {
            let input = egui::RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 960.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| show_processes_screen(ui, &mut state));
            out.textures_delta.clear();
            out.shapes.into_iter().filter_map(|item| match item.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.visual_bounding_rect().center())),
                _ => None,
            }).collect::<Vec<_>>()
        };
        frame(vec![]);
        let pos = frame(vec![]).into_iter().find(|(label, _)| label == "Clear filter").expect("results action").1;
        for pressed in [true, false] {
            frame(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() },
            ]);
        }
        frame(vec![]);
        assert!(state.process_page.filter.is_empty());
        assert!(!state.process_page.rows.is_empty());
    }

    #[test]
    fn qos_controls_are_experimental_accessible_and_persist_agent_choices() {
        let mut state = state();
        let ctx = egui::Context::default();
        state.connection = ConnectionState::Connected(crate::protocol::ServerInfo {
            hostname: state.processes.hostname().to_owned(), ..Default::default()
        });
        let header = |state: &AppState| texts_of(&ctx, |ui| {
            let mut enabled = state.config.auto_optimize;
            ui.horizontal(|ui| qos_header(ui, state, &mut enabled));
        });
        assert!(!state.config.experimental_resource_qos && !state.config.auto_optimize);
        assert!(!header(&state).1.iter().any(|s| s == "Auto-optimize"));
        state.config.experimental_resource_qos = true;
        let (text, spoken) = header(&state);
        assert!(spoken.iter().any(|s| s == "Auto-optimize"));
        assert!(text.iter().any(|s| s == "Off"));
        state.set_agent_priority("a".into(), Priority::Background, &ctx);
        let saved: crate::config::AppConfig = serde_json::from_value(serde_json::to_value(&state.config).unwrap()).unwrap();
        assert_eq!(saved.agent_priorities["a"], Priority::Background);
        let (text, spoken) = texts_of(&ctx, |ui| {
            agent_priority(ui, &state.palette, "a", saved.agent_priorities["a"], false);
        });
        assert!(text.iter().any(|s| s == "Background"));
        assert!(spoken.iter().any(|s| s.contains("Background")));
        state.set_auto_optimize(true, &ctx);
        assert!(header(&state).0.iter().any(|s| s == "Monitoring"));
        state.processes.qos.throttled.insert("a".into());
        let (text, spoken) = header(&state);
        assert!(text.iter().any(|s| s == "1 throttled"));
        assert!(spoken.iter().any(|s| s == "Auto-optimize · 1 throttled · Open decision log"));
        state.set_agent_priority("a".into(), Priority::Normal, &ctx);
        assert!(state.config.agent_priorities.is_empty());
        state.set_auto_optimize(false, &ctx);
        assert!(state.processes.qos_key.is_none());
    }

    #[test]
    fn qos_log_shows_headroom_and_filters_decisions() {
        let mut state = state();
        state.processes.qos.headroom = Some("CPU 12.0% · Memory 34.0% · Disk I/O 2.0 MB/s · Free disk space 66.0%".into());
        let ctx = egui::Context::default();
        let render = |state: &AppState, mut filter| texts_of(&ctx, |ui| {
            show_qos_log(ui, state, &mut true, &mut filter);
        });
        let (text, _) = render(&state, QosFilter::All);
        assert!(text.iter().any(|line| line == "No decisions yet"));
        assert!(text.iter().any(|line| line.contains("CPU 12.0%")));

        for (kind, action) in [
            (DecisionKind::Restored, "Restored ionice"),
            (DecisionKind::Refused, "CPU priority unchanged"),
        ] {
            state.processes.qos.recent.push_front(qos::QosEvent {
                timestamp: 1,
                agent: Some("a".into()),
                kind,
                trigger: "Test sample".into(),
                measurement: None,
                action: action.into(),
                detail: None,
            });
        }
        let (text, _) = render(&state, QosFilter::Restored);
        assert!(text.iter().any(|line| line == "Restored · Task a"));
        assert!(text.iter().any(|line| line == "Restored ionice"));
        assert!(!text.iter().any(|line| line == "CPU priority unchanged"));
        let (text, _) = render(&state, QosFilter::Diagnostics);
        assert!(text.iter().any(|line| line == "Refused · Task a"));
        assert!(!text.iter().any(|line| line == "Restored ionice"));
    }

    fn summary(page: &ProcessPage) -> Vec<(u8, String, f32)> {
        let name = |row: &Row| match &row.kind {
            RowKind::Project { label, .. } | RowKind::LeftoverAgent { label } => label.clone(),
            RowKind::Agent { id } => id.clone(),
            RowKind::Leftover => "leftover".into(),
            RowKind::Paseo => "paseo".into(),
            RowKind::Process { info, .. } => info.name.clone(),
        };
        page.rows.iter().map(|r| (r.depth, name(r), r.cpu)).collect()
    }

    #[test]
    fn decisions_name_the_agent_its_project_and_the_start_of_its_id() {
        let mut st = state();
        let (_, place) = qos_agent(&st, "a");
        assert_eq!(place, "app · a");

        // An archived agent is named after the folder its processes still run in.
        let mut leftover = process(777, 1, "deadbeef-1234-5678", "cargo", 10.0);
        leftover.owner = Owner::Agent {
            id: "deadbeef-1234-5678".into(),
            workspace: None,
            cwd: Some("/work/guild-rebrew".into()),
        };
        st.processes.snapshot.processes.push(leftover);
        assert_eq!(qos_agent(&st, "deadbeef-1234-5678"), ("guild-rebrew".into(), "deadbeef".into()));
    }

    #[test]
    fn paseo_row_is_always_pinned_to_top() {
        let mut state = state();
        let mut daemon = process(999, 1, "paseo", "paseo-daemon", 0.1);
        daemon.owner = Owner::Paseo;
        state.processes.snapshot.processes.push(daemon);
        for column in [
            SortColumn::Name,
            SortColumn::Cpu,
            SortColumn::Memory,
            SortColumn::Gpu,
            SortColumn::Vram,
            SortColumn::Disk,
            SortColumn::Network,
            SortColumn::Pid,
        ] {
            for reversed in [false, true] {
                let mut page = ProcessPage { column, reversed, ..ProcessPage::default() };
                page.rebuild(&state);
                assert!(
                    matches!(page.rows.first().map(|r| &r.kind), Some(RowKind::Paseo)),
                    "Paseo row should stay pinned first for {column:?} reversed={reversed}"
                );
            }
        }
    }

    #[test]
    fn totals_roll_up_and_the_busiest_project_comes_first() {
        let state = state();
        let mut page = ProcessPage::default();
        page.rebuild(&state);
        let rows = summary(&page);
        let expected = [
            (0, "lib", 200.0),
            (1, "b", 200.0),
            (0, "app", 95.0),
            (1, "a", 95.0),
            (0, "leftover", 1.0),
            (1, "Agent in old", 1.0),
        ];
        let expected: Vec<_> = expected.map(|(d, n, c)| (d, n.to_owned(), c)).into();
        assert_eq!(rows, expected);
    }

    #[test]
    fn a_project_inside_another_is_part_of_its_total() {
        let mut state = state();
        let agent = state.agents.get_mut("b").expect("listed");
        agent.snapshot.cwd = "/w/app/lib".into();
        let mut page = ProcessPage::default();
        page.rebuild(&state);
        let expected = [
            (0, "app", 295.0),
            (1, "lib", 200.0),
            (2, "b", 200.0),
            (1, "a", 95.0),
        ];
        let expected: Vec<_> = expected.map(|(d, n, c)| (d, n.to_owned(), c)).into();
        assert_eq!(summary(&page)[..4], expected);
    }

    #[test]
    fn a_project_inside_another_has_its_own_share() {
        let mut state = state();
        let agent = state.agents.get_mut("b").expect("listed");
        agent.snapshot.cwd = "/w/app/lib".into();
        let mut page = ProcessPage::default();
        // Folded to the top, the rows no longer show the inner project.
        for fold_depth in [None, Some(0)] {
            page.fold_depth = fold_depth;
            page.rebuild(&state);
            let mut shares: Vec<_> = page
                .shares
                .iter()
                .map(|s| {
                    let name = match &s.kind {
                        RowKind::Project { label, .. } => label.as_str(),
                        _ => "leftover",
                    };
                    (name, s.cpu, s.has_nested)
                })
                .collect();
            shares.sort_by_key(|share| share.0);
            assert_eq!(shares, [("app", 95.0, true), ("leftover", 1.0, false), ("lib", 200.0, false)]);
            let memory: u64 = page.shares.iter().map(|s| s.memory).sum();
            let listed: u64 = state.processes.snapshot.processes.iter().map(|p| p.memory).sum();
            assert_eq!(memory, listed);
        }
    }

    #[test]
    fn folding_steps_through_visible_levels_and_expands_from_the_top() {
        let state = state();
        let mut page = ProcessPage {
            agents_open: true,
            ..Default::default()
        };
        for depth in (0..=3).rev() {
            page.ensure_fresh(&state);
            assert_eq!(page.max_depth, 4);
            assert_eq!(page.deepest_open_level(), Some(depth));
            page.fold_to(page.deepest_open_level());
            page.ensure_fresh(&state);
            assert_eq!(page.rows.iter().map(|row| row.depth).max(), Some(depth));
        }

        assert_eq!(page.deepest_open_level(), None);
        page.fold_to(page.deepest_open_level());
        page.ensure_fresh(&state);
        assert_eq!(page.rows.iter().map(|row| row.depth).max(), Some(4));

        page.fold_to(Some(1));
        page.ensure_fresh(&state);
        assert_eq!(page.rows.iter().map(|row| row.depth).max(), Some(1));
        page.fold_to(Some(3));
        page.ensure_fresh(&state);
        assert_eq!(page.rows.iter().map(|row| row.depth).max(), Some(3));
    }

    #[test]
    fn an_open_process_shows_its_own_use() {
        let state = state();
        let mut page = ProcessPage {
            filter: "cargo".into(),
            ..Default::default()
        };
        page.rebuild(&state);
        let rows = summary(&page);
        let expected = [
            (0, "app", 95.0),
            (1, "a", 95.0),
            (2, "claude", 5.0),
            (3, "zsh", 0.0),
            (4, "cargo", 90.0),
        ];
        let expected: Vec<_> = expected.map(|(d, n, c)| (d, n.to_owned(), c)).into();
        assert_eq!(rows, expected);
        page.toggled.insert("11:1".into());
        page.rebuild(&state);
        assert_eq!(summary(&page)[3], (3, "zsh".to_owned(), 90.0));
    }

    #[test]
    fn disk_use_rolls_up_and_sorts() {
        let state = state();
        let mut page = ProcessPage {
            column: SortColumn::Disk,
            ..Default::default()
        };
        page.rebuild(&state);
        let disk: Vec<_> = page.rows.iter().map(|r| (r.depth, r.disk.read, r.disk.written)).collect();
        let expected = [
            (0, 3072, 33),
            (1, 3072, 33),
            (0, 1024, 30),
            (1, 1024, 30),
            (0, 1024, 20),
            (1, 1024, 20),
        ];
        assert_eq!(disk, expected);
    }

    #[test]
    fn workspace_folders_are_listed_by_size_without_the_home_folder() {
        let mut state = state();
        let home = std::env::home_dir().expect("home");
        for (id, cwd) in [("c", "/w/new/"), ("d", home.to_str().expect("utf-8"))] {
            let snapshot = AgentSnapshot { id: id.into(), cwd: cwd.into(), ..Default::default() };
            state.agents.insert(id.into(), AgentEntry::from_snapshot(snapshot, None));
        }
        state.folder_sizes.set(&[("/w/app", 5), ("/w/lib", 9)]);
        let rows = |query| -> Vec<_> {
            let rows = folder_rows(&state, query);
            rows.into_iter().map(|row| (row.path, row.size)).collect()
        };
        let lib = ("/w/lib".to_owned(), FolderSize::Known(9));
        let app = ("/w/app".to_owned(), FolderSize::Known(5));
        let new = ("/w/new".to_owned(), FolderSize::Pending);
        assert_eq!(rows(""), [lib.clone(), app, new]);
        assert_eq!(rows("lib"), [lib]);
    }

    #[test]
    fn figures_keep_a_steady_width() {
        assert_eq!(format_cpu(0.0), "0%");
        assert_eq!(format_cpu(0.5), "1%");
        assert_eq!(format_cpu(3.44), "3%");
        assert_eq!(format_cpu(312.4), "312%");
        assert_eq!(format_cpu(566.5), "567%");
        assert_eq!(format_memory(0), "0 KB");
        assert_eq!(format_memory(300 * 1024), "300 KB");
        assert_eq!(format_memory(1_048_576 * 812), "812 MB");
        assert_eq!(format_memory(1_048_576 * 2048), "2.0 GB");
        assert_eq!(format_memory(810 << 30), "810 GB");
        assert_eq!(format_memory(1 << 41), "2.0 TB");
        assert_eq!(format_rate(0), "0 KB/s");
        assert_eq!(format_rate(100), "0 KB/s");
        assert_eq!(format_rate(6700), "7 KB/s");
        assert_eq!(format_rate(700 * 1024), "700 KB/s");
        assert_eq!(format_rate(1_048_576 * 3 / 2), "1.5 MB/s");
        assert_eq!(format_rate(1_048_576 * 240), "240 MB/s");
        assert_eq!(format_rate(1 << 31), "2.0 GB/s");
        let disk = DiskUse {
            read: 1_048_576 * 6,
            written: 1_048_576 * 88,
        };
        assert_eq!(disk_split(disk), "6.0 read, 88 written");
        assert_eq!(disk_split(DiskUse::default()), "0 read, 0 written");
    }

    #[test]
    fn gpu_and_vram_roll_up_and_sort() {
        let mut state = state();
        state.processes.snapshot.processes[0].gpu = 5.0;
        state.processes.snapshot.processes[0].vram = 128 << 20;
        state.processes.snapshot.processes[2].gpu = 40.0;
        state.processes.snapshot.processes[2].vram = 2 << 30;
        state.processes.snapshot.processes[3].gpu = 12.0;
        state.processes.snapshot.processes[3].vram = 512 << 20;

        let mut by_gpu = ProcessPage {
            column: SortColumn::Gpu,
            ..Default::default()
        };
        by_gpu.rebuild(&state);
        assert_eq!(by_gpu.rows[0].gpu, 45.0);
        assert_eq!(by_gpu.rows[0].vram, (2 << 30) + (128 << 20));
        assert_eq!(by_gpu.rows[2].gpu, 12.0);

        let mut by_vram = ProcessPage {
            column: SortColumn::Vram,
            ..Default::default()
        };
        by_vram.rebuild(&state);
        assert_eq!(by_vram.rows[0].vram, (2 << 30) + (128 << 20));
        assert_eq!(by_vram.rows[2].vram, 512 << 20);

        // Open process shows its own GPU and VRAM, not its children's.
        by_vram.filter = "cargo".into();
        by_vram.rebuild(&state);
        let claude = by_vram.rows.iter().find(|r| r.key == "10:1").unwrap();
        let cargo = by_vram.rows.iter().find(|r| r.key == "12:1").unwrap();
        assert_eq!((claude.gpu, claude.vram), (5.0, 128 << 20));
        assert_eq!((cargo.gpu, cargo.vram), (40.0, 2 << 30));
    }

    #[test]
    fn gpu_columns_only_appear_when_gpu_telemetry_is_present() {
        let row = Rect::from_min_size(Pos2::ZERO, Vec2::new(860.0, 30.0));
        let without = Columns::new(row, false, false, ResourceMode::Expert);
        assert!(without.gpu.is_none() && without.vram.is_none() && without.net.is_none());
        let with = Columns::new(row, true, false, ResourceMode::Expert);
        assert!(with.gpu.is_some() && with.vram.is_some() && with.disk.is_some() && with.pid.is_some());
        assert!(with.name > 250.0);
        let with_net = Columns::new(row, true, true, ResourceMode::Expert);
        assert!(
            with_net.gpu.is_some()
                && with_net.vram.is_some()
                && with_net.disk.is_some()
                && with_net.net.is_some()
                && with_net.pid.is_some()
        );
        assert!(with_net.name > 200.0);
    }

    #[test]
    fn a_tile_under_the_pointer_stands_out_in_every_theme() {
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            let apart = crate::theme::contrast(tile_fill(&p, false, false), tile_fill(&p, false, true));
            assert!(apart >= 1.07, "{kind:?}: {apart}");
        }
    }

    #[test]
    fn a_share_label_cuts_the_name_and_keeps_the_figure() {
        let ctx = egui::Context::default();
        let shown = |width: f32| {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                let seg = Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(width, 18.0));
                paint_share_label(ui.painter(), seg, "Not in the sidebar", "18%", Color32::WHITE);
            });
            out.textures_delta.clear();
            let texts = out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => {
                    assert!(t.pos.x + t.galley.size().x <= 10.0 + width, "{width}");
                    Some(t.galley.text().to_owned())
                }
                _ => None,
            });
            texts.collect::<Vec<_>>()
        };
        assert_eq!(shown(200.0), ["Not in the sidebar", "18%"]);
        let cut = shown(90.0);
        assert!(cut[0].ends_with('…') && cut[1] == "18%", "{cut:?}");
        assert!(shown(40.0).is_empty());
    }

    #[test]
    fn share_bar_labels_meet_aa_in_every_theme() {
        for theme in ThemeKind::ALL {
            let p = Palette::for_theme(theme);
            let projects = ["paseo", "spydr", "atlas", "billing", "docs", "web", "infra", "mobile"].map(identity_color);
            for color in projects.into_iter().chain([p.accent_bright, leftover_color(&p)]) {
                for alpha in [0.68, 0.88] {
                    let under = p.surface1.blend(neutral_fill(&p)).blend(color.gamma_multiply(alpha));
                    let ratio = contrast(share_text(&p, color, alpha), under);
                    assert!(ratio >= 4.5, "{theme:?} {color:?} {alpha} {ratio}");
                }
            }
        }
    }

    #[test]
    fn process_page_row_cache_hits_and_keys_inputs() {
        let mut st = state();
        let mut page = ProcessPage::default();

        page.ensure_fresh(&st);
        assert_eq!(page.rebuilds, 1);

        // Unchanged inputs hit the cache without rebuilding.
        page.ensure_fresh(&st);
        assert_eq!(page.rebuilds, 1);

        // Filter, sort column, and toggle changes automatically invalidate.
        page.filter = "cargo".into();
        page.ensure_fresh(&st);
        assert_eq!(page.rebuilds, 2);

        page.ensure_fresh(&st);
        assert_eq!(page.rebuilds, 2);

        page.column = SortColumn::Memory;
        page.ensure_fresh(&st);
        assert_eq!(page.rebuilds, 3);

        st.processes.revision += 1;
        page.ensure_fresh(&st);
        assert_eq!(page.rebuilds, 4);

        // Renaming an agent invalidates automatically even without a process snapshot revision bump.
        st.agents.get_mut("a").unwrap().snapshot.title = Some("Renamed task".into());
        page.ensure_fresh(&st);
        assert_eq!(page.rebuilds, 5);
    }

    #[test]
    fn confirming_end_in_standard_mode_does_not_overlap_rightmost_column() {
        let st = state();
        let p = st.palette;
        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        let mut page = ProcessPage {
            mode: ResourceMode::Standard,
            agents_open: true,
            ..Default::default()
        };
        page.ensure_fresh(&st);
        let proc_row = page
            .rows
            .iter()
            .find(|r| matches!(r.kind, RowKind::Process { info, .. } if info.pid == 12))
            .expect("cargo process row");
        let RowKind::Process { info, .. } = &proc_row.kind else { unreachable!() };
        let list = ListContext {
            state: &st,
            p: &p,
            confirming: Some((info.pid, info.started)),
            full_bar: 200.0,
            show_gpu: false,
            show_net: false,
            sort_column: SortColumn::Cpu,
            mode: ResourceMode::Standard,
            can_end: true,
            show_qos: false,
        };
        let row_rect = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(700.0, ROW_HEIGHT));
        let mut still_asking = false;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 100.0))),
            events: vec![egui::Event::PointerMoved(row_rect.center())],
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            let _ = show_row(ui, &list, row_rect, proc_row, 0, true, false, &mut still_asking);
        });
        out.textures_delta.clear();
        assert!(still_asking);
        let end_rect = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "End" => Some(t.visual_bounding_rect()),
                _ => None,
            })
            .expect("End confirmation label rendered");
        // No column figure should intersect the End confirmation button area.
        for s in &out.shapes {
            if let egui::Shape::Text(t) = &s.shape {
                let txt = t.galley.text();
                if txt != "End" {
                    assert!(
                        !t.visual_bounding_rect().intersects(end_rect),
                        "text {txt:?} overlaps End button: {:?} vs {:?}",
                        t.visual_bounding_rect(),
                        end_rect
                    );
                }
            }
        }
    }

    #[test]
    fn workspace_cache_dir_hints_reuse_entries_and_stay_bounded() {
        let mut cache = HashMap::new();
        let first = cached_workspace_cache_dirs(&mut cache, "/nonexistent-hexu-test-a").to_vec();
        assert!(first.is_empty());
        assert_eq!(cache.len(), 1);
        // Second lookup hits the cache without inserting a duplicate.
        let _ = cached_workspace_cache_dirs(&mut cache, "/nonexistent-hexu-test-a");
        assert_eq!(cache.len(), 1);

        for i in 0..MAX_CACHE_DIR_HINTS {
            cache.insert(format!("/fake/{i}"), Vec::new());
        }
        assert!(cache.len() >= MAX_CACHE_DIR_HINTS);
        let _ = cached_workspace_cache_dirs(&mut cache, "/nonexistent-hexu-test-overflow");
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn daemon_filter_matches_daemon_group() {
        let mut st = state();
        let mut daemon = process(999, 1, "paseo", "hexu-server", 1.5);
        daemon.owner = Owner::Paseo;
        st.processes.snapshot.processes.push(daemon);
        let mut page = ProcessPage { filter: "daemon".into(), ..ProcessPage::default() };
        page.rebuild(&st);
        assert!(
            matches!(page.rows.first().map(|r| &r.kind), Some(RowKind::Paseo)),
            "filtering by 'daemon' should match the Daemon group: {:?}",
            summary(&page)
        );
    }
}
