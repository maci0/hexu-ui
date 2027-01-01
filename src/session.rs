//! The view as it was left, so that a restart comes back to it.
//!
//! [`Session`] is written to `~/.hexu/ui/session.json` while the app runs. View
//! state that belongs to one widget, such as a scroll position or an open card, goes through
//! [`remember`] and [`recall`] instead of having a field here.

use crate::clipboard::PastedImage;
use crate::diff_cache::{ChangesLayout, DiffViewMode, FNV_OFFSET, fnv_bytes, with_explorer_state};
use crate::host_layout::{HostLayout, host_key};
use crate::state::{
    ActiveView, AddProjectTab, AppState, ComposerDraft, ExplorerTab, NewWorkspaceDraft,
    SidebarGrouping,
};
use crate::tabs_layout::{SplitLayout, TabGroupsState};
use crate::ui::explorer::view_id as explorer_view_id;
use crate::ui::processes::ProcessPage;
use crate::ui::widgets::ScrollKey;
use egui::scroll_area::ScrollAreaOutput;
use egui::text::{CCursor, CCursorRange};
use egui::text_edit::TextEditState;
use egui::{ScrollArea, Ui, Vec2};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use crate::time::{Duration, Instant};

/// How long a change of the view may stay unsaved.
const SAVE_INTERVAL: Duration = Duration::from_secs(1);
/// Restarts before unused widget keys expire.
const MAX_AGE: u8 = 50;
/// How long a scroll area may take to grow back to the size it had.
const SCROLL_PATIENCE: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------------
// Values that belong to a widget
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Kept {
    value: serde_json::Value,
    /// Restarts since a widget last used it.
    #[serde(default)]
    age: u8,
}

#[derive(Default)]
struct Memory {
    values: BTreeMap<String, Kept>,
    /// Scroll areas still restoring saved offsets.
    scrolls: HashMap<String, PendingScroll>,
    /// Last saved scroll offset per key, avoiding per-frame `serde_json::to_value` + `BTreeMap` writes.
    last_scroll: HashMap<u64, [f32; 2]>,
    focus: Option<Focus>,
}

#[derive(Default)]
struct PendingScroll {
    since: Option<Instant>,
    /// The content has its size, so the next pass can scroll.
    ready: bool,
}

/// The text field that had the keyboard, and its selection.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Focus {
    field: u64,
    cursor: Option<(usize, usize)>,
}

thread_local! {
    static MEMORY: RefCell<Memory> = RefCell::default();
}

fn with_memory<R>(f: impl FnOnce(&mut Memory) -> R) -> R {
    MEMORY.with(|memory| f(&mut memory.borrow_mut()))
}

/// Keeps `value` under `key`, across restarts too.
pub fn remember(key: &str, value: impl Serialize) {
    let Ok(value) = serde_json::to_value(value) else {
        return;
    };
    with_memory(|m| match m.values.get_mut(key) {
        Some(kept) => *kept = Kept { value, age: 0 },
        None => {
            m.values.insert(key.to_owned(), Kept { value, age: 0 });
        }
    });
}

/// What [`remember`] was last given for `key`.
pub fn recall<T: DeserializeOwned>(key: &str) -> Option<T> {
    with_memory(|m| {
        let kept = m.values.get_mut(key)?;
        kept.age = 0;
        T::deserialize(&kept.value).ok()
    })
}

/// Fast path for `recall::<bool>(&format!("open/{id:016x}"))` without heap allocation.
pub fn recall_open_flag(id: u64) -> bool {
    with_memory(|m| {
        if m.values.is_empty() {
            return false;
        }
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut buf = [0u8; 21];
        buf[..5].copy_from_slice(b"open/");
        for i in 0..16 {
            let nibble = ((id >> ((15 - i) * 4)) & 0xf) as usize;
            buf[5 + i] = HEX[nibble];
        }
        // SAFETY: `buf` contains only ASCII bytes.
        let key = unsafe { std::str::from_utf8_unchecked(&buf) };
        let Some(kept) = m.values.get_mut(key) else {
            return false;
        };
        kept.age = 0;
        kept.value.as_bool().unwrap_or(false)
    })
}

/// Zero-allocation lookup for `"turn/<16-hex>"` boolean flags (avoids `format!` per collapsed turn).
pub fn recall_turn_open(user_row: u64) -> Option<bool> {
    with_memory(|m| {
        if m.values.is_empty() {
            return None;
        }
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut buf = [0u8; 21];
        buf[..5].copy_from_slice(b"turn/");
        for i in 0..16 {
            let nibble = ((user_row >> ((15 - i) * 4)) & 0xf) as usize;
            buf[5 + i] = HEX[nibble];
        }
        let key = std::str::from_utf8(&buf).ok()?;
        let kept = m.values.get_mut(key)?;
        kept.age = 0;
        kept.value.as_bool()
    })
}

/// Zero-allocation lookup for `"ctx/<16-hex>"` boolean flags on folded user context blocks.
pub fn recall_context_open(row_id: u64) -> bool {
    with_memory(|m| {
        if m.values.is_empty() {
            return false;
        }
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut buf = [0u8; 20];
        buf[..4].copy_from_slice(b"ctx/");
        for i in 0..16 {
            let nibble = ((row_id >> ((15 - i) * 4)) & 0xf) as usize;
            buf[4 + i] = HEX[nibble];
        }
        let Ok(key) = std::str::from_utf8(&buf) else {
            return false;
        };
        let Some(kept) = m.values.get_mut(key) else {
            return false;
        };
        kept.age = 0;
        kept.value.as_bool().unwrap_or(false)
    })
}

pub fn forget(key: &str) {
    with_memory(|m| m.values.remove(key));
}

/// Keeps a flag that is off by default.
pub fn remember_flag(key: &str, on: bool) {
    if on {
        remember(key, true);
    } else {
        forget(key);
    }
}

/// The id under which the scroll area with this `key` moves its rows.
pub fn list_id(key: &str) -> egui::Id {
    egui::Id::unique(("kept_scroll", key))
}

/// Scroll area persisting its offset across restarts. `key` also salts its ID.
pub fn kept_scroll<R>(
    ui: &mut Ui,
    key: &str,
    area: ScrollArea,
    show: impl FnOnce(&mut Ui, ScrollArea) -> ScrollAreaOutput<R>,
) -> ScrollAreaOutput<R> {
    let has_pending = with_memory(|m| !m.scrolls.is_empty());
    let mut area = area.id_salt(key).animated(!ScrollKey::jumps(ui.ctx()));
    let (pending, wanted) = if has_pending {
        let name = format!("scroll/{key}");
        let p = with_memory(|m| m.scrolls.get(&name).map(|pending| pending.ready));
        let w = p.and_then(|_| recall::<[f32; 2]>(&name)).map(Vec2::from);
        (p, w)
    } else {
        (None, None)
    };
    if let (Some(true), Some(wanted)) = (pending, wanted) {
        area = area.scroll_offset(wanted);
    }
    let wheel_before = pending.is_some() && ui.input(|i| i.smooth_scroll_delta != Vec2::ZERO);
    let from = crate::motion::mark(ui);
    let output = show(ui, area);
    crate::flow::list(ui, list_id(key), from, &output);
    let room = output.content_size - output.inner_rect.size();
    let axes = egui::Vec2b::new(room.x > 0.0, room.y > 0.0);
    let turns_any = ui.style().always_scroll_the_only_direction && axes.any();
    crate::pane::wheel(output.inner_rect, if turns_any { true.into() } else { axes });

    let offset = output.state.clamped_offset();
    if let (Some(ready), Some(wanted)) = (pending, wanted) {
        let name = format!("scroll/{key}");
        let room = (output.content_size - output.inner_rect.size()).max(Vec2::ZERO);
        let touched =
            wheel_before || ui.input(|i| i.smooth_scroll_delta != Vec2::ZERO || i.pointer.any_down());
        let arrived = (offset - wanted).abs().max_elem() < 1.0;
        let expired = with_memory(|m| {
            let pending = m.scrolls.entry(name.clone()).or_default();
            pending.since.get_or_insert_with(Instant::now).elapsed() > SCROLL_PATIENCE
        });
        if !(arrived || ready || expired || touched && ui.rect_contains_pointer(output.inner_rect))
        {
            if room.x + 0.5 >= wanted.x && room.y + 0.5 >= wanted.y {
                with_memory(|m| m.scrolls.entry(name).or_default().ready = true);
                ui.ctx().request_discard("restoring a scroll position");
                ui.ctx().request_repaint();
            }
            return output;
        }
        with_memory(|m| m.scrolls.remove(&name));
    }
    let hash = fnv_bytes(FNV_OFFSET, key.as_bytes());
    let cur = if offset.max_elem() > 0.5 {
        [offset.x, offset.y]
    } else {
        [0.0, 0.0]
    };
    let changed = with_memory(|m| match m.last_scroll.get(&hash) {
        Some(&prev) if (prev[0] - cur[0]).abs() < 0.5 && (prev[1] - cur[1]).abs() < 0.5 => false,
        _ => {
            m.last_scroll.insert(hash, cur);
            true
        }
    });
    if changed {
        let name = format!("scroll/{key}");
        if offset.max_elem() > 0.5 {
            remember(&name, cur);
        } else {
            forget(&name);
        }
    }
    output
}

/// Gives a text field the keyboard and its cursor back when it had them before the restart. Call
/// it before showing the field.
pub fn restore_focus(ctx: &egui::Context, id: egui::Id) {
    let Some(focus) = with_memory(|m| m.focus.take_if(|focus| focus.field == id.value())) else {
        return;
    };
    ctx.memory_mut(|m| m.request_focus(id));
    if let Some((primary, secondary)) = focus.cursor {
        let mut state = TextEditState::load(ctx, id).unwrap_or_default();
        state.cursor.set_char_range(Some(CCursorRange {
            primary: CCursor::new(primary),
            secondary: CCursor::new(secondary),
            h_pos: None,
        }));
        state.store(ctx, id);
    }
}

fn current_focus(ctx: &egui::Context) -> Option<Focus> {
    if let Some(waiting) = with_memory(|m| m.focus) {
        return Some(waiting);
    }
    let id = ctx.memory(|m| m.focused())?;
    let cursor = TextEditState::load(ctx, id)?.cursor.char_range();
    Some(Focus {
        field: id.value(),
        cursor: cursor.map(|c| (c.primary.index.into(), c.secondary.index.into())),
    })
}

// ---------------------------------------------------------------------------
// The session
// ---------------------------------------------------------------------------

/// Reads a value that another build may have written differently.
fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(d: D) -> Result<T, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(T::deserialize(value).unwrap_or_default())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Session {
    #[serde(deserialize_with = "lenient")]
    pub window: WindowView,
    /// Daemon owning saved tabs/drafts.
    pub daemon_url: String,
    #[serde(deserialize_with = "lenient")]
    view: ActiveView,
    /// Active compiled-plugin `(plugin, screen)`.
    compiled_screen: Option<(String, String)>,
    focus_mode: bool,
    yolo_mode: bool,
    yolo_until: Option<i64>,
    #[serde(deserialize_with = "lenient")]
    focus: Option<Focus>,
    #[serde(deserialize_with = "lenient")]
    sidebar: SidebarView,
    #[serde(deserialize_with = "lenient")]
    explorer: ExplorerPanel,
    #[serde(deserialize_with = "lenient")]
    workspace_panels: BTreeMap<String, crate::state::WorkspacePanel>,
    sidebar_sections: [bool; 3],
    #[serde(deserialize_with = "lenient")]
    visits: crate::navigate::Visits,
    #[serde(deserialize_with = "lenient", skip_serializing_if = "BTreeMap::is_empty")]
    sweep_later: crate::navigate::SweepLater,
    tabs: Vec<String>,
    #[serde(deserialize_with = "lenient", skip_serializing_if = "BTreeSet::is_empty", rename = "hive_tabs")]
    spydr_tabs: BTreeSet<String>,
    #[serde(deserialize_with = "lenient", skip_serializing_if = "BTreeMap::is_empty")]
    tab_order: BTreeMap<String, Vec<String>>,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "BTreeMap::is_empty")]
    pinned_workspace_order: crate::host_layout::PinnedWorkspaceOrder,
    closed_tabs: Vec<String>,
    #[serde(deserialize_with = "lenient")]
    tab_groups: TabGroupsState,
    #[serde(deserialize_with = "lenient", skip_serializing_if = "Vec::is_empty")]
    pinned_arena_workspaces: Vec<String>,
    #[serde(deserialize_with = "lenient")]
    split_layout: Option<SplitLayout>,
    selected: Option<String>,
    selected_workspace: Option<String>,
    /// The layouts of the other daemons, by `host_key`.
    #[serde(deserialize_with = "lenient", skip_serializing_if = "BTreeMap::is_empty")]
    host_layouts: BTreeMap<String, HostLayout>,
    /// The main agent and the subagent of its provider that is shown in its place.
    provider_subagent: Option<(String, String)>,
    #[serde(deserialize_with = "lenient")]
    composer: Draft,
    #[serde(deserialize_with = "lenient")]
    drafts: BTreeMap<String, Draft>,
    #[serde(deserialize_with = "lenient")]
    new_workspace: Option<NewWorkspaceDraft>,
    #[serde(deserialize_with = "lenient", skip_serializing_if = "Vec::is_empty")]
    new_workspace_images: Vec<String>,
    #[serde(deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    add_project: Option<AddProjectDraft>,
    /// Open command palette query and selection.
    #[serde(deserialize_with = "lenient")]
    palette: Option<(String, usize)>,
    #[serde(deserialize_with = "lenient")]
    alias: AliasDraft,
    find_open: bool,
    find_query: String,
    #[serde(deserialize_with = "lenient")]
    processes: ProcessPage,
    settings_url: String,
    #[serde(deserialize_with = "lenient")]
    kept: BTreeMap<String, Kept>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct AddProjectDraft {
    tab: AddProjectTab,
    folder_query: String,
    repo_query: String,
    name: String,
    location: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WindowView {
    /// In logical pixels, when neither maximized nor full screen.
    pub size: Option<[f32; 2]>,
    /// Outer window position in logical pixels.
    pub position: Option<[f32; 2]>,
    pub maximized: bool,
    pub fullscreen: bool,
    pub focused: bool,
    zoom: f32,
    /// Of the display, times `zoom`.
    pub pixels_per_point: f32,
}

impl Default for WindowView {
    fn default() -> Self {
        Self {
            size: None,
            position: None,
            maximized: false,
            fullscreen: false,
            focused: true,
            zoom: 1.0,
            pixels_per_point: 1.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SidebarView {
    shown: bool,
    width: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    navigation_height: Option<f32>,
    #[serde(deserialize_with = "lenient")]
    grouping: SidebarGrouping,
    collapsed: BTreeSet<String>,
    pinned: BTreeSet<String>,
    filter: String,
    focus_set: Option<String>,
}

impl Default for SidebarView {
    fn default() -> Self {
        Self {
            shown: true,
            width: 280.0,
            navigation_height: None,
            grouping: SidebarGrouping::default(),
            collapsed: BTreeSet::new(),
            pinned: BTreeSet::new(),
            filter: String::new(),
            focus_set: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ExplorerPanel {
    shown: bool,
    width: f32,
    #[serde(deserialize_with = "lenient")]
    tab: ExplorerTab,
    cwd: String,
    path: String,
    preview: Option<String>,
    filter: String,
    #[serde(deserialize_with = "lenient")]
    changes_layout: ChangesLayout,
    #[serde(deserialize_with = "lenient")]
    diff_mode: DiffViewMode,
    folded_files: BTreeSet<String>,
    collapsed_folders: BTreeSet<String>,
}

impl Default for ExplorerPanel {
    fn default() -> Self {
        Self {
            shown: false,
            width: 340.0,
            tab: ExplorerTab::default(),
            cwd: String::new(),
            path: String::new(),
            preview: None,
            filter: String::new(),
            changes_layout: ChangesLayout::default(),
            diff_mode: DiffViewMode::default(),
            folded_files: BTreeSet::new(),
            collapsed_folders: BTreeSet::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Draft {
    text: String,
    /// File names below the image directory.
    images: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct AliasDraft {
    name: String,
    expansion: String,
    filter: String,
}

impl Session {
    /// The last session, or the default view when there is none that can be read.
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("session.json");
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(err) => {
                if err.kind() != io::ErrorKind::NotFound {
                    set_aside(&path, &err);
                }
                return Self::default();
            }
        };
        serde_json::from_str(&raw).unwrap_or_else(|err| {
            set_aside(&path, &err);
            Self::default()
        })
    }

    fn capture(ctx: &egui::Context, state: &AppState, previous: WindowView) -> Self {
        let zoom = ctx.zoom_factor();
        let (maximized, fullscreen, focused, minimized, outer_rect) = ctx.input(|i| {
            let view = i.viewport();
            (
                view.maximized.unwrap_or(false),
                view.fullscreen.unwrap_or(false),
                view.focused.unwrap_or(true),
                view.minimized.unwrap_or(false),
                view.outer_rect,
            )
        });
        let saved_fullscreen = if state.vibe.active {
            state.vibe.was_fullscreen
        } else {
            fullscreen
        };
        let size = if maximized || fullscreen || minimized {
            previous.size
        } else {
            let size = ctx.viewport_rect().size() * zoom;
            Some([size.x.round(), size.y.round()])
        };
        let position = if maximized || fullscreen || minimized {
            previous.position
        } else {
            outer_rect.map(|rect| [(rect.min.x * zoom).round(), (rect.min.y * zoom).round()])
        };
        let (daemon_url, layout, host_layouts) = state.layouts_to_save();
        let explorer = &state.explorer;
        let (filter, changes_layout, diff_mode, folded_files, collapsed_folders) =
            with_explorer_state(explorer_view_id(), |view| {
                let folded = view.folded_paths(&explorer.diff_files);
                (
                    view.file_filter.clone(),
                    view.changes_layout,
                    view.diff_mode,
                    folded,
                    view.collapsed_folders.clone(),
                )
            });
        Self {
            window: WindowView {
                size,
                position,
                maximized,
                fullscreen: saved_fullscreen,
                focused,
                zoom,
                pixels_per_point: ctx.pixels_per_point(),
            },
            daemon_url,
            view: state.active_view,
            compiled_screen: state.selected_aot_screen.clone(),
            focus_mode: state.focus_mode,
            yolo_mode: state.yolo_mode,
            yolo_until: state.yolo_until,
            focus: current_focus(ctx),
            sidebar: SidebarView {
                shown: state.show_left_sidebar,
                width: state.left_sidebar_width,
                navigation_height: state.sidebar_navigation_height,
                grouping: state.sidebar_grouping,
                collapsed: state.collapsed_groups.iter().cloned().collect(),
                pinned: state.pinned_ids.iter().cloned().collect(),
                filter: state.sidebar_filter.clone(),
                focus_set: state.focus_set.clone(),
            },
            visits: state.visits.clone(),
            sweep_later: state.sweep_later.clone(),
            workspace_panels: layout.workspace_panels,
            sidebar_sections: [state.inbox_open, state.working_open, state.tools_open],
            explorer: ExplorerPanel {
                shown: state.show_right_explorer,
                width: state.right_explorer_width,
                tab: explorer.active_tab,
                cwd: explorer.current_cwd.clone(),
                path: explorer.current_path.clone(),
                preview: explorer.preview_path.clone(),
                filter,
                changes_layout,
                diff_mode,
                folded_files,
                collapsed_folders,
            },
            tabs: layout.tabs,
            spydr_tabs: layout.spydr_tabs,
            pinned_workspace_order: layout.pinned_workspace_order,
            tab_order: layout.tab_order,
            closed_tabs: layout.closed_tabs,
            tab_groups: layout.tab_groups,
            pinned_arena_workspaces: state.arena.pinned_workspaces(),
            split_layout: layout.split_layout,
            selected: layout.selected,
            selected_workspace: layout.selected_workspace,
            host_layouts,
            provider_subagent: state.viewing_provider_subagent.clone(),
            composer: Draft::default(),
            drafts: BTreeMap::new(),
            new_workspace: Some({
                // Keep the message and preselection settings together without persisting the daemon's prompt.
                let mut draft = state.new_workspace.clone();
                draft.clear_profile();
                draft
            }),
            new_workspace_images: Vec::new(),
            add_project: state.add_project.open.then(|| AddProjectDraft {
                tab: state.add_project.tab,
                folder_query: state.add_project.folders.query.clone(),
                repo_query: state.add_project.repos.query.clone(),
                name: state.add_project.name.clone(),
                location: state.add_project.location.clone(),
            }),
            palette: state.command_center.open.then(|| {
                let palette = &state.command_center;
                (palette.query.clone(), palette.selected_index)
            }),
            alias: AliasDraft {
                name: state.aliases.new_name.clone(),
                expansion: state.aliases.new_expansion.clone(),
                filter: state.aliases.filter.clone(),
            },
            find_open: state.find.open,
            find_query: state.find.query.clone(),
            processes: state.process_page.clone(),
            // A pairing link holds a key, which stays out of the session file.
            settings_url: if crate::client::check_address(&state.settings_url_draft) == Ok(crate::client::Address::Secret) {
                String::new()
            } else {
                state.settings_url_draft.clone()
            },
            kept: with_memory(|m| m.values.clone()),
        }
    }

    /// Puts the view back. What needs the daemon's lists waits in `state` until they arrive.
    pub fn restore(self, ctx: &egui::Context, state: &mut AppState, dir: &Path) {
        let mut kept = self.kept;
        kept.retain(|_, value| {
            value.age = value.age.saturating_add(1);
            value.age <= MAX_AGE
        });
        with_memory(|m| {
            let scrolls = kept.keys().filter(|key| key.starts_with("scroll/"));
            m.scrolls = scrolls
                .map(|key| (key.clone(), PendingScroll::default()))
                .collect();
            m.values = kept;
            m.focus = self.focus;
        });
        ctx.set_zoom_factor(self.window.zoom.clamp(0.2, 5.0));

        state.active_view = self.view;
        state.selected_aot_screen = self.compiled_screen;
        state.focus_mode = self.focus_mode;
        state.show_left_sidebar = self.sidebar.shown;
        state.left_sidebar_width = self.sidebar.width;
        state.sidebar_navigation_height = self.sidebar.navigation_height;
        state.sidebar_grouping = self.sidebar.grouping;
        state.collapsed_groups = self.sidebar.collapsed.into_iter().collect();
        state.pinned_ids = self.sidebar.pinned.into_iter().collect();
        state.sidebar_filter = self.sidebar.filter;
        state.show_right_explorer = self.explorer.shown;
        state.right_explorer_width = self.explorer.width;
        state.explorer.active_tab = self.explorer.tab;
        with_explorer_state(explorer_view_id(), |view| {
            view.diff_mode = self.explorer.diff_mode;
        });
        state.process_page = self.processes;
        if let Some((query, selected)) = self.palette {
            state.command_center.open = true;
            state.command_center.query = query;
            state.command_center.selected_index = selected;
        }
        state.host_layouts = self.host_layouts;
        state.host_layouts.insert(
            host_key(&self.daemon_url),
            HostLayout {
                tabs: self.tabs,
                spydr_tabs: self.spydr_tabs,
                pinned_workspace_order: self.pinned_workspace_order,
                tab_order: self.tab_order,
                closed_tabs: self.closed_tabs,
                tab_groups: self.tab_groups,
                split_layout: self.split_layout,
                workspace_panels: self.workspace_panels,
                selected: self.selected,
                selected_workspace: self.selected_workspace,
            },
        );
        state.restore_layout();
        state.host_layouts.retain(|_, layout| !layout.is_blank());
        if host_key(&self.daemon_url) != host_key(&state.daemon_url) {
            return;
        }

        state.focus_set = self.sidebar.focus_set;
        state.visits = self.visits;
        state.sweep_later = self.sweep_later;
        [state.inbox_open, state.working_open, state.tools_open] = state.config.sidebar.initial_folds(self.sidebar_sections);
        state.yolo_mode = self.yolo_mode;
        state.yolo_until = self.yolo_until;
        state.expire_yolo_mode(jiff::Timestamp::now().as_second());
        state.arena.restore_pinned_workspaces(self.pinned_arena_workspaces);
        if self.view == ActiveView::Arena {
            state
                .arena
                .open_in_workspace(state.selected_workspace_id.as_deref());
        }
        state.viewing_provider_subagent = self.provider_subagent;
        state.find.open = self.find_open;
        state.find.query = self.find_query;
        state.explorer.current_cwd = self.explorer.cwd;
        state.explorer.current_path = self.explorer.path;
        state.explorer.preview_path = self.explorer.preview;
        with_explorer_state(explorer_view_id(), |view| {
            view.file_filter = self.explorer.filter;
            view.changes_layout = self.explorer.changes_layout;
            view.diff_mode = self.explorer.diff_mode;
            view.folded_later = self.explorer.folded_files;
            view.collapsed_folders = self.explorer.collapsed_folders;
        });
        if let Some(draft) = self.new_workspace {
            state.new_workspace = draft;
            state.new_workspace_images = restored_images(state, &self.new_workspace_images, dir);
        }
        if let Some(draft) = self.add_project {
            let dialog = &mut state.add_project;
            dialog.open = true;
            dialog.tab = draft.tab;
            dialog.folders.query = draft.folder_query;
            dialog.repos.query = draft.repo_query;
            dialog.name = draft.name;
            dialog.location = draft.location;
            match dialog.tab {
                AddProjectTab::Existing if !dialog.folders.query.is_empty() => {
                    dialog.folders.ask_now();
                }
                AddProjectTab::Clone => dialog.repos.ask_now(),
                _ => {}
            }
        }
        state.aliases.new_name = self.alias.name;
        state.aliases.new_expansion = self.alias.expansion;
        state.aliases.filter = self.alias.filter;
        // Earlier versions kept the address in use here.
        if !self.settings_url.is_empty() && self.settings_url != state.daemon_url {
            state.settings_url_draft = self.settings_url;
        }
        for (id, draft) in self.drafts {
            let draft = restored_draft(state, draft, dir);
            state.drafts.insert(id, draft);
        }
        let composer = restored_draft(state, self.composer, dir);
        state.composer_text = composer.text;
        state.pasted_images = composer.images;
        state.warm_restored_timelines();
    }
}

fn restored_draft(state: &mut AppState, draft: Draft, dir: &Path) -> ComposerDraft {
    ComposerDraft {
        text: draft.text,
        images: restored_images(state, &draft.images, dir),
    }
}

fn restored_images(state: &mut AppState, names: &[String], dir: &Path) -> Vec<PastedImage> {
    let mut images = Vec::with_capacity(names.len());
    for name in names {
        match std::fs::read(image_dir(dir).join(name)) {
            Ok(png) => {
                let id = state.next_pasted_image_id;
                if let Some(image) = crate::clipboard::pasted_image_from_encoded_bytes(id, png, true) {
                    images.push(image);
                    state.next_pasted_image_id += 1;
                }
            }
            Err(err) => log::warn!("lost the pasted image {name}: {err}"),
        }
    }
    images
}

// ---------------------------------------------------------------------------
// Saving
// ---------------------------------------------------------------------------

/// The private settings and state directory, normally `~/.hexu/ui`.
#[cfg(not(target_os = "android"))]
pub fn state_dir() -> Option<PathBuf> {
    let user = crate::plugins::real_user_home();
    Some(crate::paseo_home::hexu_home(&user).join("ui")).filter(|dir| dir.is_absolute())
}

#[cfg(target_os = "android")]
pub fn state_dir() -> Option<PathBuf> {
    crate::android::state_dir()
}

fn image_dir(dir: &Path) -> PathBuf {
    dir.join("images")
}

/// Minimum quiet time after typing/scrolling before periodic background session capture runs.
const INPUT_QUIET: Duration = Duration::from_millis(500);
/// Upper bound on how long continuous input may defer a periodic background session save.
const MAX_DEFER: Duration = Duration::from_secs(10);

struct AsyncSessionJob {
    dir: PathBuf,
    session: Session,
    images: Vec<(u64, std::sync::Arc<[u8]>)>,
    composer_text: String,
    composer_image_ids: Vec<u64>,
    new_workspace_image_ids: Vec<u64>,
    drafts: Vec<(String, String, Vec<u64>)>,
}

#[derive(Default)]
struct SaveSlot {
    pending: Option<AsyncSessionJob>,
    stopped: bool,
}

struct AsyncSessionWriter {
    worker: Option<std::thread::JoinHandle<SavedDrafts>>,
    slot: std::sync::Arc<(std::sync::Mutex<SaveSlot>, std::sync::Condvar)>,
}

type SavedDrafts = (
    BTreeMap<u64, String>,
    std::collections::BTreeSet<String>,
    std::collections::HashSet<String>,
);

impl AsyncSessionWriter {
    fn spawn(
        mut known_images: BTreeMap<u64, String>,
        mut known_drafts: std::collections::BTreeSet<String>,
        mut owned_images: std::collections::HashSet<String>,
    ) -> Self {
        let slot = std::sync::Arc::new((
            std::sync::Mutex::new(SaveSlot::default()),
            std::sync::Condvar::new(),
        ));
        let worker_slot = std::sync::Arc::clone(&slot);
        let worker = std::thread::Builder::new()
            .name("hexu-session-save".into())
            .spawn(move || {
                crate::perf::make_thread_idle();
                let mut written = String::new();
                let mut failed = false;
                let (lock, cvar) = &*worker_slot;
                let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    while guard.pending.is_none() && !guard.stopped {
                        guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                    }
                    if guard.stopped {
                        return (known_images, known_drafts, owned_images);
                    }
                    let Some(mut job) = guard.pending.take() else {
                        continue;
                    };
                    drop(guard);
                    match write_async_job(
                        &mut job,
                        &mut known_images,
                        &mut known_drafts,
                        &mut owned_images,
                        &mut written,
                    ) {
                        Ok(()) => failed = false,
                        Err(err) if !failed => {
                            failed = true;
                            log::warn!(
                                "could not save the session to {}: {err}",
                                job.dir.display()
                            );
                        }
                        Err(_) => {}
                    }
                    guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                }
            });
        Self { slot, worker: worker.ok() }
    }

    fn enqueue(&self, job: AsyncSessionJob) {
        let (lock, cvar) = &*self.slot;
        // Skip this tick while the background thread still writes: the UI thread must never wait on
        // a worker mutex.
        if let Ok(mut guard) = lock.try_lock() {
            guard.pending = Some(job);
            cvar.notify_one();
        }
    }
}

impl AsyncSessionWriter {
    fn finish(&mut self) -> Option<SavedDrafts> {
        let (lock, cvar) = &*self.slot;
        lock.lock().unwrap_or_else(|e| e.into_inner()).stopped = true;
        cvar.notify_one();
        self.worker.take()?.join().ok()
    }
}

impl Drop for AsyncSessionWriter {
    fn drop(&mut self) {
        if self.worker.is_some() {
            self.finish();
        }
    }
}

fn merge_session_with_disk(
    dir: &Path,
    session: &mut Session,
    known_drafts: &std::collections::BTreeSet<String>,
) {
    if let Ok(bytes) = std::fs::read(dir.join("session.json"))
        && let Ok(disk) = serde_json::from_slice::<Session>(&bytes)
    {
        // Preserve drafts added by another hexu-ui window since our last write.
        for (id, draft) in disk.drafts {
            if !session.drafts.contains_key(&id) && !known_drafts.contains(&id) {
                session.drafts.insert(id, draft);
            }
        }
        // Preserve host layouts for other hosts saved by another window.
        for (host, layout) in disk.host_layouts {
            session.host_layouts.entry(host).or_insert(layout);
        }
    }
}

fn collect_session_image_names(
    session: &Session,
    extra: &BTreeMap<u64, String>,
) -> std::collections::HashSet<String> {
    let mut keep: std::collections::HashSet<String> = extra.values().cloned().collect();
    keep.extend(session.composer.images.iter().cloned());
    keep.extend(session.new_workspace_images.iter().cloned());
    for draft in session.drafts.values() {
        keep.extend(draft.images.iter().cloned());
    }
    keep
}

fn write_async_job(
    job: &mut AsyncSessionJob,
    known_images: &mut BTreeMap<u64, String>,
    known_drafts: &mut std::collections::BTreeSet<String>,
    owned_images: &mut std::collections::HashSet<String>,
    written: &mut String,
) -> io::Result<()> {
    let _lock = lock_private(&job.dir, ".session.lock")?;
    let images = job.images.iter().map(|(id, bytes)| (*id, &**bytes));
    let new_images = write_images(&job.dir, images, known_images, owned_images)?;
    let resolve_ids = |ids: &[u64]| -> Vec<String> {
        ids.iter()
            .filter_map(|id| new_images.get(id).cloned())
            .collect()
    };
    job.session.new_workspace_images = resolve_ids(&job.new_workspace_image_ids);
    job.session.composer = Draft {
        text: std::mem::take(&mut job.composer_text),
        images: resolve_ids(&job.composer_image_ids),
    };
    job.session.drafts = job
        .drafts
        .drain(..)
        .map(|(id, text, img_ids)| {
            (
                id,
                Draft {
                    text,
                    images: resolve_ids(&img_ids),
                },
            )
        })
        .collect();
    let own = job.session.drafts.keys().cloned().collect();
    merge_session_with_disk(&job.dir, &mut job.session, known_drafts);
    let json = serde_json::to_string(&job.session)?;
    if json != *written {
        write_private(&job.dir, "session.json", json.as_bytes())?;
        *written = json;
        let keep = collect_session_image_names(&job.session, &new_images);
        remove_unused_images(&job.dir, owned_images, &keep);
    }
    *known_images = new_images;
    *known_drafts = own;
    Ok(())
}

/// Stores the images of all drafts. Returns their file names by image id.
fn write_images<'a>(
    dir: &Path,
    images: impl Iterator<Item = (u64, &'a [u8])>,
    known: &BTreeMap<u64, String>,
    owned: &mut std::collections::HashSet<String>,
) -> io::Result<BTreeMap<u64, String>> {
    let dir = image_dir(dir);
    let mut names = BTreeMap::new();
    for (id, bytes) in images {
        let name = match known.get(&id) {
            Some(name) => name.clone(),
            None => format!("{:016x}.png", fnv_bytes(FNV_OFFSET, bytes)),
        };
        if !dir.join(&name).exists() {
            write_private(&dir, &name, bytes)?;
            owned.insert(name.clone());
        }
        names.insert(id, name);
    }
    Ok(names)
}

/// Removes the files of images that are gone. Only for after `session.json` was replaced: the one
/// before still names them.
fn remove_unused_images(
    dir: &Path,
    owned: &mut std::collections::HashSet<String>,
    used: &std::collections::HashSet<String>,
) {
    let folder = image_dir(dir);
    owned.retain(|name| {
        used.contains(name)
            || matches!(std::fs::remove_file(folder.join(name)), Err(e) if e.kind() != io::ErrorKind::NotFound)
    });
}

/// Writes the session when it changed.
pub struct SessionKeeper {
    dir: PathBuf,
    checked: Instant,
    last_input: Instant,
    written: String,
    window: WindowView,
    /// Pasted image files by image ID.
    images: BTreeMap<u64, String>,
    owned_images: std::collections::HashSet<String>,
    /// Draft keys known to this window (used for multi-window merge).
    known_drafts: std::collections::BTreeSet<String>,
    failed: bool,
    async_writer: Option<AsyncSessionWriter>,
}

impl SessionKeeper {
    pub fn new(dir: PathBuf, window: WindowView) -> Self {
        let now = Instant::now();
        Self {
            dir,
            checked: now,
            last_input: now,
            written: String::new(),
            window,
            images: BTreeMap::new(),
            owned_images: std::collections::HashSet::new(),
            known_drafts: std::collections::BTreeSet::new(),
            failed: false,
            async_writer: None,
        }
    }

    pub fn seed_drafts(&mut self, state: &AppState) {
        self.known_drafts = state.drafts.keys().cloned().collect();
    }

    /// Saves at most once per [`SAVE_INTERVAL`] on an idle-priority background thread, deferred
    /// briefly while the user is actively typing, clicking, or scrolling so UI frames never stall.
    pub fn tick(&mut self, ctx: &egui::Context, state: &AppState) {
        let busy = state.scrolling.is_active()
            || ctx.input(|i| !i.events.is_empty() || i.pointer.any_down());
        if busy {
            self.last_input = Instant::now();
        }
        let age = self.checked.elapsed();
        let quiet = self.last_input.elapsed();
        if age < SAVE_INTERVAL {
            ctx.request_repaint_after(SAVE_INTERVAL - age);
            return;
        }
        if quiet < INPUT_QUIET && age < MAX_DEFER {
            ctx.request_repaint_after(INPUT_QUIET - quiet);
            return;
        }
        self.checked = Instant::now();
        let session = Session::capture(ctx, state, self.window);
        self.window = session.window;
        let mut images = Vec::new();
        for img in state
            .drafts
            .values()
            .flat_map(|d| &d.images)
            .chain(&state.pasted_images)
            .chain(&state.new_workspace_images)
        {
            images.push((img.id, std::sync::Arc::clone(&img.png_bytes)));
        }
        let composer_image_ids = state.pasted_images.iter().map(|i| i.id).collect();
        let drafts = state
            .drafts
            .iter()
            .map(|(id, d)| (id.clone(), d.text.clone(), d.images.iter().map(|i| i.id).collect()))
            .collect();
        let writer = self.async_writer.get_or_insert_with(|| {
            AsyncSessionWriter::spawn(
                self.images.clone(),
                self.known_drafts.clone(),
                self.owned_images.clone(),
            )
        });
        writer.enqueue(AsyncSessionJob {
            dir: self.dir.clone(),
            session,
            images,
            composer_text: state.composer_text.clone(),
            composer_image_ids,
            new_workspace_image_ids: state.new_workspace_images.iter().map(|i| i.id).collect(),
            drafts,
        });
    }

    pub fn save(&mut self, ctx: &egui::Context, state: &AppState) {
        self.checked = Instant::now();
        // Finish any in-flight write before replacing it with the final snapshot.
        if let Some(mut writer) = self.async_writer.take() {
            self.written.clear();
            if let Some((images, drafts, owned)) = writer.finish() {
                self.owned_images = owned;
                self.images = images;
                self.known_drafts = drafts;
            }
        }
        let mut session = Session::capture(ctx, state, self.window);
        self.window = session.window;
        match self.write(&mut session, state) {
            Ok(()) => self.failed = false,
            Err(err) if !self.failed => {
                self.failed = true;
                log::warn!("could not save the session to {}: {err}", self.dir.display());
            }
            Err(_) => {}
        }
    }

    fn write(&mut self, session: &mut Session, state: &AppState) -> io::Result<()> {
        let _lock = lock_private(&self.dir, ".session.lock")?;
        let drafts = state.drafts.values().map(|draft| &draft.images);
        let used: Vec<_> = drafts
            .chain([&state.pasted_images, &state.new_workspace_images])
            .flatten()
            .collect();
        let images = used.iter().map(|image| (image.id, &*image.png_bytes));
        let new_images = write_images(&self.dir, images, &self.images, &mut self.owned_images)?;
        let names = |images: &[PastedImage]| {
            images
                .iter()
                .filter_map(|image| new_images.get(&image.id).cloned())
                .collect()
        };
        session.composer = Draft {
            text: state.composer_text.clone(),
            images: names(&state.pasted_images),
        };
        session.new_workspace_images = names(&state.new_workspace_images);
        session.drafts = state
            .drafts
            .iter()
            .map(|(id, kept)| (id.clone(), Draft { text: kept.text.clone(), images: names(&kept.images) }))
            .collect();

        let own = session.drafts.keys().cloned().collect();
        merge_session_with_disk(&self.dir, session, &self.known_drafts);
        let json = serde_json::to_string(session)?;
        if json != self.written {
            write_private(&self.dir, "session.json", json.as_bytes())?;
            self.written = json;
            let keep = collect_session_image_names(session, &new_images);
            remove_unused_images(&self.dir, &mut self.owned_images, &keep);
        }
        self.images = new_images;
        self.known_drafts = own;
        Ok(())
    }
}

/// Acquires an exclusive advisory OS lock on `dir/name` (mode `0o600`).
pub(crate) fn lock_private(dir: &Path, name: &str) -> io::Result<std::fs::File> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).truncate(false).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let file = opts.open(dir.join(name))?;
    file.lock()?;
    Ok(file)
}

/// Replaces `dir/name` in one step, readable by the user only. A crash or a power cut leaves the old
/// file or the new one. Waits for the disk, so it is not for the UI thread.
pub(crate) fn write_private(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let temporary = write_beside(&dir.join(name), bytes, 0o600)?;
    std::fs::rename(&temporary, dir.join(name)).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })?;
    #[cfg(unix)]
    if let Ok(folder) = std::fs::File::open(dir) {
        let _ = folder.sync_all();
    }
    Ok(())
}

/// Writes `bytes` to a new file next to `path`, on disk when this returns.
pub(crate) fn write_beside(path: &Path, bytes: &[u8], mode: u32) -> io::Result<PathBuf> {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let base_name = path.file_name().unwrap_or_default();
    let mut attempt = 0;
    let (temporary, mut file) = loop {
        let mut name = base_name.to_owned();
        name.push(format!(".{}-{}.tmp", crate::host::instance(), COUNT.fetch_add(1, Ordering::Relaxed)));
        let temporary = path.with_file_name(name);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
        #[cfg(not(unix))]
        let _ = mode;
        match options.open(&temporary) {
            Ok(file) => break (temporary, file),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists && attempt < 16 => {
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    };
    let written = file.write_all(bytes).and_then(|()| {
        // Without it a power cut can leave the new name on an empty file.
        file.sync_all()
    });
    if let Err(err) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(err);
    }
    Ok(temporary)
}

/// Moves a file that cannot be read to `….broken`, because the next save would replace it.
pub(crate) fn set_aside(path: &Path, reason: &dyn std::fmt::Display) {
    let mut broken = path.as_os_str().to_owned();
    broken.push(".broken");
    let broken = PathBuf::from(broken);
    log::warn!("could not read {}, moving it to {}: {reason}", path.display(), broken.display());
    if let Err(err) = std::fs::rename(path, &broken) {
        log::warn!("could not move {}: {err}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::state::OnAgents;
    use crate::theme::ThemeKind;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let name = format!("hexu-ui-{name}-{}", std::process::id());
            Self(std::env::temp_dir().join(name))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn state() -> AppState {
        AppState::new(
            "ws://127.0.0.1:1/ws".into(),
            None,
            ThemeKind::PaseoDark,
            fastframe_text::detect(),
            None,
            AppConfig::default(),
        )
    }

    fn png() -> Vec<u8> {
        let mut png = io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(3, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("png");
        png.into_inner()
    }

    #[test]
    fn pinned_workspace_order_round_trips_for_each_daemon() {
        let dir = TempDir::new("pinned-workspace-order");
        let ctx = egui::Context::default();
        let mut before = state();
        let local = before.daemon_url.clone();
        let remote = "ws://another-host:6767/ws";
        let local_order = [("same-id".into(), (1, Some("local-pin".into())))].into();
        let remote_order = [("same-id".into(), (0, Some("remote-pin".into())))].into();
        before.pinned_workspace_order = local_order;
        before.host_layouts.insert(host_key(remote), HostLayout {
            pinned_workspace_order: remote_order,
            ..HostLayout::default()
        });
        SessionKeeper::new(dir.0.clone(), WindowView::default()).save(&ctx, &before);

        let mut after = state();
        Session::load(&dir.0).restore(&ctx, &mut after, &dir.0);
        assert_eq!(after.pinned_workspace_order, before.pinned_workspace_order);
        after.keep_layout();
        after.clear_host_state();
        after.daemon_url = remote.into();
        after.restore_layout();
        assert_eq!(after.pinned_workspace_order, before.host_layouts[&host_key(remote)].pinned_workspace_order);
        assert_eq!(after.host_layouts[&host_key(&local)].pinned_workspace_order, before.pinned_workspace_order);

        let legacy: Session = serde_json::from_value(serde_json::json!({
            "daemonUrl": local,
            "hostLayouts": { (host_key(remote)): { "tabs": ["a"] } },
            "unknownFutureField": 1
        })).unwrap();
        assert!(legacy.pinned_workspace_order.is_empty());
        assert!(legacy.host_layouts[&host_key(remote)].pinned_workspace_order.is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.0.join("session.json")).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn vibe_mode_preserves_yolo_mode_across_restart() {
        let dir = TempDir::new("vibe-yolo");
        let ctx = egui::Context::default();
        let mut before = state();
        before.enter_vibe_mode(&ctx);
        assert!(!before.yolo_mode);
        SessionKeeper::new(dir.0.clone(), WindowView::default()).save(&ctx, &before);

        let mut after = state();
        Session::load(&dir.0).restore(&ctx, &mut after, &dir.0);
        assert!(!after.yolo_mode && !after.vibe.active);

        before.enable_yolo_mode();
        SessionKeeper::new(dir.0.clone(), WindowView::default()).save(&ctx, &before);
        let mut after = state();
        Session::load(&dir.0).restore(&ctx, &mut after, &dir.0);
        assert!(after.yolo_mode && !after.vibe.active);
    }

    #[test]
    fn the_time_limit_of_yolo_mode_survives_a_restart_and_ends_it() {
        let dir = TempDir::new("yolo-limit");
        let ctx = egui::Context::default();
        let mut before = state();
        before.enable_yolo_mode_for(Some(15));
        let until = before.yolo_until;
        let restart = |before: &AppState| {
            SessionKeeper::new(dir.0.clone(), WindowView::default()).save(&ctx, before);
            let mut after = state();
            Session::load(&dir.0).restore(&ctx, &mut after, &dir.0);
            after
        };
        let after = restart(&before);
        assert!(after.yolo_mode && after.yolo_until == until && until.is_some());
        before.yolo_until = Some(1);
        assert!(!restart(&before).yolo_mode, "it ended while the app was closed");
    }

    #[test]
    fn first_message_images_survive_restart_separately_from_the_chat() {
        let dir = TempDir::new("first-message");
        let ctx = egui::Context::default();
        let mut before = state();
        before.attach_image_bytes(png(), true);
        before.active_view = ActiveView::NewWorkspace;
        let image = egui::ColorImage::new([1, 1], vec![egui::Color32::GREEN]);
        let id = before.next_pasted_image_id;
        before.paste_images([crate::clipboard::pasted_image_from_color_image(id, &image).unwrap()]);
        let mut keeper = SessionKeeper::new(dir.0.clone(), WindowView::default());
        keeper.save(&ctx, &before);
        let mut after = state();
        Session::load(&dir.0).restore(&ctx, &mut after, &dir.0);
        assert_eq!(after.new_workspace_images[0].png_bytes, before.new_workspace_images[0].png_bytes);
        assert_eq!(after.pasted_images[0].png_bytes, before.pasted_images[0].png_bytes);
        assert_ne!(after.pasted_images[0].id, after.new_workspace_images[0].id);
        assert_eq!(after.next_pasted_image_id, 3);
    }

    #[test]
    fn closed_tabs_stay_closed_when_reentering_a_restored_workspace() {
        let dir = TempDir::new("closed-tabs");
        let ctx = egui::Context::default();
        let mut before = state();
        let mut keeper = SessionKeeper::new(dir.0.clone(), WindowView::default());
        keeper.checked -= MAX_DEFER;
        keeper.tick(&ctx, &before);
        assert!(keeper.async_writer.is_some());
        before.close_tab("new");
        keeper.save(&ctx, &before);
        assert!(keeper.async_writer.is_none());

        let mut after = state();
        Session::load(&dir.0).restore(&ctx, &mut after, &dir.0);
        for (id, day) in [("old", "01"), ("new", "02")] {
            let snapshot = crate::protocol::AgentSnapshot {
                id: id.into(),
                workspace_id: Some("ws".into()),
                updated_at: Some(format!("2026-12-{day}T10:00:00Z")),
                ..Default::default()
            };
            after.agents.insert(id.into(), crate::state::AgentEntry::from_snapshot(snapshot, None));
        }
        after.rebuild_sorted_agents();
        after.rebuild_sorted_workspaces();
        after.select_workspace("ws".into());
        assert_eq!(after.selected_agent_id.as_deref(), Some("old"));
        after.close_tab("old");
        after.select_workspace("ws".into());
        assert!(after.selected_agent_id.is_none());
        after.reopen_tabs("ws".into());
        assert_eq!(after.selected_agent_id.as_deref(), Some("new"));
    }

    #[test]
    fn sidebar_split_restores_from_session_and_can_be_cleared() {
        let dir = TempDir::new("sidebar-split");
        let ctx = egui::Context::default();
        let mut state = state();
        write_private(&dir.0, "session.json", br#"{"sidebar":{"width":320}}"#).unwrap();
        Session::load(&dir.0).restore(&ctx, &mut state, &dir.0);
        assert_eq!(state.left_sidebar_width, 320.0);
        assert_eq!(state.sidebar_navigation_height, None);

        let mut keeper = SessionKeeper::new(dir.0.clone(), WindowView::default());
        for height in [Some(184.0), None] {
            state.sidebar_navigation_height = height;
            keeper.save(&ctx, &state);
            state.sidebar_navigation_height = Some(400.0);
            Session::load(&dir.0).restore(&ctx, &mut state, &dir.0);
            assert_eq!(state.sidebar_navigation_height, height);
        }
    }

    #[test]
    fn a_view_comes_back() {
        let dir = TempDir::new("round-trip");
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().outer_rect = Some(
            egui::Rect::from_min_size(egui::pos2(80.0, 100.0), egui::vec2(1280.0, 820.0)),
        );
        ctx.run_ui(input, |_| {}).textures_delta.clear();
        let mut before = state();
        before.active_view = ActiveView::Aliases;
        before.yolo_mode = true;
        before.selected_aot_screen = Some(("paseo-alias".into(), "aliases".into()));
        before.sidebar_grouping = SidebarGrouping::ByStatus;
        before.sidebar_filter = "check".into();
        before.focus_set = Some("Holiday".into());
        before.visits.note("w", 7);
        before.sweep_later.insert("w".into(), 9);
        before.pinned_ids.insert("b".into());
        before.left_sidebar_width = 333.0;
        before.open_tabs = vec!["a".into(), "b".into()];
        before.closed_tabs.insert("c".into());
        before.selected_agent_id = Some("b".into());
        before.viewing_provider_subagent = Some(("b".into(), "s".into()));
        before.composer_text = "half a thought".into();
        before.attach_image_bytes(png(), true);
        let draft = ComposerDraft {
            text: "other".into(),
            images: Vec::new(),
        };
        before.drafts.insert("a".into(), draft);
        before.explorer.current_path = "src".into();
        before.find.open = true;
        before.find.query = "needle".into();
        before.add_project.open = true;
        before.add_project.tab = AddProjectTab::Clone;
        before.add_project.repos.query = "example/repo".into();
        before.add_project.location = "/projects".into();
        remember("open/1", true);
        before.spydr_tabs.insert("w".into());
        before.arena.open_in_workspace(Some("w"));
        let arena = before.arena.session_mut(Some("w"));
        arena.choices[2] = crate::arena::ModelChoice { provider: "claude".into(), model: Some("opus".into()), thinking_option_id: None };
        arena.sound_enabled = true;
        arena.remember_setup();
        let mut keeper = SessionKeeper::new(dir.0.clone(), WindowView::default());
        keeper.save(&ctx, &before);
        forget("open/1");
        forget(crate::arena::SETUP_KEY);

        let mut after = state();
        let saved = Session::load(&dir.0);
        assert_eq!(saved.window.position, Some([80.0, 100.0]));
        saved.restore(&ctx, &mut after, &dir.0);
        assert_eq!(after.active_view, ActiveView::Aliases);
        assert!(after.yolo_mode);
        assert_eq!(after.selected_aot_screen, before.selected_aot_screen);
        assert_eq!(after.sidebar_grouping, SidebarGrouping::ByStatus);
        assert_eq!(after.sidebar_filter, "check");
        assert_eq!(after.focus_set, before.focus_set);
        assert_eq!(after.visits.latest().collect::<Vec<_>>(), ["w"]);
        assert_eq!(after.sweep_later, before.sweep_later);
        assert_eq!(after.pinned_ids, before.pinned_ids);
        assert_eq!(after.left_sidebar_width, 333.0);
        assert_eq!(after.open_tabs, before.open_tabs);
        assert_eq!(after.closed_tabs, before.closed_tabs);
        assert_eq!(after.selected_agent_id, before.selected_agent_id);
        assert_eq!(after.viewing_provider_subagent, before.viewing_provider_subagent);
        assert_eq!(after.composer_text, "half a thought");
        assert_eq!(after.pasted_images[0].png_bytes, before.pasted_images[0].png_bytes);
        assert_eq!((after.pasted_images[0].width, after.pasted_images[0].height), (3, 2));
        assert_eq!(after.drafts["a"].text, "other");
        assert_eq!(after.explorer.current_path, "src");
        assert!(after.find.open);
        assert_eq!(after.find.query, "needle");
        assert!(after.add_project.open);
        assert_eq!(after.add_project.tab, AddProjectTab::Clone);
        assert_eq!(after.add_project.repos.query, "example/repo");
        assert_eq!(after.add_project.location, "/projects");
        assert!(after.add_project.repos.is_pending());
        assert_eq!(after.on_agents, OnAgents::RestoreView);
        assert_eq!(recall("open/1"), Some(true));
        let [arena, restored] = [&before, &after].map(|state| state.arena.session(Some("w")));
        assert!(after.spydr_tabs.contains("w"));
        assert!(after.arena.is_pinned_to("w") && restored.sound_enabled);
        assert_eq!(restored.choices, arena.choices);

        // The file of a removed image goes with it.
        after.pasted_images.clear();
        keeper.save(&ctx, &after);
        assert_eq!(
            std::fs::read_dir(image_dir(&dir.0))
                .expect("images")
                .count(),
            0
        );
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_the_session() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TempDir::new("mode");
        write_private(&dir.0, "session.json", b"{}").expect("write");
        let meta = std::fs::metadata(dir.0.join("session.json")).expect("metadata");
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn another_daemon_gets_the_layout_without_the_tabs() {
        let dir = TempDir::new("other-daemon");
        let ctx = egui::Context::default();
        let mut before = state();
        before.show_left_sidebar = false;
        before.yolo_mode = true;
        before.open_tabs = vec!["a".into()];
        SessionKeeper::new(dir.0.clone(), WindowView::default()).save(&ctx, &before);
        let mut after = state();
        after.daemon_url = "ws://other/ws".into();
        Session::load(&dir.0).restore(&ctx, &mut after, &dir.0);
        assert!(!after.show_left_sidebar);
        assert!(!after.yolo_mode);
        assert!(after.open_tabs.is_empty());
        assert_eq!(after.on_agents, OnAgents::OpenFirst);
    }

    #[test]
    fn the_tab_groups_of_every_daemon_come_back() {
        let dir = TempDir::new("daemon-layouts");
        let ctx = egui::Context::default();
        let relay = "wss://relay.example/ws?serverId=srv";
        let mut before = state();
        before.config.daemon_url.clone_from(&before.daemon_url);
        before.open_tabs = vec!["a".into()];
        before.tab_groups.create_group(Some("a".into()), Some("Local".into()));
        before.host_layouts.insert(
            host_key("ws://other/ws"),
            HostLayout { tabs: vec!["b".into()], ..HostLayout::default() },
        );
        before.connect_to(relay.into(), None);
        before.open_tabs = vec!["r".into()];
        SessionKeeper::new(dir.0.clone(), WindowView::default()).save(&ctx, &before);

        // The next start opens the daemon that may be remembered, here by its other address.
        let mut after = state();
        after.daemon_url = "ws://localhost:1/ws".into();
        Session::load(&dir.0).restore(&ctx, &mut after, &dir.0);
        assert_eq!(after.open_tabs, ["a"]);
        assert_eq!(after.tab_groups.group_of("a").map(|group| group.name.as_str()), Some("Local"));
        assert_eq!(after.on_agents, OnAgents::RestoreView);
        assert_eq!(after.host_layouts[&host_key("ws://other/ws")].tabs, ["b"]);
        assert_eq!(after.host_layouts[&host_key(relay)].tabs, ["r"]);

        // Another daemon finds its own.
        let mut other = state();
        other.daemon_url = "ws://other/ws".into();
        Session::load(&dir.0).restore(&ctx, &mut other, &dir.0);
        assert_eq!(other.open_tabs, ["b"]);
        assert!(other.tab_groups.groups.is_empty());
        assert_eq!(other.host_layouts[&host_key("ws://127.0.0.1:1/ws")].tabs, ["a"]);
    }

    #[test]
    fn what_cannot_be_read_falls_back_by_itself() {
        let dir = TempDir::new("lenient");
        let session = |json: &[u8]| {
            write_private(&dir.0, "session.json", json).expect("write");
            Session::load(&dir.0)
        };
        let partly = session(
            br#"{"view": "Hologram", "tabs": ["a"], "sidebar": {"width": 300, "grouping": "ByMoon"}}"#,
        );
        assert_eq!(partly.view, ActiveView::Conversation);
        assert_eq!(partly.tabs, ["a"]);
        assert!(partly.sidebar.shown);
        assert_eq!(partly.sidebar.width, 300.0);
        assert_eq!(partly.sidebar.grouping, SidebarGrouping::ByProject);
        assert!(session(b"{\"tabs\": [").tabs.is_empty());
        let broken = std::fs::read(dir.0.join("session.json.broken")).expect("a copy is kept");
        assert_eq!(broken, b"{\"tabs\": [");
    }

    #[test]
    fn a_failed_save_keeps_the_images_of_the_session_before() {
        let dir = TempDir::new("image-order");
        let ctx = egui::Context::default();
        let images = image_dir(&dir.0);
        write_private(&images, "old.png", b"old").expect("write");
        // A folder in its place, so that the session cannot be replaced.
        std::fs::create_dir_all(dir.0.join("session.json/in the way")).expect("folder");
        let keeper = || SessionKeeper {
            owned_images: std::collections::HashSet::from(["old.png".into()]),
            ..SessionKeeper::new(dir.0.clone(), WindowView::default())
        };
        keeper().save(&ctx, &state());
        assert!(images.join("old.png").exists());

        let mut job = AsyncSessionJob {
            dir: dir.0.clone(),
            session: Session::default(),
            images: Vec::new(),
            composer_text: String::new(),
            composer_image_ids: Vec::new(),
            new_workspace_image_ids: Vec::new(),
            drafts: Vec::new(),
        };
        let mut known = BTreeMap::from([(0, "old.png".to_owned())]);
        let mut known_drafts = std::collections::BTreeSet::new();
        let mut owned = std::collections::HashSet::from(["old.png".into()]);
        write_async_job(
            &mut job,
            &mut known,
            &mut known_drafts,
            &mut owned,
            &mut String::new(),
        )
        .unwrap_err();
        assert!(images.join("old.png").exists());

        std::fs::remove_dir_all(dir.0.join("session.json")).expect("remove");
        keeper().save(&ctx, &state());
        assert!(!images.join("old.png").exists());
    }

    #[test]
    fn final_save_uses_draft_keys_loaded_by_the_worker() {
        let dir = TempDir::new("worker-draft-keys");
        let ctx = egui::Context::default();
        let mut app = state();
        app.drafts.insert(
            "sent".into(),
            ComposerDraft {
                text: "sent".into(),
                images: vec![],
            },
        );
        let mut writer = SessionKeeper::new(dir.0.clone(), WindowView::default());
        writer.save(&ctx, &app);
        let mut restored = state();
        Session::load(&dir.0).restore(&ctx, &mut restored, &dir.0);
        let mut keeper = SessionKeeper::new(dir.0.clone(), WindowView::default());
        keeper.seed_drafts(&restored);
        keeper.checked -= MAX_DEFER;
        keeper.tick(&ctx, &restored);
        restored.drafts.remove("sent");
        keeper.save(&ctx, &restored);
        assert!(!Session::load(&dir.0).drafts.contains_key("sent"));
    }

    #[test]
    fn a_missing_image_is_rewritten_with_unchanged_draft_ids() {
        let dir = TempDir::new("missing-image");
        let ctx = egui::Context::default();
        let mut app = state();
        let bytes = png();
        app.attach_image_bytes(bytes.clone(), true);
        let mut keeper = SessionKeeper::new(dir.0.clone(), WindowView::default());
        keeper.save(&ctx, &app);
        let name = &Session::load(&dir.0).composer.images[0];
        let path = image_dir(&dir.0).join(name);
        std::fs::remove_file(&path).unwrap();
        keeper.save(&ctx, &app);
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }

    #[test]
    fn values_nobody_asks_for_are_dropped_in_the_end() {
        let ctx = egui::Context::default();
        let kept = |age| Kept {
            value: true.into(),
            age,
        };
        let session = Session {
            kept: BTreeMap::from([("old".into(), kept(MAX_AGE)), ("new".into(), kept(0))]),
            ..Session::default()
        };
        session.restore(&ctx, &mut state(), Path::new("/nonexistent"));
        assert_eq!(recall::<bool>("old"), None);
        assert_eq!(recall("new"), Some(true));
    }

    #[test]
    fn a_scroll_area_waits_for_its_content() {
        let ctx = egui::Context::default();
        let session = Session {
            kept: BTreeMap::from([(
                "scroll/list".to_owned(),
                Kept {
                    value: serde_json::json!([0.0, 400.0]),
                    age: 0,
                },
            )]),
            ..Session::default()
        };
        session.restore(&ctx, &mut state(), Path::new("/nonexistent"));
        let offset_with = |height: f32| {
            let mut offset = 0.0;
            for _ in 0..2 {
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    let area = ScrollArea::vertical().max_height(100.0);
                    let output = kept_scroll(ui, "list", area, |ui, area| {
                        area.show(ui, |ui| ui.allocate_space(Vec2::new(10.0, height)))
                    });
                    offset = output.state.clamped_offset().y;
                });
                output.textures_delta.clear();
            }
            offset
        };
        assert_eq!(offset_with(50.0), 0.0);
        assert_eq!(recall("scroll/list"), Some([0.0, 400.0]));
        assert_eq!(offset_with(2_000.0), 400.0);
        // From here on the position is the user's.
        assert_eq!(offset_with(300.0), 200.0);
        assert_eq!(offset_with(2_000.0), 200.0);
    }

    #[test]
    fn two_windows_saving_sessions_preserve_each_others_drafts_and_images() {
        let dir = TempDir::new("two-windows-session");
        let ctx = egui::Context::default();
        let img_a = PastedImage {
            id: 1,
            png_bytes: std::sync::Arc::from(b"png-a".as_slice()),
            base64_png: String::new(),
            width: 1,
            height: 1,
            uri: String::new(),
        };
        let img_b = PastedImage {
            id: 2,
            png_bytes: std::sync::Arc::from(b"png-b".as_slice()),
            base64_png: String::new(),
            width: 1,
            height: 1,
            uri: String::new(),
        };

        let mut s1 = state();
        s1.drafts.insert(
            "agent-a".into(),
            ComposerDraft {
                text: "draft from window 1".into(),
                images: vec![img_a],
            },
        );
        let mut s2 = state();
        s2.drafts.insert(
            "agent-b".into(),
            ComposerDraft {
                text: "draft from window 2".into(),
                images: vec![img_b],
            },
        );

        let mut k1 = SessionKeeper::new(dir.0.clone(), WindowView::default());
        let mut k2 = SessionKeeper::new(dir.0.clone(), WindowView::default());
        k1.save(&ctx, &s1);
        k2.save(&ctx, &s2);
        k1.save(&ctx, &s1);
        k2.save(&ctx, &s2);

        let saved: Session =
            serde_json::from_slice(&std::fs::read(dir.0.join("session.json")).unwrap()).unwrap();
        assert_eq!(saved.drafts["agent-a"].text, "draft from window 1");
        assert_eq!(saved.drafts["agent-b"].text, "draft from window 2");
        let imgs = image_dir(&dir.0);
        assert!(imgs.join(&saved.drafts["agent-a"].images[0]).exists());
        assert!(imgs.join(&saved.drafts["agent-b"].images[0]).exists());
    }
}
