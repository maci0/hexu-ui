//! Filesystem, kernel storage I/O, and Git worktree telemetry tab inside Resources.

use crate::clipboard::write_clipboard_text;
use crate::display::{home_relative, plural, relative_time};
use crate::fs_stats::{
    BcachefsStats, BtrfsStats, DeviceRate, Ext4Stats, F2fsStats, FsDetail, FsHealth, FsPerfSample,
    FsSpace, HealthLevel, MountedFs, NfsStats, WorktreeEntry, WorktreeLink, WorktreeSummary,
    XfsStats, ZfsStats, compact_btrfs_feature, format_compact_count, format_duration_ms,
    sparkline_bars,
};
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::{Palette, ui_font, ui_mono, ui_px, ui_row};
use crate::ui::plugins::list_card;
use crate::ui::processes::{Action, format_memory, format_rate};
use crate::ui::widgets::{
    ButtonKind, IconButton, TextButton, Tone, badge, badge_width, cached_no_wrap_galley,
    confirm_removal, copy_icon, empty_state, hairline, hover_fill, mark_copied, name_button,
    neutral_fill, paint_cached_text, paint_focus_ring, paint_icon, paint_meter, paint_spinner,
    paint_truncated_text, row_galley_top, text_tooltip, tooltip,
};
use egui::emath::GuiRounding as _;
use egui::{Align, Align2, Color32, CornerRadius, Layout, Pos2, Rect, Role, Sense, Stroke, Ui, Vec2, WidgetInfo};
use fastframe_fonts::Weight;
use std::collections::HashSet;
use std::path::Path;

const MAX_VISIBLE_REPOS: usize = 30;
const MAX_VISIBLE_WORKTREES: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WorktreeSort {
    #[default]
    Count,
    Files,
    Loose,
}

impl WorktreeSort {
    fn next(self) -> Self {
        match self {
            Self::Count => Self::Files,
            Self::Files => Self::Loose,
            Self::Loose => Self::Count,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Count => "by worktrees",
            Self::Files => "by files",
            Self::Loose => "by loose objects",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GraphWindow {
    #[default]
    TwoMin,
    FifteenMin,
}

impl GraphWindow {
    pub fn toggle(self) -> Self {
        match self {
            Self::TwoMin => Self::FifteenMin,
            Self::FifteenMin => Self::TwoMin,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::TwoMin => "2m",
            Self::FifteenMin => "15m",
        }
    }
}

#[derive(Clone, Debug, Default)]
struct CachedKernelGraphs {
    revision: u64,
    window: GraphWindow,
    used_15m: bool,
    read_vals: Vec<f32>,
    write_vals: Vec<f32>,
    psi_some: Vec<f32>,
    psi_full: Vec<f32>,
    rx_vals: Vec<f32>,
    tx_vals: Vec<f32>,
    stalls: Vec<bool>,
    peak_r: u64,
    peak_w: u64,
    peak_psi: f32,
    peak_rx: u64,
    peak_tx: u64,
    stall_count: usize,
    #[cfg(test)]
    rebuilds: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WorktreeSlice {
    #[default]
    All,
    Stale,
    Ghost,
    Linked,
}

impl WorktreeSlice {
    const ALL: [Self; 4] = [Self::All, Self::Stale, Self::Ghost, Self::Linked];

    const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Stale => "Stale",
            Self::Ghost => "Missing",
            Self::Linked => "Linked",
        }
    }

    fn matches(self, w: &WorktreeEntry, now_secs: i64) -> bool {
        const STALE_SECS: i64 = 7 * 86_400;
        match self {
            Self::All => true,
            Self::Stale => w.exists && w.mtime_secs > 0 && now_secs.saturating_sub(w.mtime_secs) >= STALE_SECS,
            Self::Ghost => !w.exists,
            Self::Linked => w.link.is_some(),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct CachedWorktreeView {
    revision: Option<u64>,
    repos_len: usize,
    query: String,
    origin_filter: Option<String>,
    wt_slice: WorktreeSlice,
    sort_by: WorktreeSort,
    stale_bucket: i64,
    /// Indices into `WorktreeSummary::repos` paired with matching indices into `RepoWorktrees::worktrees`.
    repos: Vec<(usize, Vec<usize>)>,
    #[cfg(test)]
    rebuilds: u64,
}

#[derive(Clone, Debug, Default)]
pub struct FsPage {
    internals_open: HashSet<String>,
    devices_open: bool,
    repos_open: bool,
    expanded_repos: HashSet<String>,
    sort_by: WorktreeSort,
    window: GraphWindow,
    origin_filter: Option<String>,
    wt_slice: WorktreeSlice,
    prune_armed: bool,
    /// Monotonic counter incremented on any local UI interaction (toggles, sort, prune arm)
    /// so retained frame replay invalidates deterministically in O(1).
    ui_rev: u64,
    cached_graphs: CachedKernelGraphs,
    cached_worktrees: CachedWorktreeView,
}

impl FsPage {
    pub const fn ui_revision(&self) -> u64 {
        self.ui_rev
    }

    pub const fn graph_window(&self) -> GraphWindow {
        self.window
    }

    pub fn toggle_graph_window(&mut self) {
        self.window = self.window.toggle();
        self.bump();
    }

    fn bump(&mut self) {
        self.ui_rev = self.ui_rev.wrapping_add(1);
    }

    fn ensure_kernel_graphs(
        &mut self,
        revision: u64,
        used_15m: bool,
        history: &std::collections::VecDeque<FsPerfSample>,
    ) {
        if self.cached_graphs.revision == revision
            && self.cached_graphs.window == self.window
            && self.cached_graphs.used_15m == used_15m
            && self.cached_graphs.read_vals.len() == history.len()
        {
            return;
        }
        let g = &mut self.cached_graphs;
        g.revision = revision;
        g.window = self.window;
        g.used_15m = used_15m;
        g.read_vals.clear();
        g.write_vals.clear();
        g.psi_some.clear();
        g.psi_full.clear();
        g.rx_vals.clear();
        g.tx_vals.clear();
        g.stalls.clear();
        g.peak_r = 0;
        g.peak_w = 0;
        g.peak_psi = 0.0;
        g.peak_rx = 0;
        g.peak_tx = 0;
        g.stall_count = 0;
        #[cfg(test)]
        {
            g.rebuilds += 1;
        }
        for s in history {
            g.read_vals.push(s.read_bps as f32);
            g.write_vals.push(s.write_bps as f32);
            g.psi_some.push(s.psi_some10);
            g.psi_full.push(s.psi_full10);
            g.rx_vals.push(s.rx_bps as f32);
            g.tx_vals.push(s.tx_bps as f32);
            let stall = s.is_stall();
            g.stalls.push(stall);
            if stall {
                g.stall_count += 1;
            }
            g.peak_r = g.peak_r.max(s.read_bps);
            g.peak_w = g.peak_w.max(s.write_bps);
            g.peak_psi = g.peak_psi.max(s.psi_some10).max(s.psi_full10);
            g.peak_rx = g.peak_rx.max(s.rx_bps);
            g.peak_tx = g.peak_tx.max(s.tx_bps);
        }
    }

    fn ensure_worktree_view(
        &mut self,
        revision: u64,
        wt: &WorktreeSummary,
        query: &str,
        now_secs: i64,
    ) {
        let stale_bucket = if self.wt_slice == WorktreeSlice::Stale {
            now_secs / 60
        } else {
            0
        };
        if self.cached_worktrees.revision == Some(revision)
            && self.cached_worktrees.repos_len == wt.repos.len()
            && self.cached_worktrees.query == query
            && self.cached_worktrees.origin_filter == self.origin_filter
            && self.cached_worktrees.wt_slice == self.wt_slice
            && self.cached_worktrees.sort_by == self.sort_by
            && self.cached_worktrees.stale_bucket == stale_bucket
        {
            return;
        }
        let origin_filter = self.origin_filter.as_deref();
        let wt_slice = self.wt_slice;
        let wt_passes = |w: &WorktreeEntry| {
            (query.is_empty() || worktree_matches(w, query))
                && origin_filter.is_none_or(|orig| w.origin == orig)
                && wt_slice.matches(w, now_secs)
        };
        let has_wt_filter = origin_filter.is_some() || wt_slice != WorktreeSlice::All;
        let mut repos: Vec<(usize, Vec<usize>)> = wt
            .repos
            .iter()
            .enumerate()
            .filter_map(|(ri, r)| {
                let matching: Vec<usize> = r
                    .worktrees
                    .iter()
                    .enumerate()
                    .filter_map(|(wi, w)| wt_passes(w).then_some(wi))
                    .collect();
                let include = if has_wt_filter {
                    !matching.is_empty()
                } else {
                    query.is_empty()
                        || contains_ci(&r.name, query)
                        || contains_ci(&r.path, query)
                        || !matching.is_empty()
                };
                include.then_some((ri, matching))
            })
            .collect();
        match self.sort_by {
            WorktreeSort::Count => repos.sort_by(|(ai, _), (bi, _)| {
                let (a, b) = (&wt.repos[*ai], &wt.repos[*bi]);
                (b.live + b.ghost)
                    .cmp(&(a.live + a.ghost))
                    .then_with(|| b.tracked_files.cmp(&a.tracked_files))
                    .then_with(|| a.name.cmp(&b.name))
            }),
            WorktreeSort::Files => repos.sort_by(|(ai, _), (bi, _)| {
                let (a, b) = (&wt.repos[*ai], &wt.repos[*bi]);
                b.tracked_files
                    .cmp(&a.tracked_files)
                    .then_with(|| b.live.cmp(&a.live))
                    .then_with(|| a.name.cmp(&b.name))
            }),
            WorktreeSort::Loose => repos.sort_by(|(ai, _), (bi, _)| {
                let (a, b) = (&wt.repos[*ai], &wt.repos[*bi]);
                b.loose_objects
                    .cmp(&a.loose_objects)
                    .then_with(|| b.tracked_files.cmp(&a.tracked_files))
                    .then_with(|| a.name.cmp(&b.name))
            }),
        }
        let cache = &mut self.cached_worktrees;
        cache.revision = Some(revision);
        cache.repos_len = wt.repos.len();
        cache.query.clear();
        cache.query.push_str(query);
        cache.origin_filter.clone_from(&self.origin_filter);
        cache.wt_slice = self.wt_slice;
        cache.sort_by = self.sort_by;
        cache.stale_bucket = stale_bucket;
        cache.repos = repos;
        #[cfg(test)]
        {
            cache.rebuilds += 1;
        }
    }
}

fn health_tone(level: HealthLevel) -> Tone {
    match level {
        HealthLevel::Ok => Tone::Success,
        HealthLevel::Warn => Tone::Warning,
        HealthLevel::Crit => Tone::Danger,
    }
}

fn bar_color(p: &Palette, pct: f32) -> Color32 {
    if pct >= 90.0 {
        Tone::Danger.fill(p)
    } else if pct >= 75.0 {
        Tone::Warning.fill(p)
    } else {
        p.meter()
    }
}

/// [`bar_color`] for a figure in text.
fn figure_color(p: &Palette, pct: f32) -> Color32 {
    if pct >= 90.0 {
        Tone::Danger.color(p)
    } else if pct >= 75.0 {
        Tone::Warning.color(p)
    } else {
        Tone::Success.color(p)
    }
}

fn meta_accent(p: &Palette) -> Color32 {
    if p.dark {
        Color32::from_rgb(0xC0, 0x7A, 0xE0)
    } else {
        Color32::from_rgb(0x8E, 0x44, 0xAD)
    }
}

/// The colors do not depend on the accent, which can be the blue, green or orange of another origin.
/// The warning color is left out: a missing worktree has it.
fn origin_color(p: &Palette, origin: &str) -> Color32 {
    match origin {
        "paseo" if p.dark => Color32::from_rgb(0x1F, 0xC7, 0xC7),
        "paseo" => Color32::from_rgb(0x0B, 0x90, 0x90),
        "antigravity" => Color32::from_rgb(0x4C, 0x8D, 0xF6),
        "codex" => Tone::Success.fill(p),
        "claude" => Color32::from_rgb(0xD9, 0x77, 0x57),
        "scratch" if p.dark => Color32::from_rgb(0xF0, 0xA0, 0xC8),
        "scratch" => Color32::from_rgb(0xE8, 0x79, 0xB9),
        "projects" => meta_accent(p),
        _ => p.foreground_muted,
    }
}

/// The name of an origin that [`classify_worktree_origin`](crate::fs_stats::classify_worktree_origin) gives.
fn origin_title(origin: &str) -> &str {
    match origin {
        "paseo" => "hexu",
        "antigravity" => "Antigravity",
        "codex" => "Codex",
        "claude" => "Claude",
        "scratch" => "Temporary",
        "projects" => "Projects",
        _ => "Other",
    }
}

fn card_bottom_radius(p: &Palette, open: bool) -> u8 {
    if open || p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        3
    } else {
        7
    }
}

fn pill_radius(p: &Palette, radius: u8) -> CornerRadius {
    if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(radius)
    }
}

pub fn show_filesystem(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    page: &mut FsPage,
    filter: &str,
) -> Option<Action> {
    if state.fs_stats.snapshot.sampled_secs == 0 {
        ui.add_space(72.0);
        let size = Vec2::new(ui.available_width(), ui_row(44.0));
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        paint_spinner(
            ui.painter(),
            Pos2::new(rect.center().x, rect.top() + 12.0),
            8.0,
            p.foreground_muted,
            state.anim_time(),
        );
        paint_cached_text(
            ui.painter(),
            Pos2::new(rect.center().x, rect.top() + ui_row(34.0)),
            Align2::CENTER_CENTER,
            "Reading filesystem and worktree telemetry",
            ui_font(Weight::Regular, 12.0),
            p.foreground_muted,
        );
        ui.ctx().request_repaint();
        return None;
    }

    let query = filter.trim().to_lowercase();
    let mut action = None;
    let mut want_refresh = false;
    let mut want_prune = false;
    let mut want_gc: Option<(String, String)> = None;

    {
        let fs_rev = state.fs_stats.revision;
        let snap = &state.fs_stats.snapshot;
        let (used_15m, history) = match page.window {
            GraphWindow::TwoMin => (false, &state.fs_stats.history),
            GraphWindow::FifteenMin if !state.fs_stats.history_15m.is_empty() => {
                (true, &state.fs_stats.history_15m)
            }
            GraphWindow::FifteenMin => (false, &state.fs_stats.history),
        };
        let pruning = state.fs_stats.is_pruning();
        let gc_repo = state.fs_stats.gc_running_repo();
        let now_secs = state.frame_now_secs;
        let anim_time = state.anim_time();
        let tracked_inotify = (
            state.processes.snapshot.inotify_instances,
            state.processes.snapshot.inotify_watches,
        );

        let has_linux_kernel =
            if state.is_remote_resources() { snap.kernel.is_linux() } else { cfg!(target_os = "linux") };
        if has_linux_kernel || snap.sampled_secs != 0 {
            page.ensure_kernel_graphs(fs_rev, used_15m, history);
            show_kernel_card(
                ui,
                p,
                &snap.kernel,
                &snap.overall_health,
                history.back().copied().unwrap_or_default(),
                tracked_inotify,
                has_linux_kernel,
                page,
                &mut want_refresh,
            );
            ui.add_space(10.0);
        }

        // 2. Mounted filesystems (rich FS cards first, then compact table for generic mounts).
        let matching: Vec<&MountedFs> = snap
            .filesystems
            .iter()
            .filter(|fs| {
                query.is_empty()
                    || contains_ci(&fs.mount_point, &query)
                    || contains_ci(&fs.fstype, &query)
                    || contains_ci(&fs.source, &query)
                    || fs.extra_mounts.iter().any(|m| contains_ci(m, &query))
            })
            .collect();

        let (rich, compact): (Vec<_>, Vec<_>) = matching.into_iter().partition(|fs| fs.is_rich());

        if rich.is_empty() && compact.is_empty() && !query.is_empty() {
            empty_state(
                ui,
                p,
                Icon::Server,
                "No matching filesystems",
                "Try a mount point, filesystem type, or device name.",
                None,
            );
            if snap.worktrees.is_some() {
                ui.add_space(10.0);
            }
        } else {
            let title = if rich.is_empty() { "Mounts" } else { "Other mounts" };
            for fs in rich {
                show_rich_fs_card(ui, p, fs, page);
                ui.add_space(10.0);
            }
            if !compact.is_empty() {
                show_compact_fs_card(ui, p, title, &compact);
                ui.add_space(10.0);
            }
        }

        // 3. Git Worktrees observatory with Workspace / Agent / Subagent links.
        if let Some(wt) = &snap.worktrees {
            if wt.prunable == 0 && page.prune_armed {
                page.prune_armed = false;
                page.bump();
            }
            action = show_worktrees_card(
                ui,
                p,
                fs_rev,
                wt,
                page,
                &query,
                pruning,
                gc_repo,
                now_secs,
                anim_time,
                &mut want_prune,
                &mut want_gc,
            );
        }
    }

    if want_refresh {
        let ctx = crate::fs_stats::WorktreeContext::from_state(state);
        state.fs_stats.request_refresh(ctx);
    }
    if want_prune {
        page.prune_armed = false;
        page.bump();
        state.fs_stats.start_prune(ui.ctx());
    }
    if let Some((repo_name, repo_path)) = want_gc {
        page.bump();
        state.fs_stats.start_git_gc(repo_name, repo_path, ui.ctx());
    }

    action
}

// ---------------------------------------------------------------------------
// Kernel I/O, VFS & Block devices card
// ---------------------------------------------------------------------------

#[expect(clippy::too_many_arguments)]
fn show_kernel_card(
    ui: &mut Ui,
    p: &Palette,
    kernel: &crate::fs_stats::KernelStorage,
    overall: &FsHealth,
    latest: FsPerfSample,
    (tracked_ino_inst, tracked_ino_watches): (u64, u64),
    has_linux_kernel: bool,
    page: &mut FsPage,
    want_refresh: &mut bool,
) {
    list_card(ui, p, |ui| {
        // Header row
        let (rect, slot) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(38.0)), Sense::hover());
        let cy = rect.center().y;
        let x = rect.left() + 16.0;
        let refresh_center = Pos2::new(rect.right() - 20.0, cy);
        if IconButton::new(Icon::RefreshCw, "Refresh filesystem and worktree telemetry")
            .small()
            .show_at(ui, p, refresh_center, slot.id.with("fs_refresh"))
            .clicked()
        {
            *want_refresh = true;
        }
        let badge_right = rect.right() - 38.0;
        let badge_w = badge_width(ui, &overall.label) + 4.0;
        let title_room = (badge_right - badge_w - x - 12.0).max(0.0);
        let title_w = paint_truncated_text(
            ui.painter(),
            x,
            cy,
            title_room,
            if has_linux_kernel { "Kernel I/O & VFS" } else { "Host I/O & Network" },
            ui_font(Weight::SemiBold, 13.0),
            p.foreground,
        );
        let badge_left = (badge_right - badge_w).max(x + title_w + 8.0).min(badge_right);
        if !overall.reason.is_empty() {
            let reason_room = (badge_left - (x + title_w + 8.0) - 8.0).max(0.0);
            if reason_room >= 24.0 {
                paint_truncated_text(
                    ui.painter(),
                    x + title_w + 8.0,
                    cy,
                    reason_room,
                    &overall.reason,
                    ui_font(Weight::Regular, 12.0),
                    p.foreground_extra_muted,
                );
            }
        }
        let badge_rect = Rect::from_min_max(
            Pos2::new(badge_left, rect.top() + 6.0),
            Pos2::new(badge_right, rect.bottom() - 6.0),
        );
        {
            // A child, since a scope would move the row below up to its own end.
            let place = egui::UiBuilder::new().max_rect(badge_rect).layout(egui::Layout::right_to_left(egui::Align::Center));
            let ui = &mut ui.new_child(place);
            let resp = badge(ui, p, health_tone(overall.level), &overall.label);
            tooltip(resp, p, &overall.reason, None);
        }

        let swap = kernel.swap;
        let swap_val = if let Some(ratio) = swap.zram_ratio() {
            format!("{} ({ratio:.1}x)", format_memory(swap.swap_used_bytes))
        } else if swap.swap_total_bytes > 0 {
            format!(
                "{} / {}",
                format_memory(swap.swap_used_bytes),
                format_memory(swap.swap_total_bytes),
            )
        } else {
            "off".to_owned()
        };
        let swap_col = if swap.oom_kills_delta > 0 || swap.swap_used_pct() >= 90.0 {
            Tone::Danger.color(p)
        } else if swap.swap_used_pct() >= 75.0 || swap.swap_in_bps + swap.swap_out_bps >= 16 * 1024 * 1024 {
            Tone::Warning.color(p)
        } else {
            p.foreground
        };
        let swap_tip = if has_linux_kernel && !kernel.is_partial() {
            let mut lines = Vec::with_capacity(4);
            if swap.swap_total_bytes > 0 {
                lines.push(format!(
                    "Swap: {} / {} ({:.0}%)",
                    format_memory(swap.swap_used_bytes),
                    format_memory(swap.swap_total_bytes),
                    swap.swap_used_pct(),
                ));
                lines.push(format!(
                    "Rate: in {} · out {}",
                    format_rate(swap.swap_in_bps),
                    format_rate(swap.swap_out_bps),
                ));
            } else {
                lines.push("Swap: off".to_owned());
            }
            if swap.zram_orig_bytes > 0 {
                lines.push(format!(
                    "ZRAM: {} orig → {} compr ({} RAM)",
                    format_memory(swap.zram_orig_bytes),
                    format_memory(swap.zram_compr_bytes),
                    format_memory(swap.zram_mem_used_bytes),
                ));
            }
            lines.push(format!("OOM kills since boot: {}", swap.oom_kills));
            lines.join("\n")
        } else if swap.swap_total_bytes > 0 {
            format!(
                "Swap: {} / {} ({:.0}%)",
                format_memory(swap.swap_used_bytes),
                format_memory(swap.swap_total_bytes),
                swap.swap_used_pct(),
            )
        } else {
            "Swap: off".to_owned()
        };

        let net_val = format!(
            "↓{} · ↑{}",
            format_rate(kernel.net.rx_bps),
            format_rate(kernel.net.tx_bps),
        );
        let net_tip = if kernel.net.ifaces.is_empty() {
            "No active network interfaces".to_owned()
        } else {
            kernel
                .net
                .ifaces
                .iter()
                .take(6)
                .map(|i| {
                    format!(
                        "{}: RX {} · TX {} (err {}/{})",
                        i.name,
                        format_rate(i.rx_bps),
                        format_rate(i.tx_bps),
                        i.rx_errs,
                        i.tx_errs,
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        if has_linux_kernel {
            hairline(ui, p);

            // 4-column hairline-divided KPI row: I/O pressure | dirty pages | VFS Caches | Slab
            let psi_val = match kernel.psi_io {
                Some(psi) if psi.full_avg10 >= 0.1 => {
                    format!("{:.1}% / {:.1}%", psi.some_avg10, psi.full_avg10)
                }
                Some(psi) => format!("{:.1}%", psi.some_avg10),
                None => "n/a".to_owned(),
            };
            let psi_color = match kernel.psi_io {
                Some(psi) if psi.full_avg10 >= 15.0 || psi.some_avg10 >= 40.0 => Tone::Danger.color(p),
                Some(psi) if psi.full_avg10 >= 5.0 || psi.some_avg10 >= 15.0 => Tone::Warning.color(p),
                Some(_) => p.foreground,
                None => p.foreground_muted,
            };
            let psi_tip = kernel.psi_io.map(|psi| {
                format!(
                    "Time that some tasks waited for I/O: {:.1}% / {:.1}% / {:.1}% (10s / 60s / 300s)\nTime that all tasks waited: {:.1}% / {:.1}% / {:.1}%",
                    psi.some_avg10, psi.some_avg60, psi.some_avg300,
                    psi.full_avg10, psi.full_avg60, psi.full_avg300,
                )
            });

            let dirty_wb = format!(
                "{} / {}",
                format_memory(kernel.mem.dirty_bytes),
                format_memory(kernel.mem.writeback_bytes)
            );
            let dirty_color = if kernel.mem.dirty_bytes + kernel.mem.writeback_bytes >= 256 * 1024 * 1024 {
                Tone::Warning.color(p)
            } else {
                p.foreground
            };

            let (caches_color, vfs_val) = if kernel.is_partial() {
                (p.foreground_muted, "n/a".to_owned())
            } else {
                let counts = [kernel.vfs.dentries, kernel.vfs.inodes].map(format_compact_count);
                (p.foreground, counts.join(" · "))
            };
            let vfs_tip = (!kernel.is_partial()).then(|| format!(
                "Dentries: {} ({} free)\nInodes: {} ({} free)\nOpen FDs: {} / {}",
                format_compact_count(kernel.vfs.dentries),
                format_compact_count(kernel.vfs.dentries_unused),
                format_compact_count(kernel.vfs.inodes),
                format_compact_count(kernel.vfs.inodes_unused),
                format_compact_count(kernel.vfs.open_files),
                format_compact_count(kernel.vfs.max_files),
            ));

            let slab_val = if kernel.is_partial() {
                "n/a".to_owned()
            } else {
                let mem = &kernel.mem;
                [mem.slab_reclaimable_bytes, mem.slab_unreclaimable_bytes].map(format_memory).join(" / ")
            };

            paint_kpi_strip(
                ui,
                p,
                &[
                    KpiCell {
                        label: "I/O pressure",
                        value: &psi_val,
                        color: psi_color,
                        tip: psi_tip.as_deref(),
                    },
                    KpiCell {
                        label: "Unwritten / writing",
                        value: &dirty_wb,
                        color: dirty_color,
                        tip: Some("Changed file data in memory that is not on the disk yet, and what is being written now"),
                    },
                    KpiCell {
                        label: "Cached names · inodes",
                        value: &vfs_val,
                        color: caches_color,
                        tip: vfs_tip.as_deref(),
                    },
                    KpiCell {
                        label: "Slab freeable / fixed",
                        value: &slab_val,
                        color: caches_color,
                        tip: Some("Kernel object memory that can be freed, and memory that cannot"),
                    },
                ],
            );

            // Second KPI row: CPU/Mem PSI | Swap/ZRAM | Inotify | Network I/O
            hairline(ui, p);
            let cpu_mem_psi = match (kernel.psi_cpu, kernel.psi_mem) {
                (Some(c), Some(m)) => format!("{:.1}% · {:.1}%", c.some_avg10, m.some_avg10),
                (Some(c), None) => format!("{:.1}% · n/a", c.some_avg10),
                (None, Some(m)) => format!("n/a · {:.1}%", m.some_avg10),
                (None, None) => "n/a".to_owned(),
            };
            let cpu_mem_col = if kernel.psi_mem.is_some_and(|m| m.full_avg10 >= 10.0 || m.some_avg10 >= 30.0) {
                Tone::Danger.color(p)
            } else if kernel.psi_mem.is_some_and(|m| m.full_avg10 >= 2.0 || m.some_avg10 >= 10.0) {
                Tone::Warning.color(p)
            } else {
                p.foreground
            };
            let cpu_mem_tip = format!(
                "CPU pressure in 10 / 60 / 300s: {}\nMemory pressure in 10 / 60 / 300s: {}",
                kernel.psi_cpu.map_or_else(
                    || "n/a".into(),
                    |c| format!("{:.1}% / {:.1}% / {:.1}%", c.some_avg10, c.some_avg60, c.some_avg300)
                ),
                kernel.psi_mem.map_or_else(
                    || "n/a".into(),
                    |m| format!(
                        "{:.1}% / {:.1}% / {:.1}% (full {:.1}%)",
                        m.some_avg10, m.some_avg60, m.some_avg300, m.full_avg10
                    )
                ),
            );

            let ino = kernel.vfs.inotify;
            let watches = tracked_ino_watches.max(ino.tracked_watches);
            let instances = tracked_ino_inst.max(ino.tracked_instances);
            let ino_val = if ino.max_user_watches > 0 {
                format!(
                    "{} / {}",
                    format_compact_count(watches),
                    format_compact_count(ino.max_user_watches),
                )
            } else {
                "n/a".to_owned()
            };
            let ino_col = if ino.max_user_watches > 0 && watches * 10 >= ino.max_user_watches * 8 {
                Tone::Warning.color(p)
            } else {
                p.foreground
            };
            let ino_tip = format!(
                "Tracked agent/daemon inotify watches: {} / {} max\nTracked inotify instances: {} / {} max",
                format_compact_count(watches),
                format_compact_count(ino.max_user_watches),
                instances,
                ino.max_user_instances,
            );

            paint_kpi_strip(
                ui,
                p,
                &[
                    KpiCell {
                        label: "CPU · memory pressure",
                        value: &cpu_mem_psi,
                        color: cpu_mem_col,
                        tip: Some(&cpu_mem_tip),
                    },
                    KpiCell {
                        label: "Swap / ZRAM",
                        value: &swap_val,
                        color: swap_col,
                        tip: Some(&swap_tip),
                    },
                    KpiCell {
                        label: "Inotify watches",
                        value: &ino_val,
                        color: ino_col,
                        tip: Some(&ino_tip),
                    },
                    KpiCell {
                        label: "Network I/O",
                        value: &net_val,
                        color: p.foreground,
                        tip: Some(&net_tip),
                    },
                ],
            );
        } else {
            hairline(ui, p);
            let total_r: u64 = kernel.devices.iter().map(|d| d.read_bps).sum();
            let total_w: u64 = kernel.devices.iter().map(|d| d.write_bps).sum();
            let io_val = if kernel.is_partial() {
                "n/a".to_owned()
            } else {
                format!("{} / {}", format_rate(total_r), format_rate(total_w))
            };
            let io_tip = format!(
                "Volume I/O across {}: {} read · {} written",
                plural(kernel.devices.len(), "disk"),
                format_rate(total_r),
                format_rate(total_w),
            );
            paint_kpi_strip(
                ui,
                p,
                &[
                    KpiCell {
                        label: "Disk read / written",
                        value: &io_val,
                        color: p.foreground,
                        tip: Some(&io_tip),
                    },
                    KpiCell {
                        label: "Swap",
                        value: &swap_val,
                        color: swap_col,
                        tip: Some(&swap_tip),
                    },
                    KpiCell {
                        label: "Network I/O",
                        value: &net_val,
                        color: p.foreground,
                        tip: Some(&net_tip),
                    },
                ],
            );
        }

        // Live performance graphs: Block I/O + optional IO PSI + Network I/O (with stall markers).
        if !page.cached_graphs.read_vals.is_empty() {
            hairline(ui, p);
            show_kernel_perf_graphs(
                ui,
                p,
                &page.cached_graphs,
                latest,
                &kernel.net,
                has_linux_kernel,
                !kernel.is_partial(),
            );
        }

        // Inline NVMe thermal & PCIe link health ribbon
        if !kernel.nvme.is_empty() {
            hairline(ui, p);
            show_nvme_ribbon(ui, p, &kernel.nvme);
        }

        // Collapsible block device activity row
        if !kernel.devices.is_empty() {
            hairline(ui, p);
            let (rect, slot) = ui.allocate_exact_size(
                Vec2::new(ui.available_width(), ui_row(30.0)),
                Sense::click(),
            );
            let slot = slot.on_hover_cursor(egui::CursorIcon::PointingHand);
            crate::pane::zone(rect);
            if slot.hovered() {
                let bottom = card_bottom_radius(p, page.devices_open);
                ui.painter().rect_filled(
                    rect,
                    CornerRadius { nw: 0, ne: 0, sw: bottom, se: bottom },
                    hover_fill(p),
                );
            }
            paint_focus_ring(ui, p, rect, &slot);
            slot.widget_info(|| WidgetInfo::selected(Role::DisclosureTriangle, true, page.devices_open, "Disks"));
            if slot.clicked() {
                page.devices_open = !page.devices_open;
                page.bump();
            }
            let cy = rect.center().y;
            let mut x = rect.left() + 16.0;
            let max_dots = ((rect.width() * 0.25) / 11.0).floor().clamp(1.0, 12.0) as usize;
            for dev in kernel.devices.iter().take(max_dots) {
                let busy = dev.busy_pct.unwrap_or(0.0);
                let dot_color = if busy >= 80.0 {
                    Tone::Danger.fill(p)
                } else if busy >= 35.0 || dev.queue_depth >= 4 {
                    Tone::Warning.fill(p)
                } else if busy > 0.0 || dev.queue_depth > 0 || dev.read_bps > 0 || dev.write_bps > 0 {
                    Tone::Success.fill(p)
                } else {
                    p.dot_idle
                };
                ui.painter().circle_filled(Pos2::new(x + 3.5, cy), 3.5, dot_color);
                x += 11.0;
            }
            let total_r: u64 = kernel.devices.iter().map(|d| d.read_bps).sum();
            let total_w: u64 = kernel.devices.iter().map(|d| d.write_bps).sum();
            let summary = if kernel.vfs.max_files > 0 {
                format!(
                    "{} · {} read · {} written · {} of {} files open",
                    plural(kernel.devices.len(), "block device"),
                    format_rate(total_r),
                    format_rate(total_w),
                    format_compact_count(kernel.vfs.open_files),
                    format_compact_count(kernel.vfs.max_files),
                )
            } else {
                format!(
                    "{} · {} read · {} written",
                    plural(kernel.devices.len(), "disk"),
                    format_rate(total_r),
                    format_rate(total_w),
                )
            };
            paint_truncated_text(
                ui.painter(),
                x + 6.0,
                cy,
                (rect.right() - x - 38.0).max(0.0),
                &summary,
                ui_mono(11.0),
                p.foreground_muted,
            );
            let chev = if page.devices_open { Icon::ChevronDown } else { Icon::ChevronRight };
            paint_icon(ui, chev, Pos2::new(rect.right() - 20.0, cy), 14.0, p.foreground_muted);

            if page.devices_open {
                hairline(ui, p);
                show_device_rows(ui, p, &kernel.devices);
            }
        }
    });
}

fn show_nvme_ribbon(ui: &mut Ui, p: &Palette, drives: &[crate::fs_stats::NvmeHealth]) {
    let (rect, slot) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(30.0)), Sense::hover());
    let cy = rect.center().y;
    let mut x = rect.left() + 16.0;
    let lbl_w = paint_cached_text(
        ui.painter(),
        Pos2::new(x, cy),
        Align2::LEFT_CENTER,
        "NVMe",
        ui_font(Weight::Medium, 11.0),
        p.foreground_muted,
    )
    .width();
    x += lbl_w + 10.0;
    let right_limit = rect.right() - 16.0;

    for (idx, drive) in drives.iter().enumerate() {
        let tone = if drive.is_crit() {
            Tone::Danger
        } else if drive.is_warn() {
            Tone::Warning
        } else {
            Tone::Success
        };
        let temp_str = drive.temp_c.map_or_else(|| "-".to_owned(), |t| format!("{t}°C"));
        let link = drive.link_label();
        let pill_txt = if link.is_empty() {
            format!("{} {temp_str}", drive.ctrl)
        } else {
            format!("{} {temp_str} · {link}", drive.ctrl)
        };
        let pill_h = ui_row(19.0);
        let max_pill_text = ui_px(210.0);
        let pre_galley = crate::ui::widgets::truncated_galley(
            ui.painter(),
            &pill_txt,
            ui_mono(10.5),
            Color32::PLACEHOLDER,
            max_pill_text,
        );
        let pw = (pre_galley.size().x + 22.0).ceil();
        if x + pw > right_limit {
            let remaining = drives.len() - idx;
            let more_text = format!("+{remaining}");
            let more_w = cached_no_wrap_galley(ui.painter(), &more_text, ui_mono(10.5), p.foreground_muted)
                .size()
                .x
                .ceil();
            if x + more_w <= right_limit {
                let mrect = Rect::from_min_size(
                    Pos2::new(x, (cy - pill_h * 0.5).round_to_pixels(ui.pixels_per_point())),
                    Vec2::new(more_w + 4.0, pill_h),
                );
                paint_cached_text(
                    ui.painter(),
                    mrect.center(),
                    Align2::CENTER_CENTER,
                    &more_text,
                    ui_mono(10.5),
                    p.foreground_muted,
                );
                let more_tip = drives[idx..]
                    .iter()
                    .map(|d| {
                        let t = d.temp_c.map_or_else(|| "-".to_owned(), |t| format!("{t}°C"));
                        let l = d.link_label();
                        if l.is_empty() { format!("{} {t}", d.ctrl) } else { format!("{} {t} · {l}", d.ctrl) }
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let mresp = ui.interact(mrect, slot.id.with("nvme_more"), Sense::hover());
                text_tooltip(mresp, p, &more_tip, ui_mono(11.0));
            }
            break;
        }
        let prect = Rect::from_min_size(
            Pos2::new(x, (cy - pill_h * 0.5).round_to_pixels(ui.pixels_per_point())),
            Vec2::new(pw, pill_h),
        );
        let resp = ui.interact(prect, slot.id.with(("nvme", &drive.ctrl)), Sense::hover());
        let bg = if drive.is_crit() || drive.is_warn() {
            tone.fill(p).gamma_multiply(if resp.hovered() { 0.24 } else { 0.14 })
        } else if resp.hovered() {
            hover_fill(p)
        } else {
            neutral_fill(p)
        };
        ui.painter().rect(
            prect,
            pill_radius(p, 5),
            bg,
            Stroke::new(
                1.0,
                if drive.is_crit() || drive.is_warn() {
                    tone.fill(p).gamma_multiply(0.5)
                } else {
                    p.border
                },
            ),
            egui::StrokeKind::Inside,
        );
        ui.painter()
            .circle_filled(Pos2::new(prect.left() + 9.0, prect.center().y), 3.0, tone.fill(p));
        let txt_col = if drive.is_crit() || drive.is_warn() {
            p.status_text(tone.color(p), p.surface1.blend(bg))
        } else {
            p.foreground
        };
        ui.painter().galley(
            Pos2::new(prect.left() + 16.0, row_galley_top(ui.painter(), prect.center().y, &pre_galley)),
            pre_galley,
            txt_col,
        );
        let mut tip_lines = vec![if drive.model.is_empty() {
            drive.ctrl.clone()
        } else {
            format!("{} · {}", drive.ctrl, drive.model)
        }];
        if let Some(t) = drive.temp_c {
            let warn = drive.temp_warn_c.unwrap_or(70);
            let crit = drive.temp_crit_c.unwrap_or(80);
            tip_lines.push(format!("Temperature: {t}°C (warn {warn}°C, crit {crit}°C)"));
        }
        if !link.is_empty() {
            tip_lines.push(format!("PCIe link: {link}"));
        }
        text_tooltip(resp, p, &tip_lines.join("\n"), ui_font(Weight::Regular, 11.5));
        x += pw + 6.0;
    }
}

fn show_device_rows(ui: &mut Ui, p: &Palette, devices: &[DeviceRate]) {
    for dev in devices {
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(26.0)), Sense::hover());
        if !ui.is_rect_visible(rect) {
            continue;
        }
        let cy = rect.center().y;
        let left = rect.left() + 16.0;
        let right = rect.right() - 16.0;
        let name_col = ui_px(74.0);
        paint_truncated_text(
            ui.painter(),
            left,
            cy,
            name_col,
            &dev.short_name,
            ui_mono(11.5),
            p.foreground,
        );
        let bar_x = left + name_col + 6.0;
        let bar_w = ui_px(56.0);
        let busy = dev.busy_pct.unwrap_or(0.0);
        paint_meter(
            ui,
            p,
            Rect::from_min_size(Pos2::new(bar_x, (cy - 2.0).round_to_pixels(ui.pixels_per_point())), Vec2::new(bar_w, 4.0)),
            busy / 100.0,
            bar_color(p, busy),
        );
        let pct_str = match dev.busy_pct {
            Some(v) => format!("{v:.0}%"),
            None => "-".to_owned(),
        };
        let pct_color = if busy >= 90.0 {
            Tone::Danger.color(p)
        } else if busy >= 75.0 {
            Tone::Warning.color(p)
        } else {
            p.foreground_muted
        };
        let pct_right = bar_x + bar_w + ui_px(38.0);
        paint_cached_text(
            ui.painter(),
            Pos2::new(pct_right, cy),
            Align2::RIGHT_CENTER,
            pct_str,
            ui_mono(11.0),
            pct_color,
        );
        let (read, written) = (format_rate(dev.read_bps), format_rate(dev.write_bps));
        let rw = if rect.width() >= ui_row(560.0) {
            format!("{read:>9} read   {written:>9} written")
        } else {
            format!("R {read:>9}   W {written:>9}")
        };
        let mut right_edge = right;
        let q_color = if dev.queue_depth >= 8 {
            Tone::Danger.color(p)
        } else if dev.queue_depth >= 4 {
            Tone::Warning.color(p)
        } else {
            p.foreground_extra_muted
        };
        let q_w = paint_cached_text(
            ui.painter(),
            Pos2::new(right_edge, cy),
            Align2::RIGHT_CENTER,
            format!("queue {}", dev.queue_depth),
            ui_mono(11.0),
            q_color,
        )
        .width();
        right_edge -= q_w + 10.0;
        if let Some(temp) = dev.temp_c {
            let t_col = if temp >= 80 {
                Tone::Danger.color(p)
            } else if temp >= 70 {
                Tone::Warning.color(p)
            } else {
                p.foreground_muted
            };
            let t_str = format!("{temp}°C");
            let t_w = cached_no_wrap_galley(ui.painter(), &t_str, ui_mono(11.0), t_col).size().x;
            if right_edge - t_w > pct_right + 8.0 {
                paint_cached_text(
                    ui.painter(),
                    Pos2::new(right_edge, cy),
                    Align2::RIGHT_CENTER,
                    t_str,
                    ui_mono(11.0),
                    t_col,
                );
                right_edge -= t_w + 10.0;
            }
        }
        if !dev.link_label.is_empty() && rect.width() >= ui_row(560.0) {
            let l_w = paint_cached_text(
                ui.painter(),
                Pos2::new(right_edge, cy),
                Align2::RIGHT_CENTER,
                &dev.link_label,
                ui_mono(10.5),
                p.foreground_extra_muted,
            )
            .width();
            right_edge -= l_w + 10.0;
        }
        let rw_x = pct_right + 14.0;
        let rw_room = (right_edge - rw_x - 6.0).max(0.0);
        if rw_room >= 24.0 {
            paint_truncated_text(
                ui.painter(),
                rw_x,
                cy,
                rw_room,
                &rw,
                ui_mono(11.0),
                p.foreground_muted,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Mounted filesystems cards (Btrfs, ext4, XFS, ZFS, F2FS, bcachefs, NFS, generic)
// ---------------------------------------------------------------------------

fn show_rich_fs_card(ui: &mut Ui, p: &Palette, fs: &MountedFs, page: &mut FsPage) {
    list_card(ui, p, |ui| {
        // Card header with left-edge health accent bar & hover copy mount point
        let (rect, slot) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(38.0)), Sense::hover());
        let accent_bar = Rect::from_min_max(
            Pos2::new(rect.left() + 1.0, rect.top() + 7.0),
            Pos2::new(rect.left() + 4.0, rect.bottom() - 7.0),
        );
        ui.painter().rect_filled(
            accent_bar,
            pill_radius(p, 2),
            health_tone(fs.health.level).fill(p),
        );
        let cy = rect.center().y;
        let x = rect.left() + 16.0;
        let health_w = badge_width(ui, &fs.health.label) + 4.0;
        let health_right = rect.right() - 16.0;
        let health_left = (health_right - health_w).max(x + 80.0);
        let cp_id = slot.id.with(("cp_mnt", &fs.id));
        let cp_btn_id = cp_id.with("btn");
        let show_copy = ui.rect_contains_pointer(rect) || ui.ctx().memory(|m| m.has_focus(cp_btn_id));
        let right_content_edge = if show_copy {
            let copy = copy_icon(ui, cp_id, "Copy mount point").small();
            if copy
                .show_at(ui, p, Pos2::new(health_left - 16.0, cy), cp_btn_id)
                .clicked()
            {
                write_clipboard_text(ui.ctx(), &fs.mount_point);
                mark_copied(ui, cp_id);
            }
            health_left - 32.0
        } else {
            health_left - 8.0
        };
        let fs_type_label = fs.fstype.to_uppercase();
        let type_w = badge_width(ui, &fs_type_label) + 4.0;
        let title_room = (right_content_edge - type_w - 12.0 - x).clamp(0.0, ui_px(240.0));
        let title_w = paint_truncated_text(
            ui.painter(),
            x,
            cy,
            title_room,
            &fs.mount_point,
            ui_font(Weight::SemiBold, 13.5),
            p.foreground,
        );
        let title_rect = Rect::from_min_max(
            Pos2::new(x, rect.top() + 4.0),
            Pos2::new((x + title_w).min(right_content_edge).max(x), rect.bottom() - 4.0),
        );
        let title_resp = ui.interact(title_rect, slot.id.with(("mnt_tip", &fs.id)), Sense::hover());
        let mount_tip = if fs.source.is_empty() {
            format!("{} ({})", fs.mount_point, fs.fstype)
        } else {
            format!("{} ({})\n{}", fs.mount_point, fs.fstype, fs.source)
        };
        text_tooltip(title_resp, p, &mount_tip, ui_mono(11.0));
        let type_x = x + title_w + 8.0;
        let type_rect = Rect::from_min_max(
            Pos2::new(type_x, rect.top() + 6.0),
            Pos2::new((type_x + type_w).min(right_content_edge), rect.bottom() - 6.0),
        );
        let after_badge_x = if type_rect.width() >= 20.0 {
            let place = egui::UiBuilder::new().max_rect(type_rect).layout(egui::Layout::left_to_right(egui::Align::Center));
            let ui = &mut ui.new_child(place);
            let r = badge(ui, p, Tone::Neutral, &fs_type_label);
            r.rect.right() + 8.0
        } else {
            type_x
        };

        let subtitle = fs_header_subtitle(fs);
        if !subtitle.is_empty() {
            let max_sub = (right_content_edge - after_badge_x).max(0.0);
            if max_sub >= 24.0 {
                paint_truncated_text(
                    ui.painter(),
                    after_badge_x,
                    cy,
                    max_sub,
                    &subtitle,
                    ui_mono(11.0),
                    p.foreground_muted,
                );
            }
        }

        let badge_rect = Rect::from_min_max(
            Pos2::new(health_left.max(after_badge_x).min(health_right), rect.top() + 6.0),
            Pos2::new(health_right, rect.bottom() - 6.0),
        );
        {
            let place = egui::UiBuilder::new().max_rect(badge_rect).layout(egui::Layout::right_to_left(egui::Align::Center));
            let ui = &mut ui.new_child(place);
            let resp = badge(ui, p, health_tone(fs.health.level), &fs.health.label);
            tooltip(resp, p, &fs.health.reason, None);
        }

        hairline(ui, p);

        match &fs.detail {
            FsDetail::Btrfs(b) => show_btrfs_body(ui, p, &fs.id, b, page),
            FsDetail::Ext4(e) => show_ext4_body(ui, p, fs.space.as_ref(), e, fs.device_rate.as_ref()),
            FsDetail::Xfs(x) => show_xfs_body(ui, p, fs.space.as_ref(), x, fs.device_rate.as_ref()),
            FsDetail::Zfs(z) => show_zfs_body(ui, p, fs.space.as_ref(), z),
            FsDetail::F2fs(f) => show_f2fs_body(ui, p, fs.space.as_ref(), f, fs.device_rate.as_ref()),
            FsDetail::Bcachefs(b) => show_bcachefs_body(ui, p, fs.space.as_ref(), b),
            FsDetail::Nfs(n) => show_nfs_body(ui, p, n),
            FsDetail::Generic => {}
        }
    });
}

fn fs_header_subtitle(fs: &MountedFs) -> String {
    let mut parts = Vec::new();
    match &fs.detail {
        FsDetail::Btrfs(b) => {
            if !b.label.is_empty() {
                parts.push(b.label.clone());
            }
            if b.devices > 0 {
                parts.push(format!("{}× {}", b.devices, b.device_kind));
            }
            if !fs.extra_mounts.is_empty() {
                parts.push(format!("+{} subvolumes", fs.extra_mounts.len()));
            }
        }
        FsDetail::Zfs(z) => parts.push(z.pool.clone()),
        FsDetail::Nfs(n) => {
            if !n.version.is_empty() {
                parts.push(n.version.clone());
            }
            parts.push(n.server_export.clone());
        }
        _ => {
            parts.push(fs.source.clone());
            if !fs.extra_mounts.is_empty() {
                parts.push(format!("+{} mounts", fs.extra_mounts.len()));
            }
        }
    }
    if fs.read_only {
        parts.push("ro".to_owned());
    }
    parts.join(" · ")
}

fn show_btrfs_body(ui: &mut Ui, p: &Palette, fs_id: &str, b: &BtrfsStats, page: &mut FsPage) {
    let accent = meta_accent(p);

    // 1. Metadata multi-segment bar
    let meta_pct = b.meta_util_pct();
    let meta_tier = if b.nodesize > 0 {
        format!("{} · {}K", b.metadata.profile, b.nodesize / 1024)
    } else {
        b.metadata.profile.clone()
    };
    let meta_right = format!(
        "{} / {}",
        format_memory(b.metadata.used),
        format_memory(b.metadata.total),
    );
    let rsv_pct = b.rsv_pct();
    let meta_sub_left = format!(
        "may {} · pin {} · rsv {rsv_pct}%",
        format_memory(b.metadata.may_use),
        format_memory(b.metadata.pinned),
    );
    let meta_sub_right = if b.metadata.disk_used > 0 {
        let ratio = b.meta_ratio_label().map_or(String::new(), |r| format!(" ({r})"));
        format!("{} raw{ratio}", format_memory(b.metadata.disk_used))
    } else {
        String::new()
    };
    let used_frac = (meta_pct / 100.0).clamp(0.0, 1.0);
    let over_frac = b.meta_overcommit_frac().min(1.0 - used_frac);
    let pin_frac = b.meta_pinned_frac().min((1.0 - used_frac - over_frac).max(0.0));
    paint_segmented_bar_section(
        ui,
        p,
        "Metadata",
        &meta_tier,
        &meta_right,
        meta_pct,
        &[
            (used_frac, bar_color(p, meta_pct)),
            (over_frac, accent),
            (pin_frac, Tone::Warning.fill(p)),
        ],
        &meta_sub_left,
        if rsv_pct < 80 {
            Tone::Danger.color(p)
        } else if rsv_pct < 95 {
            Tone::Warning.color(p)
        } else {
            p.foreground_extra_muted
        },
        &meta_sub_right,
        p.foreground_extra_muted,
    );

    hairline(ui, p);

    // 2. Pool raw allocation bar
    let pool_pct = b.pool_util_pct();
    let pool_tier = format!("{}× {}", b.devices, b.device_kind);
    let pool_right = format!("{} unalloc", format_memory(b.unallocated_bytes));
    let total = b.total_device_bytes as f64;
    let data_frac = if total > 0.0 {
        (b.data.disk_total as f64 / total).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let meta_sys_frac = if total > 0.0 {
        ((b.metadata.disk_total + b.system_disk_total) as f64 / total)
            .clamp(0.0, (1.0 - data_frac) as f64) as f32
    } else {
        0.0
    };
    let pool_sub_left = format!(
        "data {:.0}% ({}) · {} / {}",
        b.data_chunk_util_pct(),
        b.data.profile,
        format_memory(b.allocated_bytes),
        format_memory(b.total_device_bytes),
    );
    let (pool_status, pool_status_color) = if b.device_errors > 0 {
        (format!("ERR {}", b.device_errors), Tone::Danger.color(p))
    } else if b.missing_devices > 0 {
        (format!("{} miss", b.missing_devices), Tone::Danger.color(p))
    } else if !b.exclusive_op.is_empty() && b.exclusive_op != "none" {
        (b.exclusive_op.clone(), Tone::Warning.color(p))
    } else {
        (format!("{}/{} ok", b.devices, b.devices), Tone::Success.color(p))
    };
    paint_segmented_bar_section(
        ui,
        p,
        "Pool",
        &pool_tier,
        &pool_right,
        pool_pct,
        &[(data_frac, bar_color(p, pool_pct)), (meta_sys_frac, accent)],
        &pool_sub_left,
        p.foreground_extra_muted,
        &pool_status,
        pool_status_color,
    );

    hairline(ui, p);

    // 3. Commit latency sparkline + Trim queue strip
    let shown_ms = if b.commits.cur_ms > 0 { b.commits.cur_ms } else { b.commits.last_ms };
    let headline = format!(
        "{}{}",
        if b.commits.cur_ms > 0 { "STALL " } else { "" },
        format_duration_ms(shown_ms),
    );
    let rate_str = b
        .commits
        .rate_per_min
        .map(|r| format!("{r:.1}/min"))
        .unwrap_or_default();
    let stats_right = format!(
        "avg {} · max {} · trim {} ({})",
        format_duration_ms(b.commits.avg_ms()),
        format_duration_ms(b.commits.max_ms),
        format_memory(b.discard.bytes),
        format_compact_count(b.discard.extents),
    );
    paint_sparkline_section(
        ui,
        p,
        "Tx",
        &headline,
        shown_ms,
        &rate_str,
        &stats_right,
        &b.commits.history,
    );

    // 4. Collapsible internals drawer (pool devices, generation, size classes, features)
    hairline(ui, p);
    let open = page.internals_open.contains(fs_id);
    let (rect, slot) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(30.0)), Sense::click());
    let slot = slot.on_hover_cursor(egui::CursorIcon::PointingHand);
    crate::pane::zone(rect);
    if slot.hovered() {
        let bottom = card_bottom_radius(p, open);
        ui.painter().rect_filled(
            rect,
            CornerRadius { nw: 0, ne: 0, sw: bottom, se: bottom },
            hover_fill(p),
        );
    }
    paint_focus_ring(ui, p, rect, &slot);
    slot.widget_info(|| WidgetInfo::selected(Role::DisclosureTriangle, true, open, "Btrfs details"));
    if slot.clicked() {
        if !page.internals_open.remove(fs_id) {
            page.internals_open.insert(fs_id.to_owned());
        }
        page.bump();
    }
    let cy = rect.center().y;
    let gen_rate = b
        .gen_rate_per_min
        .map(|r| format!(" (+{r:.0}/min)"))
        .unwrap_or_default();
    let summary = format!(
        "generation {}{gen_rate} · {} · read policy {} · trim saved {}",
        b.generation,
        if b.checksum.is_empty() { "crc32c" } else { &b.checksum },
        if b.read_policy.is_empty() { "pid" } else { &b.read_policy },
        format_memory(b.discard.saved_bytes),
    );
    paint_truncated_text(
        ui.painter(),
        rect.left() + 16.0,
        cy,
        (rect.width() - 52.0).max(0.0),
        &summary,
        ui_mono(11.0),
        p.foreground_muted,
    );
    let chev = if open { Icon::ChevronDown } else { Icon::ChevronRight };
    paint_icon(ui, chev, Pos2::new(rect.right() - 20.0, cy), 14.0, p.foreground_muted);

    if open {
        let sc = b.data_size_classes;
        let has_size_classes = sc.small + sc.medium + sc.large > 0;
        let has_features = !b.features.is_empty();
        let has_devices = !b.device_rates.is_empty();
        hairline(ui, p);
        if has_devices {
            show_device_rows(ui, p, &b.device_rates);
            if has_size_classes || has_features {
                hairline(ui, p);
            }
        }
        if has_size_classes {
            let text = format!(
                "data block groups   S {} · M {} · L {}",
                sc.small, sc.medium, sc.large
            );
            paint_detail_line(ui, p, &text);
        }
        if has_features {
            let feats: Vec<&str> = b.features.iter().map(|f| compact_btrfs_feature(f)).collect();
            paint_detail_line(ui, p, &format!("features: {}", feats.join(" · ")));
        }
        if !has_devices && !has_size_classes && !has_features {
            paint_detail_line(ui, p, "No additional Btrfs internals available.");
        }
    }
}

fn show_ext4_body(
    ui: &mut Ui,
    p: &Palette,
    space: Option<&FsSpace>,
    e: &Ext4Stats,
    dev: Option<&DeviceRate>,
) {
    if let Some(space) = space {
        paint_space_and_inodes(ui, p, space);
        hairline(ui, p);
    }
    let writes = format!(
        "{} / {}",
        format_memory(e.session_write_bytes),
        format_memory(e.lifetime_write_bytes),
    );
    let ext_hit = e
        .extent_hit_pct()
        .map_or_else(|| "n/a".to_owned(), |v| format!("{v:.1}%"));
    let delalloc = format_compact_count(e.delayed_alloc_blocks);
    let err_str = if e.errors_count > 0 || e.warning_count > 0 {
        format!("{} err · {} warn", e.errors_count, e.warning_count)
    } else {
        "0 errors".to_owned()
    };
    let err_color = if e.errors_count > 0 {
        Tone::Danger.color(p)
    } else if e.warning_count > 0 {
        Tone::Warning.color(p)
    } else {
        Tone::Success.color(p)
    };
    paint_kpi_strip(
        ui,
        p,
        &[
            KpiCell {
                label: "Written since mount / ever",
                value: &writes,
                color: p.foreground,
                tip: None,
            },
            KpiCell {
                label: "Extent cache hit",
                value: &ext_hit,
                color: p.foreground,
                tip: None,
            },
            KpiCell {
                label: "Delayed blocks",
                value: &delalloc,
                color: p.foreground,
                tip: None,
            },
            KpiCell {
                label: "Health",
                value: &err_str,
                color: err_color,
                tip: (!e.last_error_msg.is_empty()).then_some(e.last_error_msg.as_str()),
            },
        ],
    );
    if let Some(j) = &e.jbd2 {
        hairline(ui, p);
        let headline = format_duration_ms(j.avg_commit_ms);
        let rate = j.rate_per_min.map(|r| format!("{r:.1}/min")).unwrap_or_default();
        let right = format!(
            "max {} · {} handles, {} blocks per transaction",
            format_duration_ms(j.max_commit_ms),
            j.handles_per_tx,
            j.blocks_per_tx,
        );
        paint_sparkline_section(ui, p, "JBD2", &headline, j.avg_commit_ms, &rate, &right, &j.history);
    }
    if let Some(dev) = dev {
        hairline(ui, p);
        show_device_rows(ui, p, std::slice::from_ref(dev));
    }
}

fn show_xfs_body(
    ui: &mut Ui,
    p: &Palette,
    space: Option<&FsSpace>,
    x: &XfsStats,
    dev: Option<&DeviceRate>,
) {
    if let Some(space) = space {
        paint_space_and_inodes(ui, p, space);
        hairline(ui, p);
    }
    let ihit = x
        .inode_hit_pct()
        .map_or_else(|| "n/a".to_owned(), |v| format!("{v:.1}%"));
    let log_w = format!(
        "{} ({})",
        format_compact_count(x.log_writes),
        format_compact_count(x.log_blocks),
    );
    let log_f = format!(
        "{} / {} sleep",
        format_compact_count(x.log_force),
        format_compact_count(x.log_force_sleep),
    );
    let dirs = format_compact_count(x.dir_lookups);
    paint_kpi_strip(
        ui,
        p,
        &[
            KpiCell { label: "Inode cache hit", value: &ihit, color: p.foreground, tip: None },
            KpiCell { label: "Log writes (blocks)", value: &log_w, color: p.foreground, tip: None },
            KpiCell { label: "Log force", value: &log_f, color: p.foreground, tip: None },
            KpiCell { label: "Dir lookups", value: &dirs, color: p.foreground, tip: None },
        ],
    );
    if !x.log_head_lsn.is_empty() || !x.log_tail_lsn.is_empty() {
        hairline(ui, p);
        paint_detail_line(
            ui,
            p,
            &format!("log head {} · tail {}", x.log_head_lsn, x.log_tail_lsn),
        );
    }
    if let Some(dev) = dev {
        hairline(ui, p);
        show_device_rows(ui, p, std::slice::from_ref(dev));
    }
}

fn show_zfs_body(ui: &mut Ui, p: &Palette, space: Option<&FsSpace>, z: &ZfsStats) {
    if let Some(space) = space {
        paint_space_and_inodes(ui, p, space);
        hairline(ui, p);
    }
    let arc_pct = if z.arc_c_max > 0 {
        (z.arc_size as f64 / z.arc_c_max as f64 * 100.0) as f32
    } else {
        0.0
    };
    let arc_right = format!(
        "{} / {}",
        format_memory(z.arc_size),
        format_memory(z.arc_c_max),
    );
    let arc_sub_l = format!(
        "hit {:.1}% · meta {} / {}",
        z.arc_hit_pct,
        format_memory(z.arc_meta_used),
        format_memory(z.arc_meta_limit),
    );
    let arc_sub_r = format!(
        "{} read · {} written · queue {}/{}",
        format_rate(z.read_bps),
        format_rate(z.write_bps),
        z.wait_queue,
        z.run_queue,
    );
    paint_segmented_bar_section(
        ui,
        p,
        "ARC",
        &z.state,
        &arc_right,
        arc_pct,
        &[((arc_pct / 100.0).clamp(0.0, 1.0), p.meter())],
        &arc_sub_l,
        p.foreground_extra_muted,
        &arc_sub_r,
        p.foreground_extra_muted,
    );
    if !z.txg_history.is_empty() {
        hairline(ui, p);
        let ms = z.last_txg_ms.unwrap_or(0);
        paint_sparkline_section(
            ui,
            p,
            "TXG",
            &format_duration_ms(ms),
            ms,
            "",
            &format!("pool {}", z.pool),
            &z.txg_history,
        );
    }
}

fn show_f2fs_body(
    ui: &mut Ui,
    p: &Palette,
    space: Option<&FsSpace>,
    f: &F2fsStats,
    dev: Option<&DeviceRate>,
) {
    if let Some(space) = space {
        paint_space_and_inodes(ui, p, space);
        hairline(ui, p);
    }
    let segs = format!(
        "{} dirty · {} free",
        format_compact_count(f.dirty_segments),
        format_compact_count(f.free_segments),
    );
    let gc = format!(
        "fg {} · bg {}",
        format_compact_count(f.moved_blocks_fg),
        format_compact_count(f.moved_blocks_bg),
    );
    let writes = format_memory(f.lifetime_write_bytes);
    let trim = format!("{}%", f.discard_plist_util);
    paint_kpi_strip(
        ui,
        p,
        &[
            KpiCell { label: "Segments", value: &segs, color: p.foreground, tip: None },
            KpiCell { label: "Blocks moved by GC", value: &gc, color: p.foreground, tip: None },
            KpiCell { label: "Lifetime writes", value: &writes, color: p.foreground, tip: None },
            KpiCell { label: "Discard use", value: &trim, color: p.foreground, tip: None },
        ],
    );
    if let Some(dev) = dev {
        hairline(ui, p);
        show_device_rows(ui, p, std::slice::from_ref(dev));
    }
}

fn show_bcachefs_body(ui: &mut Ui, p: &Palette, space: Option<&FsSpace>, b: &BcachefsStats) {
    if let Some(space) = space {
        paint_space_and_inodes(ui, p, space);
        hairline(ui, p);
    }
    let btree = format_memory(b.btree_cache_bytes);
    let dirty = format_memory(b.dirty_data_bytes);
    let devs = plural(b.devices, "device");
    paint_kpi_strip(
        ui,
        p,
        &[
            KpiCell { label: "Btree cache", value: &btree, color: p.foreground, tip: None },
            KpiCell { label: "Dirty data", value: &dirty, color: p.foreground, tip: None },
            KpiCell { label: "Pool", value: &devs, color: p.foreground, tip: None },
        ],
    );
}

/// The mean time of the calls that were made, short enough for its column.
fn nfs_latency(n: &NfsStats) -> String {
    let times = [("R", n.avg_read_rtt_ms), ("W", n.avg_write_rtt_ms), ("C", n.avg_commit_rtt_ms)];
    let known: Vec<_> = times
        .into_iter()
        .filter_map(|(call, ms)| ms.map(|ms| format!("{call} {ms:.*}", usize::from(ms < 10.0))))
        .collect();
    if known.is_empty() { "-".to_owned() } else { format!("{} ms", known.join(" · ")) }
}

fn show_nfs_body(ui: &mut Ui, p: &Palette, n: &NfsStats) {
    let rw = format!("{} / {}", format_rate(n.read_bps), format_rate(n.write_bps));
    let ops = format!("{:.1} ops/s", n.ops_per_sec);
    let rtt = nfs_latency(n);
    let errs = format!("{} retries · {} timeouts", n.retransmits, n.timeouts);
    let err_color = if n.timeouts > 0 {
        Tone::Danger.color(p)
    } else if n.retransmits > 0 {
        Tone::Warning.color(p)
    } else {
        p.foreground_muted
    };
    paint_kpi_strip(
        ui,
        p,
        &[
            KpiCell { label: "Read / written", value: &rw, color: p.foreground, tip: None },
            KpiCell { label: "RPC rate", value: &ops, color: p.foreground, tip: None },
            KpiCell {
                label: "Average latency",
                value: &rtt,
                color: p.foreground,
                tip: Some("Of the read (R), write (W) and commit (C) calls"),
            },
            KpiCell { label: "RPC health", value: &errs, color: err_color, tip: None },
        ],
    );
    if n.rsize > 0 || n.wsize > 0 {
        hairline(ui, p);
        paint_detail_line(
            ui,
            p,
            &format!(
                "rsize {} · wsize {} · errors {}",
                format_memory(n.rsize),
                format_memory(n.wsize),
                format_compact_count(n.errors),
            ),
        );
    }
}

fn show_compact_fs_card(ui: &mut Ui, p: &Palette, title: &str, mounts: &[&MountedFs]) {
    list_card(ui, p, |ui| {
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(32.0)), Sense::hover());
        paint_truncated_text(
            ui.painter(),
            rect.left() + 16.0,
            rect.center().y,
            rect.width() - 32.0,
            title,
            ui_font(Weight::Medium, 12.0),
            p.foreground_muted,
        );
        for fs in mounts {
            hairline(ui, p);
            let (rect, slot) = ui.allocate_exact_size(
                Vec2::new(ui.available_width(), ui_row(34.0)),
                Sense::hover(),
            );
            if !ui.is_rect_visible(rect) {
                continue;
            }
            if ui.rect_contains_pointer(rect) {
                ui.painter().rect_filled(rect, CornerRadius::ZERO, hover_fill(p));
            }
            let cy = rect.center().y;
            let left = rect.left() + 16.0;
            let right = rect.right() - 16.0;

            let mut content_right = right;
            if let Some(space) = fs.space {
                let pct = space.used_pct();
                let fig = format!(
                    "{} / {} ({:.0}%)",
                    format_memory(space.used_bytes),
                    format_memory(space.total_bytes),
                    pct,
                );
                let fig_rect = paint_cached_text(
                    ui.painter(),
                    Pos2::new(right, cy),
                    Align2::RIGHT_CENTER,
                    fig,
                    ui_mono(11.0),
                    p.foreground_muted,
                );
                content_right = fig_rect.left() - 10.0;
                if rect.width() >= ui_row(480.0) {
                    let bar_w = ui_px(72.0);
                    let bar_left = (content_right - bar_w).min(right - ui_px(220.0));
                    if bar_left > left + ui_px(140.0) {
                        let bar = Rect::from_min_size(
                            Pos2::new(bar_left, (cy - 2.0).round_to_pixels(ui.pixels_per_point())),
                            Vec2::new(bar_w, 4.0),
                        );
                        paint_meter(ui, p, bar, pct / 100.0, bar_color(p, pct));
                        content_right = bar_left - 12.0;
                    }
                }
                let mut tip = format!(
                    "{} ({})\n{} free",
                    fs.mount_point,
                    fs.fstype,
                    format_memory(space.avail_bytes),
                );
                if !fs.source.is_empty() && fs.source != fs.fstype {
                    tip.push_str(&format!("\nSource: {}", fs.source));
                }
                if let Some(ipct) = space.inode_pct() {
                    tip.push_str(&format!(
                        "\n{} of {} inodes used ({ipct:.0}%)",
                        format_compact_count(space.used_inodes),
                        format_compact_count(space.total_inodes),
                    ));
                }
                text_tooltip(slot, p, &tip, ui_font(Weight::Regular, 11.5));
            } else {
                let tip = if fs.source.is_empty() || fs.source == fs.fstype {
                    format!("{} ({})", fs.mount_point, fs.fstype)
                } else {
                    format!("{} ({})\nSource: {}", fs.mount_point, fs.fstype, fs.source)
                };
                text_tooltip(slot, p, &tip, ui_font(Weight::Regular, 11.5));
            }

            let name_max = (content_right - left).clamp(0.0, ui_px(200.0));
            let name_w = paint_truncated_text(
                ui.painter(),
                left,
                cy,
                name_max,
                &fs.mount_point,
                ui_font(Weight::Medium, 12.5),
                p.foreground,
            );
            // Many kernel filesystems share a name and type.
            let info = if fs.source == fs.fstype {
                fs.fstype.clone()
            } else {
                format!("{} · {}", fs.fstype, fs.source)
            };
            let info_x = left + name_w + 8.0;
            let info_room = (content_right - info_x).max(0.0);
            if info_room >= 28.0 {
                paint_truncated_text(
                    ui.painter(),
                    info_x,
                    cy,
                    info_room,
                    &info,
                    ui_mono(11.0),
                    p.foreground_extra_muted,
                );
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Git Worktrees card with Workspace / Agent / Subagent linking
// ---------------------------------------------------------------------------

fn paint_filter_pill(ui: &Ui, p: &Palette, rect: Rect, active: bool, hovered: bool) {
    let (fill, border) = if active {
        (p.accent_tint(0.18), p.accent_tint(0.55))
    } else {
        (if hovered { hover_fill(p) } else { neutral_fill(p) }, p.border)
    };
    ui.painter().rect(rect, pill_radius(p, 4), fill, Stroke::new(1.0, border), egui::StrokeKind::Inside);
}

#[expect(clippy::too_many_arguments)]
fn show_worktrees_card(
    ui: &mut Ui,
    p: &Palette,
    fs_rev: u64,
    wt: &WorktreeSummary,
    page: &mut FsPage,
    query: &str,
    pruning: bool,
    gc_repo: Option<&str>,
    now_secs: i64,
    anim_time: f64,
    want_prune: &mut bool,
    want_gc: &mut Option<(String, String)>,
) -> Option<Action> {
    let mut action = None;
    list_card(ui, p, |ui| {
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(38.0)), Sense::hover());
        let row = egui::UiBuilder::new()
            .max_rect(rect.shrink2(Vec2::new(16.0, 0.0)))
            .layout(Layout::right_to_left(Align::Center));
        let mut end = ui.new_child(row);
        if pruning {
            TextButton::new(ButtonKind::Secondary, "Pruning").busy().enabled(false).show(&mut end, p);
            ui.ctx().request_repaint();
        } else if wt.prunable > 0 && page.prune_armed {
            if let Some(prune) = confirm_removal(&mut end, p, "Prune") {
                *want_prune = prune;
                page.prune_armed = false;
                page.bump();
            }
        } else if wt.prunable > 0 {
            let label = format!("Prune {} missing", wt.prunable);
            let button = TextButton::new(ButtonKind::Secondary, &label).show(&mut end, p);
            let tip = "Remove what Git still notes about worktrees whose folder is gone";
            if tooltip(button, p, tip, None).clicked() {
                page.prune_armed = true;
                page.bump();
            }
        }
        let cy = rect.center().y;
        let x = rect.left() + 16.0;
        let title_room = (end.min_rect().left() - 12.0 - x).clamp(0.0, ui_px(200.0));
        let title_w = paint_truncated_text(
            ui.painter(),
            x,
            cy,
            title_room,
            "Git worktrees",
            ui_font(Weight::SemiBold, 13.0),
            p.foreground,
        );
        let sub_x = x + title_w + 8.0;
        paint_truncated_text(
            ui.painter(),
            sub_x,
            cy,
            (end.min_rect().left() - 12.0 - sub_x).max(0.0),
            &match wt.linked {
                0 => plural(wt.repos_count, "repository"),
                linked => format!("{} · {linked} linked to agents", plural(wt.repos_count, "repository")),
            },
            ui_font(Weight::Regular, 12.0),
            p.foreground_muted,
        );

        hairline(ui, p);

        let live_s = wt.live.to_string();
        let ghost_s = wt.ghost.to_string();
        let files_s = format_compact_count(wt.tracked_files);
        let loose_s = format_compact_count(wt.loose_objects);
        paint_kpi_strip(
            ui,
            p,
            &[
                KpiCell { label: "Live", value: &live_s, color: p.foreground, tip: None },
                KpiCell {
                    label: "Missing",
                    value: &ghost_s,
                    color: if wt.ghost > 0 { Tone::Warning.color(p) } else { p.foreground_muted },
                    tip: Some("Worktrees that Git still lists though their folder is gone"),
                },
                KpiCell {
                    label: "Tracked files",
                    value: &files_s,
                    color: if wt.tracked_files >= 250_000 { Tone::Warning.color(p) } else { p.foreground },
                    tip: Some("Files in the Git index of every worktree"),
                },
                KpiCell {
                    label: "Loose objects",
                    value: &loose_s,
                    color: if wt.loose_objects >= 100_000 {
                        Tone::Danger.color(p)
                    } else if wt.loose_objects >= 25_000 {
                        Tone::Warning.color(p)
                    } else {
                        p.foreground
                    },
                    tip: Some("Git objects that are not packed yet, estimated from a sample"),
                },
            ],
        );

        // Secondary Git internals strip
        let left_meta = [
            (wt.active_24h, "used in the last day"),
            (wt.stale_7d, "unused for a week"),
            (wt.detached, "without a branch"),
            (wt.locked, "locked"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, what)| format!("{count} {what}"))
        .collect::<Vec<_>>()
        .join(" · ");
        let packs = match wt.pack_count {
            0 => "no packs".to_owned(),
            count => format!("{}, {}", plural(count, "pack"), format_memory(wt.pack_bytes)),
        };
        let right_meta = format!("Index {} · {packs}", format_memory(wt.index_bytes));
        paint_split_detail_line(
            ui,
            &left_meta,
            if wt.stale_7d >= 20 { Tone::Warning.color(p) } else { p.foreground_extra_muted },
            &right_meta,
            p.foreground_extra_muted,
        );

        // Stacked proportional origin bar + clickable origin filter pills
        if wt.live > 0 && !wt.origins.is_empty() {
            let (rect, slot) = ui.allocate_exact_size(
                Vec2::new(ui.available_width(), ui_row(40.0)),
                Sense::hover(),
            );
            let bar_x = rect.left() + 16.0;
            let bar_w = (rect.width() - 32.0).max(1.0);
            let bar_rect =
                Rect::from_min_size(Pos2::new(bar_x, rect.top() + 5.0), Vec2::new(bar_w, 7.0));
            ui.painter()
                .rect_filled(bar_rect, pill_radius(p, 3), neutral_fill(p));
            let mut cur_x = bar_x;
            for (i, (name, count)) in wt.origins.iter().enumerate() {
                let frac = *count as f32 / wt.live as f32;
                let seg_w = if i + 1 == wt.origins.len() {
                    (bar_rect.right() - cur_x).max(0.0)
                } else {
                    (bar_w * frac).max(4.0).min(bar_rect.right() - cur_x)
                };
                let seg = Rect::from_min_size(
                    Pos2::new(cur_x, bar_rect.top()),
                    Vec2::new((seg_w - 1.5).max(2.0), 7.0),
                );
                let active = page.origin_filter.as_deref() == Some(name.as_str());
                let dimmed = page.origin_filter.is_some() && !active;
                let sresp = ui
                    // The names below do the same and take the keyboard focus.
                    .interact(seg, slot.id.with(("seg", name)), Sense::CLICK)
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                let col = origin_color(p, name).gamma_multiply(if dimmed { 0.3 } else { 1.0 });
                ui.painter().rect_filled(seg, pill_radius(p, 2), col);
                if sresp.clicked() {
                    page.origin_filter = if active { None } else { Some(name.clone()) };
                    page.repos_open = true;
                    page.bump();
                }
                let tip = format!("{}: {}\nClick to filter", origin_title(name), plural(*count, "worktree"));
                tooltip(sresp, p, &tip, None);
                cur_x += seg_w;
            }
            let mut lx = bar_x;
            let ly = bar_rect.bottom() + ui_row(15.0);
            let pill_font = ui_font(Weight::Medium, 10.5);
            for (name, count) in &wt.origins {
                let label = format!("{} {count}", origin_title(name));
                let color = origin_color(p, name);
                let active = page.origin_filter.as_deref() == Some(name.as_str());
                let text_col = if active { p.foreground } else { p.foreground_muted };
                let g = cached_no_wrap_galley(ui.painter(), &label, pill_font.clone(), Color32::PLACEHOLDER);
                let pw = (g.size().x + 20.0).ceil();
                if lx + pw > rect.right() - 16.0 {
                    break;
                }
                let pill_h = ui_row(18.0);
                let prect = Rect::from_min_size(
                    Pos2::new(lx, (ly - pill_h * 0.5).round_to_pixels(ui.pixels_per_point())),
                    Vec2::new(pw, pill_h),
                );
                let resp = ui
                    .interact(prect, slot.id.with(("orig_pill", name)), Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                let fill = if active {
                    color.gamma_multiply(0.22)
                } else if resp.hovered() {
                    hover_fill(p)
                } else {
                    Color32::TRANSPARENT
                };
                if fill != Color32::TRANSPARENT || active {
                    ui.painter().rect(
                        prect,
                        pill_radius(p, 4),
                        fill,
                        Stroke::new(
                            1.0,
                            if active { color.gamma_multiply(0.65) } else { p.border },
                        ),
                        egui::StrokeKind::Inside,
                    );
                }
                ui.painter()
                    .circle_filled(Pos2::new(prect.left() + 7.0, prect.center().y), 3.0, color);
                ui.painter().galley(
                    Pos2::new(prect.left() + 14.0, row_galley_top(ui.painter(), prect.center().y, &g)),
                    g,
                    text_col,
                );
                paint_focus_ring(ui, p, prect, &resp);
                resp.widget_info(|| WidgetInfo::selected(Role::Button, true, active, &label));
                if resp.clicked() {
                    page.origin_filter = if active { None } else { Some(name.clone()) };
                    page.repos_open = true;
                    page.bump();
                }
                lx += pw + 6.0;
            }
        }

        // Expandable Repos list with quick slice chips (All / Stale / Ghost / Linked)
        if !wt.repos.is_empty() {
            hairline(ui, p);
            let has_active_filter =
                !query.is_empty() || page.origin_filter.is_some() || page.wt_slice != WorktreeSlice::All;
            let open = page.repos_open || has_active_filter;
            let (rect, slot) = ui.allocate_exact_size(
                Vec2::new(ui.available_width(), ui_row(32.0)),
                Sense::click(),
            );
            let slot = slot.on_hover_cursor(egui::CursorIcon::PointingHand);
            let cy = rect.center().y;
            let pill_h = ui_row(18.0);
            let sort_font = ui_font(Weight::Medium, 10.5);
            let sort_w = cached_no_wrap_galley(ui.painter(), page.sort_by.label(), sort_font.clone(), p.foreground_muted)
                .size()
                .x
                .ceil()
                + 12.0;
            let sort_rect = Rect::from_min_max(
                Pos2::new(rect.right() - 36.0 - sort_w, (cy - pill_h * 0.5).round_to_pixels(ui.pixels_per_point())),
                Pos2::new(rect.right() - 36.0, (cy + pill_h * 0.5).round_to_pixels(ui.pixels_per_point())),
            );
            let sort_resp = open.then(|| {
                ui.interact(sort_rect, slot.id.with("wt_sort"), Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
            });
            let sort_clicked = sort_resp.as_ref().is_some_and(|r| r.clicked());

            let hover_bg = ui.painter().add(egui::Shape::Noop);
            let title_x = rect.left() + 16.0;
            let title_limit = if open {
                (sort_rect.left() - 12.0 - title_x).max(0.0)
            } else {
                (rect.right() - 36.0 - title_x).max(0.0)
            };
            let mut title_w = paint_truncated_text(
                ui.painter(),
                title_x,
                cy,
                title_limit.min(ui_px(160.0)),
                "Repositories",
                ui_font(Weight::Medium, 12.0),
                p.foreground_muted,
            );
            title_w += 6.0;
            let count_room = (title_limit - title_w).clamp(0.0, ui_px(60.0));
            if count_room >= 8.0 {
                title_w += paint_truncated_text(
                    ui.painter(),
                    title_x + title_w,
                    cy,
                    count_room,
                    &wt.repos_count.to_string(),
                    ui_font(Weight::Regular, 12.0),
                    p.foreground_extra_muted,
                );
            }
            slot.widget_info(|| WidgetInfo::selected(Role::DisclosureTriangle, true, open, "Repositories"));
            paint_focus_ring(ui, p, rect, &slot);

            let mut slice_hovered = false;
            let mut slice_clicked = false;
            if open && rect.width() >= ui_row(480.0) {
                let mut sx = rect.left() + 16.0 + title_w + 12.0;
                let max_sx = sort_rect.left() - 10.0;
                let slice_font = ui_font(Weight::Medium, 10.5);
                for slice in WorktreeSlice::ALL {
                    let g = cached_no_wrap_galley(
                        ui.painter(),
                        slice.label(),
                        slice_font.clone(),
                        Color32::PLACEHOLDER,
                    );
                    let sw = (g.size().x + 12.0).ceil();
                    if sx + sw > max_sx {
                        break;
                    }
                    let srect = Rect::from_min_size(
                        Pos2::new(sx, (cy - pill_h * 0.5).round_to_pixels(ui.pixels_per_point())),
                        Vec2::new(sw, pill_h),
                    );
                    let resp = ui
                        .interact(srect, slot.id.with(("slice", slice.label())), Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    let active = page.wt_slice == slice;
                    slice_hovered |= resp.hovered();
                    if resp.clicked() {
                        page.wt_slice = slice;
                        page.bump();
                        slice_clicked = true;
                    }
                    paint_filter_pill(ui, p, srect, active, resp.hovered());
                    ui.painter().galley(
                        Pos2::new(
                            (srect.center().x - g.size().x * 0.5).round_to_pixels(ui.pixels_per_point()),
                            row_galley_top(ui.painter(), srect.center().y, &g),
                        ),
                        g,
                        if active { p.foreground } else { p.foreground_muted },
                    );
                    paint_focus_ring(ui, p, srect, &resp);
                    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, active, slice.label()));
                    sx += sw + 4.0;
                }
            }

            if slot.hovered() && !sort_resp.as_ref().is_some_and(|r| r.hovered()) && !slice_hovered {
                let bottom = card_bottom_radius(p, open);
                ui.painter().set(
                    hover_bg,
                    egui::Shape::rect_filled(
                        rect,
                        CornerRadius { nw: 0, ne: 0, sw: bottom, se: bottom },
                        hover_fill(p),
                    ),
                );
            }
            if sort_clicked {
                page.sort_by = page.sort_by.next();
                page.bump();
            } else if !slice_clicked && slot.clicked() {
                page.repos_open = !page.repos_open;
                page.bump();
            }
            if let Some(sr) = sort_resp {
                paint_filter_pill(ui, p, sort_rect, false, sr.hovered());
                paint_cached_text(
                    ui.painter(),
                    sort_rect.center(),
                    Align2::CENTER_CENTER,
                    page.sort_by.label(),
                    sort_font,
                    p.foreground_muted,
                );
                name_button(ui, p, &sr, &format!("Sort {}", page.sort_by.label()));
                tooltip(sr, p, "Change the order", None);
            }
            let chev = if open { Icon::ChevronDown } else { Icon::ChevronRight };
            paint_icon(ui, chev, Pos2::new(rect.right() - 20.0, cy), 14.0, p.foreground_muted);

            if open {
                page.ensure_worktree_view(fs_rev, wt, query, now_secs);
                let total_repos = page.cached_worktrees.repos.len();
                if total_repos == 0 {
                    hairline(ui, p);
                    paint_detail_line(ui, p, "No matching worktrees");
                }
                let mut toggle_repo: Option<String> = None;
                let shown_repos = total_repos.min(MAX_VISIBLE_REPOS);
                for slot_idx in 0..shown_repos {
                    let (repo_idx, matching_count) = {
                        let (ri, m) = &page.cached_worktrees.repos[slot_idx];
                        (*ri, m.len())
                    };
                    let repo = &wt.repos[repo_idx];
                    hairline(ui, p);
                    let repo_open = page.expanded_repos.contains(&repo.path) || has_active_filter;
                    let (rrect, rslot) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), ui_row(30.0)),
                        Sense::click(),
                    );
                    if ui.is_rect_visible(rrect) {
                        let rslot = rslot.on_hover_cursor(egui::CursorIcon::PointingHand);
                        let rcy = rrect.center().y;
                        let mut rx = rrect.right() - 16.0;
                        let mut gc_clicked = false;
                        let mut gc_hovered = false;
                        let row_bg = ui.painter().add(egui::Shape::Noop);
                        // One-click `git gc --auto` pill for repos with heavy loose objects (>= 5k).
                        if repo.loose_objects >= 5_000 {
                            let running_here = gc_repo == Some(repo.path.as_str());
                            let can_gc = gc_repo.is_none();
                            let gc_label = if running_here { "Packing" } else { "Pack" };
                            let gc_font = ui_font(Weight::Medium, 11.0);
                            let gc_w = cached_no_wrap_galley(ui.painter(), gc_label, gc_font.clone(), Color32::PLACEHOLDER)
                                .size()
                                .x
                                .ceil()
                                + if running_here { 26.0 } else { 14.0 };
                            let gc_rect = Rect::from_min_max(
                                Pos2::new(rx - gc_w, (rcy - pill_h * 0.5).round_to_pixels(ui.pixels_per_point())),
                                Pos2::new(rx, (rcy + pill_h * 0.5).round_to_pixels(ui.pixels_per_point())),
                            );
                            let mut gc_resp = ui.interact(
                                gc_rect,
                                rslot.id.with(("gc", &repo.path)),
                                if can_gc { Sense::click() } else { Sense::hover() },
                            );
                            if can_gc {
                                gc_resp = gc_resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                            }
                            gc_hovered = gc_resp.hovered();
                            paint_filter_pill(ui, p, gc_rect, running_here, can_gc && gc_resp.hovered());
                            if running_here {
                                paint_spinner(
                                    ui.painter(),
                                    Pos2::new(gc_rect.left() + 10.0, gc_rect.center().y),
                                    4.0,
                                    p.accent_bright,
                                    anim_time,
                                );
                                ui.ctx().request_repaint();
                                paint_cached_text(
                                    ui.painter(),
                                    Pos2::new(gc_rect.left() + 19.0, gc_rect.center().y),
                                    Align2::LEFT_CENTER,
                                    gc_label,
                                    gc_font,
                                    p.foreground_muted,
                                );
                            } else {
                                paint_cached_text(
                                    ui.painter(),
                                    gc_rect.center(),
                                    Align2::CENTER_CENTER,
                                    gc_label,
                                    gc_font,
                                    if can_gc { p.foreground } else { p.foreground_muted },
                                );
                            }
                            paint_focus_ring(ui, p, gc_rect, &gc_resp);
                            gc_resp.widget_info(|| {
                                WidgetInfo::labeled(Role::Button, can_gc, format!("{gc_label} {}", repo.name))
                            });
                            if gc_resp.clicked() && can_gc {
                                gc_clicked = true;
                                *want_gc = Some((repo.name.clone(), repo.path.clone()));
                            }
                            let tip = if running_here {
                                "Packing loose objects with git gc --auto"
                            } else if can_gc {
                                "Pack the loose objects with git gc --auto"
                            } else {
                                "Another repository is currently packing"
                            };
                            tooltip(gc_resp, p, tip, None);
                            rx -= gc_w + 8.0;
                        }
                        if rslot.hovered() && !gc_hovered {
                            ui.painter().set(row_bg, egui::Shape::rect_filled(rrect, CornerRadius::ZERO, hover_fill(p)));
                        }
                        paint_focus_ring(ui, p, rrect, &rslot);
                        rslot.widget_info(|| WidgetInfo::selected(Role::DisclosureTriangle, true, repo_open, &repo.name));
                        if rslot.clicked() && !gc_clicked {
                            toggle_repo = Some(repo.path.clone());
                        }
                        let rchev = if repo_open { Icon::ChevronDown } else { Icon::ChevronRight };
                        paint_icon(ui, rchev, Pos2::new(rrect.left() + 20.0, rcy), 13.0, p.foreground_muted);
                        let loose_color = match repo.loose_objects {
                            10_000.. => Tone::Danger.color(p),
                            1_000.. => Tone::Warning.color(p),
                            _ => p.foreground_muted,
                        };
                        let figures = [
                            (repo.tracked_files, if repo.tracked_files == 1 { "file" } else { "files" }, p.foreground_muted),
                            (if repo.loose_objects >= 1_000 { repo.loose_objects } else { 0 }, "loose objects", loose_color),
                            (repo.ghost as u64, "missing", Tone::Warning.color(p)),
                            (repo.live as u64, "live", p.foreground_muted),
                        ];
                        // Narrow rows keep the counts of worktrees and what needs a look.
                        let skipped = usize::from(rrect.width() < ui_row(520.0));
                        for (count, what, color) in figures.into_iter().skip(skipped).filter(|(count, ..)| *count > 0) {
                            let text = format!("{} {what}", format_compact_count(count));
                            let font = ui_font(Weight::Regular, 11.5);
                            let at = Pos2::new(rx, rcy);
                            rx -= paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, &text, font, color).width() + 12.0;
                        }
                        let name_x = rrect.left() + 34.0;
                        let name_font = ui_font(Weight::Medium, 12.5);
                        let room = (rx - name_x).max(0.0);
                        paint_truncated_text(ui.painter(), name_x, rcy, room, &repo.name, name_font, p.foreground);
                    }

                    if repo_open && matching_count > 0 {
                        let matching_indices = &page.cached_worktrees.repos[slot_idx].1;
                        let row_h = ui_row(26.0);
                        if matching_count > MAX_VISIBLE_WORKTREES {
                            egui::ScrollArea::vertical()
                                .id_salt(("wt_repo_rows", &repo.path))
                                .max_height(row_h * 12.0)
                                .show_rows(ui, row_h, matching_count, |ui, range| {
                                    for &wi in &matching_indices[range] {
                                        if let Some(a) = show_worktree_row(ui, p, &repo.worktrees[wi], now_secs, rslot.id) {
                                            action = Some(a);
                                        }
                                    }
                                });
                        } else {
                            for &wi in matching_indices {
                                if let Some(a) = show_worktree_row(ui, p, &repo.worktrees[wi], now_secs, rslot.id) {
                                    action = Some(a);
                                }
                            }
                        }
                    }
                }
                if let Some(path) = toggle_repo {
                    if !page.expanded_repos.remove(&path) {
                        page.expanded_repos.insert(path);
                    }
                    page.bump();
                }
                if total_repos > MAX_VISIBLE_REPOS {
                    hairline(ui, p);
                    paint_detail_line(
                        ui,
                        p,
                        &format!(
                            "+{} (filter to narrow)",
                            plural(total_repos - MAX_VISIBLE_REPOS, "more repository")
                        ),
                    );
                }
            }
        }
    });
    action
}

fn contains_ci(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let nb = needle_lower.as_bytes();
        haystack
            .as_bytes()
            .windows(nb.len())
            .any(|w| w.eq_ignore_ascii_case(nb))
    } else {
        haystack.to_lowercase().contains(needle_lower)
    }
}

fn worktree_matches(w: &WorktreeEntry, query: &str) -> bool {
    contains_ci(&w.name, query)
        || contains_ci(&w.branch, query)
        || contains_ci(&w.path, query)
        || contains_ci(&w.origin, query)
        || w.link
            .as_ref()
            .is_some_and(|l| contains_ci(l.badge_label(), query))
}

fn show_worktree_row(
    ui: &mut Ui,
    p: &Palette,
    wt: &WorktreeEntry,
    now_secs: i64,
    parent_id: egui::Id,
) -> Option<Action> {
    let (rect, slot) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(26.0)), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let id = parent_id.with(&wt.path).with(&wt.name);
    let open_action = wt.link.as_ref().and_then(|link| match link {
        WorktreeLink::Workspace { id, active: true, .. } => Some(Action::OpenWorkspace(id.clone())),
        WorktreeLink::Agent { id, active: true, .. } => Some(Action::Open(id.clone())),
        WorktreeLink::Subagent { parent_agent_id, active: true, .. } => {
            Some(Action::Open(parent_agent_id.clone()))
        }
        _ => None,
    });
    let sense = if open_action.is_some() { Sense::click() } else { Sense::hover() };
    let mut resp = ui.interact(rect, id, sense);
    if open_action.is_some() {
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    let copy_id = id.with("cp");
    let hovered = resp.hovered()
        || resp.has_focus()
        || ui.ctx().memory(|m| m.has_focus(copy_id))
        || ui.rect_contains_pointer(rect);
    if hovered {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, hover_fill(p));
    }
    paint_focus_ring(ui, p, rect, &resp);
    let cy = rect.center().y;
    let mut right = rect.right() - 16.0;
    let mut copy_clicked = false;
    if hovered && !wt.path.is_empty() {
        let copy = copy_icon(ui, id, "Copy worktree path").small();
        if copy.show_at(ui, p, Pos2::new(right - 8.0, cy), copy_id).clicked() {
            write_clipboard_text(ui.ctx(), &wt.path);
            mark_copied(ui, id);
            copy_clicked = true;
        }
        right -= 24.0;
    }

    const STALE_SECS: i64 = 7 * 86_400;
    let is_stale = wt.exists && wt.mtime_secs > 0 && now_secs.saturating_sub(wt.mtime_secs) >= STALE_SECS;
    let is_archived = wt.link.as_ref().is_some_and(|l| !l.is_active());
    let age_text = if wt.exists {
        match relative_time(wt.mtime_secs, now_secs) {
            _ if wt.mtime_secs <= 0 => String::new(),
            age if is_stale => format!("unused for {age}"),
            age => age,
        }
    } else {
        "missing".to_owned()
    };
    let age_color = if !wt.exists || is_stale {
        Tone::Warning.color(p)
    } else {
        p.foreground_extra_muted
    };
    let dot_x = rect.left() + 36.0;
    if !age_text.is_empty() {
        let age_w = paint_cached_text(
            ui.painter(),
            Pos2::new(right, cy),
            Align2::RIGHT_CENTER,
            &age_text,
            ui_font(Weight::Regular, 11.0),
            age_color,
        )
        .width();
        right -= age_w + 10.0;
    }

    if wt.exists && wt.files > 0 && right - (dot_x + 10.0) >= ui_px(130.0) {
        let ftxt = if wt.files == 1 {
            "1 file".to_owned()
        } else {
            format!("{} files", format_compact_count(wt.files))
        };
        let fw = paint_cached_text(
            ui.painter(),
            Pos2::new(right, cy),
            Align2::RIGHT_CENTER,
            &ftxt,
            ui_font(Weight::Regular, 11.0),
            p.foreground_muted,
        )
        .width();
        right -= fw + 10.0;
    }

    if wt.locked {
        let lw = paint_cached_text(
            ui.painter(),
            Pos2::new(right, cy),
            Align2::RIGHT_CENTER,
            "locked",
            ui_font(Weight::Regular, 11.0),
            Tone::Warning.color(p),
        )
        .width();
        right -= lw + 10.0;
    }

    // Linked Workspace / Agent / Subagent pill
    if let Some(link) = &wt.link {
        let pill_text = format!("{} · {}", link.kind_label(), link.badge_label());
        let tone = match link {
            WorktreeLink::Workspace { active: true, .. }
            | WorktreeLink::Agent { active: true, .. } => Tone::Accent,
            WorktreeLink::Subagent { .. } => Tone::Info,
            _ => Tone::Neutral,
        };
        let font = ui_font(Weight::Medium, 10.5);
        let max_pill = ui_px(190.0).min((right - rect.left() - ui_px(180.0)).max(0.0));
        if max_pill >= 48.0 {
            let fill = tone.badge_fill(p);
            let txt_col = p.status_text(tone.color(p), p.surface1.blend(fill));
            let galley = crate::ui::widgets::truncated_galley(
                ui.painter(),
                &pill_text,
                font,
                txt_col,
                max_pill - 10.0,
            );
            let pw = (galley.size().x + 10.0).ceil();
            let pill_h = ui_row(17.0);
            let prect = Rect::from_min_size(
                Pos2::new(right - pw, (cy - pill_h * 0.5).round_to_pixels(ui.pixels_per_point())),
                Vec2::new(pw, pill_h),
            );
            ui.painter().rect_filled(prect, pill_radius(p, 4), fill);
            ui.painter().galley(
                Pos2::new(
                    (prect.center().x - galley.size().x * 0.5).round_to_pixels(ui.pixels_per_point()),
                    row_galley_top(ui.painter(), prect.center().y, &galley),
                ),
                galley,
                txt_col,
            );
            right -= pw + 10.0;
        }
    }

    let dot_col = if wt.exists { origin_color(p, &wt.origin) } else { Tone::Warning.fill(p) };
    ui.painter().circle_filled(Pos2::new(dot_x, cy), 3.0, dot_col);
    let label = if wt.branch.is_empty() { wt.name.as_str() } else { wt.branch.as_str() };
    paint_truncated_text(
        ui.painter(),
        dot_x + 10.0,
        cy,
        (right - (dot_x + 10.0)).max(0.0),
        label,
        ui_font(Weight::Regular, 12.0),
        if wt.exists { p.foreground } else { p.foreground_muted },
    );

    let mut tip_lines = vec![home_relative(Path::new(&wt.path))];
    tip_lines.push(format!("Origin: {} · Branch: {label}", origin_title(&wt.origin)));
    if let Some(link) = &wt.link {
        tip_lines.push(format!("Linked to {} “{}” ({})", link.kind_label(), link.badge_label(), link.reason()));
    }
    if is_stale {
        tip_lines.push("Unused for more than a week".to_owned());
    }
    if is_archived {
        tip_lines.push("Its workspace or agent is archived".to_owned());
    }
    let role = if open_action.is_some() { Role::Button } else { Role::Label };
    resp.widget_info(|| WidgetInfo::labeled(role, ui.is_enabled(), label));
    text_tooltip(resp.union(slot), p, &tip_lines.join("\n"), ui_font(Weight::Regular, 11.5));

    if !copy_clicked && resp.clicked() { open_action } else { None }
}

// ---------------------------------------------------------------------------
// Shared painting primitives for FS cards
// ---------------------------------------------------------------------------

/// One figure of a strip: a small label over its value.
pub(super) struct KpiCell<'a> {
    pub(super) label: &'a str,
    pub(super) value: &'a str,
    pub(super) color: Color32,
    pub(super) tip: Option<&'a str>,
}

pub(super) fn paint_kpi_strip(ui: &mut Ui, p: &Palette, cells: &[KpiCell<'_>]) {
    if cells.is_empty() {
        return;
    }
    let (rect, slot) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(48.0)), Sense::hover());
    let col_w = rect.width() / cells.len() as f32;
    for (i, cell) in cells.iter().enumerate() {
        let left = rect.left() + i as f32 * col_w;
        let crect = Rect::from_min_size(Pos2::new(left, rect.top()), Vec2::new(col_w, rect.height()));
        if i > 0 {
            ui.painter().vline(
                left.round_to_pixels(ui.pixels_per_point()),
                (rect.top() + 8.0)..=(rect.bottom() - 8.0),
                Stroke::new(1.0, p.border),
            );
        }
        let x = crect.left() + 16.0;
        let max = (crect.width() - 28.0).max(0.0);
        let color = if cell.value == "n/a" || cell.value == "-" { p.foreground_muted } else { cell.color };
        paint_truncated_text(
            ui.painter(),
            x,
            crect.top() + ui_row(15.0),
            max,
            cell.label,
            ui_font(Weight::Medium, 11.0),
            p.foreground_muted,
        );
        paint_truncated_text(
            ui.painter(),
            x,
            crect.top() + ui_row(33.0),
            max,
            cell.value,
            ui_mono(12.5),
            color,
        );
        if let Some(tip) = cell.tip {
            let r = ui.interact(crect, slot.id.with(i), Sense::hover());
            text_tooltip(r, p, tip, ui_font(Weight::Regular, 11.5));
        } else if ui.rect_contains_pointer(crect)
            && cached_no_wrap_galley(ui.painter(), cell.value, ui_mono(12.5), color).size().x > max
        {
            let r = ui.interact(crect, slot.id.with(("trunc", i)), Sense::hover());
            text_tooltip(r, p, cell.value, ui_mono(11.5));
        }
    }
}

#[expect(clippy::too_many_arguments)]
fn paint_segmented_bar_section(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    tier: &str,
    right_detail: &str,
    pct: f32,
    segments: &[(f32, Color32)],
    sub_left: &str,
    sub_left_color: Color32,
    sub_right: &str,
    sub_right_color: Color32,
) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(60.0)), Sense::hover());
    let x = rect.left() + 16.0;
    let right = rect.right() - 16.0;
    let y1 = rect.top() + ui_row(15.0);

    let pct_str = format!("{pct:.0}%");
    let pct_w = paint_cached_text(
        ui.painter(),
        Pos2::new(right, y1),
        Align2::RIGHT_CENTER,
        &pct_str,
        ui_mono(12.0),
        figure_color(p, pct),
    )
    .width();
    let detail_rect = paint_cached_text(
        ui.painter(),
        Pos2::new(right - pct_w - 10.0, y1),
        Align2::RIGHT_CENTER,
        right_detail,
        ui_mono(11.5),
        p.foreground_muted,
    );
    let left_limit = detail_rect.left() - 10.0;
    let lw = paint_truncated_text(
        ui.painter(),
        x,
        y1,
        (left_limit - x).clamp(0.0, ui_px(140.0)),
        label,
        ui_font(Weight::SemiBold, 12.0),
        p.foreground,
    );
    if !tier.is_empty() {
        let tier_x = x + lw + 6.0;
        let tier_room = (left_limit - tier_x).clamp(0.0, ui_px(160.0));
        if tier_room >= 20.0 {
            paint_truncated_text(
                ui.painter(),
                tier_x,
                y1,
                tier_room,
                tier,
                ui_mono(11.0),
                p.foreground_extra_muted,
            );
        }
    }

    // Multi-segment progress track
    let bar_y = (rect.top() + ui_row(28.0)).round_to_pixels(ui.pixels_per_point());
    let bar_w = (right - x).max(1.0);
    let track = Rect::from_min_size(Pos2::new(x, bar_y), Vec2::new(bar_w, 6.0));
    let parts = if let &[(share, color)] = segments {
        paint_meter(ui, p, track, share, color);
        &[]
    } else {
        ui.painter().rect_filled(track, pill_radius(p, 3), neutral_fill(p));
        segments
    };
    let ppp = ui.pixels_per_point();
    let mut cx = x;
    for &(frac, color) in parts {
        let f = frac.clamp(0.0, 1.0);
        if f <= 0.0 {
            continue;
        }
        let next_x = (cx + (bar_w * f).max(2.0)).round_to_pixels(ppp).min(track.right());
        let w = next_x - cx;
        if w <= 0.0 {
            break;
        }
        let seg = Rect::from_min_size(Pos2::new(cx, bar_y), Vec2::new(w, 6.0));
        ui.painter().rect_filled(seg, pill_radius(p, 2), color);
        cx = next_x;
    }

    let y3 = rect.top() + ui_row(46.0);
    let rw = if sub_right.is_empty() {
        0.0
    } else {
        paint_cached_text(
            ui.painter(),
            Pos2::new(right, y3),
            Align2::RIGHT_CENTER,
            sub_right,
            ui_mono(11.0),
            sub_right_color,
        )
        .width()
            + 12.0
    };
    paint_truncated_text(
        ui.painter(),
        x,
        y3,
        (right - x - rw).max(0.0),
        sub_left,
        ui_mono(11.0),
        sub_left_color,
    );
}

fn paint_space_and_inodes(ui: &mut Ui, p: &Palette, space: &FsSpace) {
    let pct = space.used_pct();
    let right = format!(
        "{} / {}",
        format_memory(space.used_bytes),
        format_memory(space.total_bytes),
    );
    let sub_l = format!("{} available", format_memory(space.avail_bytes));
    let sub_r = space.inode_pct().map_or_else(String::new, |ipct| {
        format!(
            "inodes {} / {} ({ipct:.0}%)",
            format_compact_count(space.used_inodes),
            format_compact_count(space.total_inodes),
        )
    });
    let sub_r_col = match space.inode_pct() {
        Some(v) if v >= 90.0 => Tone::Danger.color(p),
        Some(v) if v >= 80.0 => Tone::Warning.color(p),
        _ => p.foreground_extra_muted,
    };
    paint_segmented_bar_section(
        ui,
        p,
        "Capacity",
        "",
        &right,
        pct,
        &[((pct / 100.0).clamp(0.0, 1.0), bar_color(p, pct))],
        &sub_l,
        p.foreground_extra_muted,
        &sub_r,
        sub_r_col,
    );
}

#[expect(clippy::too_many_arguments)]
fn paint_sparkline_section(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    headline: &str,
    ms: u64,
    rate: &str,
    right_stats: &str,
    history: &[u64],
) {
    let (rect, slot) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(58.0)), Sense::hover());
    let x = rect.left() + 16.0;
    let right = rect.right() - 16.0;
    let y1 = rect.top() + ui_row(15.0);

    let lw = paint_cached_text(
        ui.painter(),
        Pos2::new(x, y1),
        Align2::LEFT_CENTER,
        label,
        ui_font(Weight::SemiBold, 12.0),
        p.foreground_muted,
    )
    .width();
    let hcolor = if ms >= 500 {
        Tone::Danger.color(p)
    } else if ms >= 150 {
        Tone::Warning.color(p)
    } else {
        p.foreground
    };
    let hw = paint_cached_text(
        ui.painter(),
        Pos2::new(x + lw + 8.0, y1),
        Align2::LEFT_CENTER,
        headline,
        ui_mono(12.0),
        hcolor,
    )
    .width();
    let mut left_end = x + lw + hw + 8.0;
    if !rate.is_empty() {
        let rate_rect = paint_cached_text(
            ui.painter(),
            Pos2::new(x + lw + hw + 16.0, y1),
            Align2::LEFT_CENTER,
            rate,
            ui_mono(11.0),
            p.foreground_muted,
        );
        left_end = rate_rect.right();
    }
    let right_room = (right - left_end - 12.0).max(0.0);
    if right_room >= 24.0 && !right_stats.is_empty() {
        let galley = crate::ui::widgets::truncated_galley(
            ui.painter(),
            right_stats,
            ui_mono(11.0),
            p.foreground_extra_muted,
            right_room,
        );
        ui.painter().galley(
            Pos2::new(
                right - galley.size().x,
                row_galley_top(ui.painter(), y1, &galley),
            ),
            galley,
            p.foreground_extra_muted,
        );
    }

    let spark_rect = Rect::from_min_max(
        Pos2::new(x, rect.top() + ui_row(26.0)),
        Pos2::new(right, rect.bottom() - 8.0),
    );
    ui.painter().hline(
        spark_rect.x_range(),
        spark_rect.center().y.round_to_pixels(ui.pixels_per_point()),
        Stroke::new(1.0, p.border.gamma_multiply(0.55)),
    );
    let bars = sparkline_bars(history, crate::fs_stats::SPARKLINE_COUNT);
    let gap = 2.0f32;
    let bar_w = ((spark_rect.width() + gap) / bars.len().max(1) as f32 - gap).max(1.0);
    for (i, bar) in bars.iter().enumerate() {
        let bx = spark_rect.left() + i as f32 * (bar_w + gap);
        if bx >= spark_rect.right() {
            break;
        }
        let bw = bar_w.min(spark_rect.right() - bx);
        let bh = (spark_rect.height() * bar.height).max(2.0);
        let brect = Rect::from_min_size(
            Pos2::new(bx, spark_rect.bottom() - bh),
            Vec2::new(bw, bh),
        );
        let col = match bar.level {
            None => neutral_fill(p),
            Some(lvl) => {
                let c = health_tone(lvl).fill(p);
                if bar.latest { c } else { c.gamma_multiply(0.78) }
            }
        };
        ui.painter().rect_filled(brect, pill_radius(p, 1), col);
    }
    if let Some(last) = history.last() {
        let tip = format!(
            "{label} latency history ({}, latest {})",
            plural(history.len(), "sample"),
            format_duration_ms(*last),
        );
        tooltip(slot, p, &tip, None);
    }
}

fn paint_detail_line(ui: &mut Ui, p: &Palette, text: &str) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(24.0)), Sense::hover());
    paint_truncated_text(
        ui.painter(),
        rect.left() + 16.0,
        rect.center().y,
        (rect.width() - 32.0).max(0.0),
        text,
        ui_mono(11.0),
        p.foreground_extra_muted,
    );
}

fn paint_split_detail_line(
    ui: &mut Ui,
    left: &str,
    left_col: Color32,
    right: &str,
    right_col: Color32,
) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(24.0)), Sense::hover());
    let cy = rect.center().y;
    let rw = paint_cached_text(
        ui.painter(),
        Pos2::new(rect.right() - 16.0, cy),
        Align2::RIGHT_CENTER,
        right,
        ui_mono(11.0),
        right_col,
    )
    .width();
    paint_truncated_text(
        ui.painter(),
        rect.left() + 16.0,
        cy,
        (rect.width() - 44.0 - rw).max(0.0),
        left,
        ui_mono(11.0),
        left_col,
    );
}

/// One data series for [`paint_area_graph`].
pub(crate) struct GraphSeries<'a> {
    pub values: &'a [f32],
    pub color: Color32,
    pub fill_alpha: f32,
}

/// Result of hovering over a scrubbable area graph.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScrubHit {
    /// Index into the primary series' tail slice (`0..len`).
    pub index: usize,
    /// Number of samples back from the latest sample (`0` = latest).
    pub samples_ago: usize,
    /// Whether this sample has a stall/spike marker.
    pub marked: bool,
}

/// Formats a scrubbed sample's age relative to now (`"now"`, `"-14s"`, `"-2m10s"`).
pub(crate) fn format_scrub_age(samples_ago: usize, window: GraphWindow) -> String {
    if samples_ago == 0 {
        return "now".to_owned();
    }
    let step_secs = match window {
        GraphWindow::TwoMin => 2,
        GraphWindow::FifteenMin => 16,
    };
    let secs = samples_ago * step_secs;
    if secs < 60 {
        format!("{secs}s ago")
    } else if secs % 60 == 0 {
        format!("{}m ago", secs / 60)
    } else {
        format!("{}m {}s ago", secs / 60, secs % 60)
    }
}

/// What a graph is called, or the time of the sample under the pointer.
fn graph_title(name: &str, hit: Option<ScrubHit>, window: GraphWindow) -> String {
    match hit {
        Some(hit) if hit.marked => format!("{} · stall", format_scrub_age(hit.samples_ago, window)),
        Some(hit) => format_scrub_age(hit.samples_ago, window),
        None => name.to_owned(),
    }
}

/// The line above a graph: `title` on the left as far as `figures` on the right leave room.
#[expect(clippy::too_many_arguments)]
fn paint_graph_heading(
    ui: &Ui,
    p: &Palette,
    left: f32,
    right: f32,
    y: f32,
    title: &str,
    figures: &str,
    color: Color32,
) {
    let figures = paint_cached_text(
        ui.painter(),
        Pos2::new(right, y),
        Align2::RIGHT_CENTER,
        figures,
        ui_mono(10.0),
        color,
    );
    paint_truncated_text(
        ui.painter(),
        left,
        y,
        (figures.left() - 8.0 - left).max(0.0),
        title,
        ui_font(Weight::Medium, 11.0),
        p.foreground_muted,
    );
}

/// Translucent area + antialiased polyline graph in a single mesh.
/// Pads on the left when `values.len() < capacity` so curves scroll smoothly right-to-left.
pub(crate) fn paint_area_graph(
    painter: &egui::Painter,
    p: &Palette,
    rect: Rect,
    capacity: usize,
    y_max: f32,
    series: &[GraphSeries<'_>],
) {
    let _ = paint_area_graph_scrubbable(painter, p, rect, capacity, y_max, series, &[], None);
}

/// Same as [`paint_area_graph`], with optional per-sample stall/spike markers and interactive
/// pointer scrubbing (vertical hairline crosshair + glowing sample dots on every series).
#[expect(clippy::too_many_arguments)]
pub(crate) fn paint_area_graph_scrubbable(
    painter: &egui::Painter,
    p: &Palette,
    rect: Rect,
    capacity: usize,
    y_max: f32,
    series: &[GraphSeries<'_>],
    markers: &[bool],
    hover_pos: Option<Pos2>,
) -> Option<ScrubHit> {
    if rect.width() < 4.0 || rect.height() < 4.0 {
        return None;
    }
    let cap = capacity.max(2);
    let max_val = y_max.max(1e-6);

    // Subtle mid-height reference hairline.
    painter.hline(
        rect.x_range(),
        rect.center().y.round_to_pixels(painter.pixels_per_point()),
        Stroke::new(1.0, p.border.gamma_multiply(0.55)),
    );

    let pad_y = 2.0f32;
    let plot_h = (rect.height() - pad_y * 2.0).max(1.0);
    let bottom = rect.bottom() - pad_y;
    let step = rect.width() / (cap - 1) as f32;

    if !markers.is_empty() {
        let mlen = markers.len().min(cap);
        let mtail = &markers[markers.len() - mlen..];
        let mx0 = rect.right() - (mlen.saturating_sub(1)) as f32 * step;
        let tick_col = Tone::Danger.fill(p).gamma_multiply(0.32);
        let pip_col = Tone::Danger.fill(p);
        for (i, &marked) in mtail.iter().enumerate() {
            if !marked {
                continue;
            }
            let x = (mx0 + i as f32 * step).round_to_pixels(painter.pixels_per_point());
            painter.vline(x, (rect.top() + pad_y)..=bottom, Stroke::new(1.0, tick_col));
            painter.circle_filled(Pos2::new(x, rect.top() + pad_y + 1.5), 1.8, pip_col);
        }
    }

    // Resolve optional scrub target against the primary series' horizontal range.
    let primary_len = series.first().map_or(0, |s| s.values.len().min(cap));
    let scrub_idx = hover_pos.and_then(|pos| {
        if !rect.expand2(Vec2::new(2.0, 4.0)).contains(pos) || primary_len == 0 {
            return None;
        }
        let x0 = rect.right() - (primary_len.saturating_sub(1)) as f32 * step;
        let raw = ((pos.x - x0) / step).round() as isize;
        Some(raw.clamp(0, (primary_len - 1) as isize) as usize)
    });

    if let Some(idx) = scrub_idx {
        let x0 = rect.right() - (primary_len.saturating_sub(1)) as f32 * step;
        let sx = (x0 + idx as f32 * step)
            .clamp(rect.left(), rect.right())
            .round_to_pixels(painter.pixels_per_point());
        painter.vline(
            sx,
            (rect.top() + pad_y)..=bottom,
            Stroke::new(1.0, p.foreground_muted.gamma_multiply(0.55)),
        );
    }

    let mut scrub_dots: Vec<(Pos2, Color32)> = Vec::new();
    for s in series {
        if s.values.is_empty() {
            continue;
        }
        let n = s.values.len().min(cap);
        let tail = &s.values[s.values.len() - n..];
        let x0 = rect.right() - (n.saturating_sub(1)) as f32 * step;

        let mut pts = Vec::with_capacity(n);
        for (i, &v) in tail.iter().enumerate() {
            let frac = (v / max_val).clamp(0.0, 1.0);
            let x = x0 + i as f32 * step;
            let y = bottom - frac * plot_h;
            pts.push(Pos2::new(x, y));
        }

        let scrub_pt = if let Some(sidx) = scrub_idx {
            let ago = primary_len.saturating_sub(1).saturating_sub(sidx);
            n.checked_sub(1 + ago).and_then(|local_i| pts.get(local_i).copied())
        } else {
            None
        };
        let last_pt = pts.last().copied();

        if pts.len() >= 2 {
            // Single-draw-call vertical alpha gradient mesh under the curve.
            if s.fill_alpha > 0.0 {
                let mut mesh = egui::Mesh::default();
                let top_col = s.color.gamma_multiply(s.fill_alpha);
                let bot_col = Color32::TRANSPARENT;
                mesh.vertices.reserve(pts.len() * 2);
                mesh.indices.reserve((pts.len() - 1) * 6);
                for &pt in &pts {
                    mesh.vertices.push(egui::epaint::Vertex {
                        pos: pt,
                        uv: egui::epaint::WHITE_UV,
                        color: top_col,
                    });
                    mesh.vertices.push(egui::epaint::Vertex {
                        pos: Pos2::new(pt.x, bottom),
                        uv: egui::epaint::WHITE_UV,
                        color: bot_col,
                    });
                }
                for i in 0..(pts.len() - 1) as u32 {
                    let a = i * 2;
                    let b = a + 1;
                    let c = a + 2;
                    let d = a + 3;
                    mesh.indices.extend_from_slice(&[a, b, c, b, d, c]);
                }
                painter.add(egui::Shape::mesh(mesh));
            }
            painter.add(egui::Shape::line(pts, Stroke::new(1.5, s.color)));
        }

        if let Some(pt) = scrub_pt {
            scrub_dots.push((pt, s.color));
        } else if scrub_idx.is_none()
            && let Some(last) = last_pt
        {
            painter.circle_filled(last, 2.2, s.color);
        }
    }

    for (pt, color) in scrub_dots {
        painter.circle_filled(pt, 5.0, color.gamma_multiply(0.24));
        painter.circle_filled(pt, 2.8, color);
        painter.circle_stroke(pt, 2.8, Stroke::new(1.0, p.surface1));
    }

    scrub_idx.map(|idx| {
        let samples_ago = primary_len.saturating_sub(1).saturating_sub(idx);
        let marked = if markers.is_empty() {
            false
        } else {
            let mlen = markers.len().min(cap);
            let mtail = &markers[markers.len() - mlen..];
            mlen.checked_sub(1 + samples_ago)
                .and_then(|mi| mtail.get(mi).copied())
                .unwrap_or(false)
        };
        ScrubHit {
            index: idx,
            samples_ago,
            marked,
        }
    })
}

fn show_kernel_perf_graphs(
    ui: &mut Ui,
    p: &Palette,
    g: &CachedKernelGraphs,
    last: FsPerfSample,
    net: &crate::fs_stats::NetStats,
    has_psi: bool,
    has_io: bool,
) {
    let cap = crate::fs_stats::FS_GRAPH_HISTORY_LEN;
    let n = g.read_vals.len();
    let (peak_r, peak_w, peak_psi) = (g.peak_r, g.peak_w, g.peak_psi);
    // The network gives way in narrow windows.
    let has_net = !has_psi || !has_io || ui.available_width() >= ui_row(620.0);
    let cols = [has_io, has_psi, has_net].into_iter().filter(|shown| *shown).count();
    let pointer = ui.ctx().pointer_hover_pos();

    let (rect, slot) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(82.0)), Sense::hover());
    crate::render_cache::record_scrub_rect(rect);
    let col_w = rect.width() / cols as f32;
    for i in 1..cols {
        let vx = (rect.left() + i as f32 * col_w).round_to_pixels(ui.pixels_per_point());
        ui.painter().vline(
            vx,
            (rect.top() + 8.0)..=(rect.bottom() - 8.0),
            Stroke::new(1.0, p.border),
        );
    }

    let box_at = |idx: usize| {
        let l = rect.left() + idx as f32 * col_w;
        let r = if idx + 1 == cols { rect.right() } else { l + col_w };
        Rect::from_min_max(Pos2::new(l, rect.top()), Pos2::new(r, rect.bottom()))
    };
    let inner = |idx: usize, b: Rect| {
        let (left, right) = (if idx == 0 { 16.0 } else { 12.0 }, if idx + 1 == cols { 16.0 } else { 12.0 });
        (b.left() + left, b.right() - right)
    };

    // 1. Block I/O Read / Write (with commit/OOM stall markers + interactive scrub)
    if has_io {
        let b = box_at(0);
        let (x, r) = inner(0, b);
        let hy = b.top() + ui_row(14.0);
        let plot = Rect::from_min_max(
            Pos2::new(x, b.top() + ui_row(25.0)),
            Pos2::new(r, b.bottom() - 8.0),
        );
        let y_max = (peak_r.max(peak_w) as f32 * 1.15).max(1024.0 * 1024.0);
        let hit = paint_area_graph_scrubbable(
            ui.painter(),
            p,
            plot,
            cap,
            y_max,
            &[
                GraphSeries { values: &g.read_vals, color: Tone::Info.fill(p), fill_alpha: 0.16 },
                GraphSeries { values: &g.write_vals, color: Tone::Warning.fill(p), fill_alpha: 0.16 },
            ],
            &g.stalls,
            pointer,
        );
        let (figures, color) = if let Some(h) = hit {
            let rv = g
                .read_vals
                .len()
                .checked_sub(1 + h.samples_ago)
                .and_then(|i| g.read_vals.get(i))
                .copied()
                .unwrap_or(0.0) as u64;
            let wv = g
                .write_vals
                .len()
                .checked_sub(1 + h.samples_ago)
                .and_then(|i| g.write_vals.get(i))
                .copied()
                .unwrap_or(0.0) as u64;
            (
                format!("R {} · W {}", format_rate(rv), format_rate(wv)),
                if h.marked { Tone::Danger.color(p) } else { p.foreground },
            )
        } else {
            (
                format!("peak R {} · W {}", format_rate(peak_r), format_rate(peak_w)),
                p.foreground_extra_muted,
            )
        };
        paint_graph_heading(ui, p, x, r, hy, &graph_title("Block I/O", hit, g.window), &figures, color);
        let resp = ui.interact(b, slot.id.with("io_graph"), Sense::hover());
        if resp.hovered() && hit.is_none() {
            let tip = format!(
                "Block I/O ({}, {}, {})\nNow: {} read · {} written\nPeak: {} read · {} written\nBusiest disk: {:.0}%\nPoint at the graph to read earlier values",
                g.window.label(),
                plural(n, "sample"),
                plural(g.stall_count, "stall marker"),
                format_rate(last.read_bps),
                format_rate(last.write_bps),
                format_rate(peak_r),
                format_rate(peak_w),
                last.max_busy_pct,
            );
            text_tooltip(resp, p, &tip, ui_mono(11.0));
        }
    }

    // 2. IO PSI (some / full %) with stall markers + interactive scrub (Linux only)
    if has_psi {
        let at = usize::from(has_io);
        let b = box_at(at);
        let (x, r) = inner(at, b);
        let hy = b.top() + ui_row(14.0);
        let plot = Rect::from_min_max(
            Pos2::new(x, b.top() + ui_row(25.0)),
            Pos2::new(r, b.bottom() - 8.0),
        );
        let y_max = (peak_psi * 1.2).max(20.0).min(100.0);
        let waited = peak_psi > 0.0;
        let full_color = if waited { Tone::Danger.fill(p) } else { Tone::Success.fill(p) };
        let hit = paint_area_graph_scrubbable(
            ui.painter(),
            p,
            plot,
            cap,
            y_max,
            &[
                GraphSeries { values: &g.psi_some, color: Tone::Warning.fill(p), fill_alpha: 0.18 },
                GraphSeries { values: &g.psi_full, color: full_color, fill_alpha: 0.22 },
            ],
            &g.stalls,
            pointer,
        );
        let (figures, color) = if let Some(h) = hit {
            let sv = g
                .psi_some
                .len()
                .checked_sub(1 + h.samples_ago)
                .and_then(|i| g.psi_some.get(i))
                .copied()
                .unwrap_or(0.0);
            let fv = g
                .psi_full
                .len()
                .checked_sub(1 + h.samples_ago)
                .and_then(|i| g.psi_full.get(i))
                .copied()
                .unwrap_or(0.0);
            (
                format!("some {sv:.1}% · full {fv:.1}%"),
                if h.marked || fv >= 5.0 { Tone::Danger.color(p) } else { p.foreground },
            )
        } else if g.stall_count > 0 {
            (
                format!("peak {peak_psi:.1}% · {}", plural(g.stall_count, "stall")),
                Tone::Danger.color(p),
            )
        } else {
            (format!("peak {peak_psi:.1}%"), p.foreground_extra_muted)
        };
        paint_graph_heading(ui, p, x, r, hy, &graph_title("I/O pressure", hit, g.window), &figures, color);
        let resp = ui.interact(b, slot.id.with("psi_graph"), Sense::hover());
        if resp.hovered() && hit.is_none() {
            let tip = format!(
                "Time spent waiting for I/O ({}, {})\nNow: some tasks {:.1}%, all {:.1}% · CPU {:.1}% · memory {:.1}%\nPeak: {peak_psi:.1}% · Stalls: {}\nUnwritten / writing: {} / {}\nPoint at the graph to read earlier values",
                g.window.label(),
                plural(n, "sample"),
                last.psi_some10,
                last.psi_full10,
                last.psi_cpu10,
                last.psi_mem10,
                g.stall_count,
                format_memory(last.dirty_bytes),
                format_memory(last.writeback_bytes),
            );
            text_tooltip(resp, p, &tip, ui_mono(11.0));
        }
    }

    // 3. Network I/O RX / TX
    if has_net {
        let b = box_at(cols - 1);
        let (x, r) = inner(cols - 1, b);
        let hy = b.top() + ui_row(14.0);
        let plot = Rect::from_min_max(
            Pos2::new(x, b.top() + ui_row(25.0)),
            Pos2::new(r, b.bottom() - 8.0),
        );
        let y_max = (g.peak_rx.max(g.peak_tx) as f32 * 1.15).max(128.0 * 1024.0);
        let hit = paint_area_graph_scrubbable(
            ui.painter(),
            p,
            plot,
            cap,
            y_max,
            &[
                GraphSeries { values: &g.rx_vals, color: Tone::Info.fill(p), fill_alpha: 0.16 },
                GraphSeries { values: &g.tx_vals, color: Tone::Warning.fill(p), fill_alpha: 0.16 },
            ],
            &[],
            pointer,
        );
        let (figures, color) = if let Some(h) = hit {
            let rxv = g
                .rx_vals
                .len()
                .checked_sub(1 + h.samples_ago)
                .and_then(|i| g.rx_vals.get(i))
                .copied()
                .unwrap_or(0.0) as u64;
            let txv = g
                .tx_vals
                .len()
                .checked_sub(1 + h.samples_ago)
                .and_then(|i| g.tx_vals.get(i))
                .copied()
                .unwrap_or(0.0) as u64;
            (format!("↓{} · ↑{}", format_rate(rxv), format_rate(txv)), p.foreground)
        } else {
            (
                format!("peak ↓{} · ↑{}", format_rate(g.peak_rx), format_rate(g.peak_tx)),
                p.foreground_extra_muted,
            )
        };
        paint_graph_heading(ui, p, x, r, hy, &graph_title("Network I/O", hit, g.window), &figures, color);
        let resp = ui.interact(b, slot.id.with("net_graph"), Sense::hover());
        if resp.hovered() && hit.is_none() {
            let iface_list = net
                .ifaces
                .iter()
                .take(4)
                .map(|i| format!("{}: ↓{} ↑{}", i.name, format_rate(i.rx_bps), format_rate(i.tx_bps)))
                .collect::<Vec<_>>()
                .join("\n");
            let mut tip = format!(
                "Network I/O ({}, {})\nNow: ↓{} · ↑{}\nPeak: ↓{} · ↑{}",
                g.window.label(),
                plural(n, "sample"),
                format_rate(last.rx_bps),
                format_rate(last.tx_bps),
                format_rate(g.peak_rx),
                format_rate(g.peak_tx),
            );
            if !iface_list.is_empty() {
                tip.push('\n');
                tip.push_str(&iface_list);
            }
            tip.push_str("\nPoint at the graph to read earlier values");
            text_tooltip(resp, p, &tip, ui_mono(11.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_origins_have_colors_of_their_own() {
        crate::theme::assert_apart(|p| {
            ["paseo", "antigravity", "codex", "claude", "scratch", "projects", "other"]
                .map(|origin| (origin, origin_color(p, origin)))
                .to_vec()
        });
    }

    #[test]
    fn network_drive_latency_names_only_the_calls_that_were_made() {
        let mut drive = NfsStats::default();
        assert_eq!(nfs_latency(&drive), "-");
        drive.avg_read_rtt_ms = Some(2.44);
        drive.avg_commit_rtt_ms = Some(104.3);
        assert_eq!(nfs_latency(&drive), "R 2.4 · C 104 ms");
    }

    #[test]
    fn figures_that_a_remote_daemon_does_not_send_are_not_shown_as_zero() {
        use crate::fs_stats::{DeviceRate, KernelStorage, PsiIo};
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::theme::fonts_of(false));
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let texts = |kernel: &KernelStorage| {
            let mut page = FsPage::default();
            page.ensure_kernel_graphs(1, false, &[FsPerfSample::default(); 3].into());
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 400.0))),
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| {
                let (health, latest) = (FsHealth::ok("Calm", ""), FsPerfSample::default());
                show_kernel_card(ui, &p, kernel, &health, latest, (0, 0), kernel.is_linux(), &mut page, &mut false);
            });
            let mut texts = Vec::new();
            for shape in &output.shapes {
                if let egui::Shape::Text(text) = &shape.shape {
                    texts.push(text.galley.text().to_owned());
                }
            }
            output.drop_without_applying_deltas();
            texts
        };
        let count = |texts: &[String], wanted: &str| texts.iter().filter(|text| *text == wanted).count();
        let mut kernel = KernelStorage { psi_io: Some(PsiIo::default()), ..Default::default() };
        let remote = texts(&kernel);
        assert_eq!(count(&remote, "Block I/O"), 0);
        assert_eq!(count(&remote, "I/O pressure") + count(&remote, "Network I/O"), 4, "both graphs and both figures");
        assert_eq!(count(&remote, "n/a"), 4, "caches, slab, pressure and watches");
        kernel.devices = vec![DeviceRate::default()];
        kernel.vfs.dentries = 5;
        let local = texts(&kernel);
        assert_eq!(count(&local, "Block I/O"), 1);
        assert_eq!(count(&local, "n/a"), 2, "pressure and watches");
    }

    #[test]
    fn the_worktree_card_names_its_controls_and_what_is_gone() {
        use crate::fs_stats::{RepoWorktrees, WorktreeEntry};
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::theme::fonts_of(false));
        ctx.enable_accesskit();
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let gone = WorktreeEntry {
            name: "old-spike".into(),
            path: "/w/old-spike".into(),
            branch: "old-spike".into(),
            origin: "paseo".into(),
            exists: false,
            locked: false,
            files: 0,
            index_bytes: 0,
            mtime_secs: 0,
            link: None,
        };
        let repo = RepoWorktrees {
            name: "orbit".into(),
            path: "/w/orbit".into(),
            live: 1,
            ghost: 1,
            prunable: 1,
            locked: 0,
            linked_count: 0,
            tracked_files: 12,
            index_bytes: 0,
            loose_objects: 0,
            pack_count: 0,
            pack_bytes: 0,
            worktrees: vec![gone],
        };
        let worktrees = WorktreeSummary {
            repos_count: 1,
            live: 1,
            ghost: 1,
            prunable: 1,
            origins: vec![("paseo".into(), 1)],
            repos: vec![repo],
            ..Default::default()
        };
        let mut page = FsPage { repos_open: true, ..Default::default() };
        page.expanded_repos.insert("/w/orbit".into());
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            show_worktrees_card(ui, &p, 1, &worktrees, &mut page, "", false, None, 0, 0.0, &mut false, &mut None);
        });
        let update = output.platform_output.accesskit_update.take().unwrap();
        let texts: Vec<String> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        output.drop_without_applying_deltas();
        let named = |name: &str| update.nodes.iter().any(|(_, node)| node.label() == Some(name));
        for name in ["Prune 1 missing", "hexu 1", "Repositories", "All", "Missing", "Sort by worktrees", "orbit"] {
            assert!(named(name), "{name}: {:?}", update.nodes.iter().filter_map(|(_, n)| n.label()).collect::<Vec<_>>());
        }
        for text in ["1 live", "1 missing", "12 files", "old-spike", "missing"] {
            assert!(texts.iter().any(|shown| shown == text), "{text}: {texts:?}");
        }
    }

    #[test]
    fn a_double_click_on_prune_asks_but_does_not_prune() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let worktrees = WorktreeSummary { prunable: 3, ..Default::default() };
        let (mut page, mut time) = (FsPage::default(), 0.0);
        // Whether so many clicks on the button prune.
        let mut click = |clicks: usize, page: &mut FsPage| {
            let mut prune = false;
            for pressed in [false, true, false].into_iter().cycle().take(clicks * 3) {
                let pos = Pos2::new(560.0, 19.0);
                let button = egui::PointerButton::Primary;
                let modifiers = egui::Modifiers::NONE;
                time += 0.03;
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0))),
                    time: Some(time),
                    events: vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton { pos, button, pressed, modifiers },
                    ],
                    ..Default::default()
                };
                let output = ctx.run_ui(input, |ui| {
                    let (mut now, mut gc) = (false, None);
                    show_worktrees_card(ui, &p, 1, &worktrees, page, "", false, None, 0, 0.0, &mut now, &mut gc);
                    prune |= now;
                });
                output.drop_without_applying_deltas();
            }
            time += 2.0;
            prune
        };
        assert!(!click(2, &mut page), "the second half of a double click pruned");
        assert!(page.prune_armed);
        assert!(click(1, &mut page));
    }

    #[test]
    fn kernel_graph_cache_hits_on_unchanged_inputs_and_invalidates_on_change() {
        let mut page = FsPage::default();
        let mut history = std::collections::VecDeque::from([
            FsPerfSample { read_bps: 100, write_bps: 50, ..Default::default() },
            FsPerfSample { read_bps: 250, write_bps: 75, ..Default::default() },
        ]);

        page.ensure_kernel_graphs(1, false, &history);
        assert_eq!(page.cached_graphs.rebuilds, 1);
        assert_eq!(page.cached_graphs.peak_r, 250);

        // Same revision, window, source, and length must hit the cache.
        page.ensure_kernel_graphs(1, false, &history);
        assert_eq!(page.cached_graphs.rebuilds, 1);

        // New sample with updated revision invalidates and rebuilds.
        history.push_back(FsPerfSample { read_bps: 500, write_bps: 20, ..Default::default() });
        page.ensure_kernel_graphs(2, false, &history);
        assert_eq!(page.cached_graphs.rebuilds, 2);
        assert_eq!(page.cached_graphs.peak_r, 500);

        // Window switch invalidates even at the same revision.
        page.toggle_graph_window();
        page.ensure_kernel_graphs(2, false, &history);
        assert_eq!(page.cached_graphs.rebuilds, 3);

        // Switching from fallback 2m buffer to populated 15m buffer invalidates at the same revision.
        page.ensure_kernel_graphs(2, true, &history);
        assert_eq!(page.cached_graphs.rebuilds, 4);
    }

    #[test]
    fn worktree_view_cache_hits_and_invalidates_on_all_inputs() {
        use crate::fs_stats::RepoWorktrees;
        let now = 1_700_000_000i64;
        let wt = WorktreeSummary {
            repos_count: 2,
            live: 2,
            repos: vec![
                RepoWorktrees {
                    name: "alpha".into(),
                    path: "/r/alpha".into(),
                    live: 1,
                    tracked_files: 100,
                    loose_objects: 20,
                    worktrees: vec![WorktreeEntry {
                        name: "main".into(),
                        path: "/r/alpha".into(),
                        branch: "main".into(),
                        origin: "paseo".into(),
                        exists: true,
                        locked: false,
                        files: 100,
                        index_bytes: 0,
                        mtime_secs: now - 10,
                        link: None,
                    }],
                    ..Default::default()
                },
                RepoWorktrees {
                    name: "beta".into(),
                    path: "/r/beta".into(),
                    live: 1,
                    tracked_files: 500,
                    loose_objects: 50,
                    worktrees: vec![WorktreeEntry {
                        name: "old".into(),
                        path: "/r/beta-old".into(),
                        branch: "old".into(),
                        origin: "codex".into(),
                        exists: true,
                        locked: false,
                        files: 500,
                        index_bytes: 0,
                        mtime_secs: now - 10 * 86_400,
                        link: None,
                    }],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let mut page = FsPage::default();
        page.ensure_worktree_view(1, &wt, "", now);
        assert_eq!(page.cached_worktrees.rebuilds, 1);
        assert_eq!(page.cached_worktrees.repos.len(), 2);

        // Identical inputs hit the cache.
        page.ensure_worktree_view(1, &wt, "", now + 5);
        assert_eq!(page.cached_worktrees.rebuilds, 1);

        // Query change invalidates.
        page.ensure_worktree_view(1, &wt, "alpha", now + 5);
        assert_eq!(page.cached_worktrees.rebuilds, 2);
        assert_eq!(page.cached_worktrees.repos.len(), 1);

        // Sort change invalidates.
        page.sort_by = WorktreeSort::Loose;
        page.ensure_worktree_view(1, &wt, "", now + 5);
        assert_eq!(page.cached_worktrees.rebuilds, 3);
        assert_eq!(page.cached_worktrees.repos[0].0, 1);

        // Origin filter invalidates.
        page.origin_filter = Some("codex".into());
        page.ensure_worktree_view(1, &wt, "", now + 5);
        assert_eq!(page.cached_worktrees.rebuilds, 4);
        assert_eq!(page.cached_worktrees.repos.len(), 1);

        // Stale slice keys on minute bucket so within-minute hits and next-minute invalidates.
        page.origin_filter = None;
        page.wt_slice = WorktreeSlice::Stale;
        page.ensure_worktree_view(1, &wt, "", now);
        assert_eq!(page.cached_worktrees.rebuilds, 5);
        assert_eq!(page.cached_worktrees.repos.len(), 1);
        page.ensure_worktree_view(1, &wt, "", now + 10);
        assert_eq!(page.cached_worktrees.rebuilds, 5);
        page.ensure_worktree_view(1, &wt, "", now + 120);
        assert_eq!(page.cached_worktrees.rebuilds, 6);
    }
}
