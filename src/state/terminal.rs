use super::{ActiveView, AppState, ConnectionState, ExplorerTab};
use crate::client::{TerminalSlot, UiCommand};
use crate::protocol::TerminalInfo;
use crate::tabs_layout::PaneContent;
use std::collections::{HashMap, HashSet, VecDeque};
use crate::time::{Duration, Instant};

/// Maximum bytes buffered per terminal while temporarily disconnected (4 KiB).
pub const MAX_PENDING_TERMINAL_INPUT_BYTES: usize = 4096;
/// Maximum age of buffered keystrokes while reconnecting (30 seconds).
pub const MAX_PENDING_TERMINAL_INPUT_AGE: Duration = Duration::from_secs(30);

/// Last acknowledged byte position in the daemon's per-terminal output stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalStreamCursor {
    pub epoch: String,
    pub offset: u64,
    /// Bytes of synthetic `replayPreamble` still expected before raw PTY output bytes resume.
    pub pending_preamble_bytes: u64,
}

impl TerminalStreamCursor {
    pub fn advance(&mut self, frame_len: usize) {
        let len = frame_len as u64;
        let skip = self.pending_preamble_bytes.min(len);
        self.pending_preamble_bytes -= skip;
        self.offset = self.offset.saturating_add(len - skip);
    }
}

/// Bounded FIFO buffer for terminal keystrokes typed during a brief transient disconnect.
#[derive(Clone, Debug, Default)]
pub struct PendingTerminalInput {
    entries: VecDeque<(Instant, String)>,
    total_bytes: usize,
}

impl PendingTerminalInput {
    pub fn push(&mut self, data: String, now: Instant) -> bool {
        self.prune(now);
        if data.is_empty() {
            return true;
        }
        if self.total_bytes.saturating_add(data.len()) > MAX_PENDING_TERMINAL_INPUT_BYTES {
            return false;
        }
        self.total_bytes += data.len();
        self.entries.push_back((now, data));
        true
    }

    pub fn prune(&mut self, now: Instant) {
        while let Some((queued_at, _)) = self.entries.front() {
            if now.saturating_duration_since(*queued_at) > MAX_PENDING_TERMINAL_INPUT_AGE {
                if let Some((_, dropped)) = self.entries.pop_front() {
                    self.total_bytes = self.total_bytes.saturating_sub(dropped.len());
                }
            } else {
                break;
            }
        }
    }

    pub fn drain_valid(&mut self, now: Instant) -> Vec<String> {
        self.prune(now);
        self.total_bytes = 0;
        self.entries.drain(..).map(|(_, data)| data).collect()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }

    pub fn len_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[derive(Default)]
pub struct TerminalTabs {
    pub workspace: Option<String>,
    pub cwd: Option<String>,
    pub listed: bool,
    pub entries: Vec<TerminalInfo>,
    pub selected: Option<String>,
    pub creating: bool,
    pub error: Option<String>,
}

/// Per-terminal inline find bar state (independent across main, quick, and split panes).
#[derive(Clone, Debug, Default)]
pub struct TerminalFindState {
    pub open: bool,
    pub query: String,
    /// Query last applied to Ghostty's search engine.
    pub applied_query: String,
    /// Focuses and selects the find input text on the next frame.
    pub focus_input: bool,
    /// Automatically selects the newest match once a new query has results.
    pub needs_initial_select: bool,
    /// Pending navigation step (`true` = next/newer, `false` = previous/older).
    pub pending_step: Option<bool>,
    /// Places the find bar at bottom-right when top-right would cover the active match.
    pub placement_bottom: bool,
    pub total: usize,
    /// Zero-based index from oldest match (`0..total`).
    pub current: Option<usize>,
    pub searching: bool,
    pub input_id: Option<egui::Id>,
    pub bar_rect: Option<egui::Rect>,
}

impl TerminalFindState {
    pub fn open(&mut self) {
        self.open = true;
        self.focus_input = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.focus_input = false;
        self.needs_initial_select = false;
        self.pending_step = None;
        self.placement_bottom = false;
        self.total = 0;
        self.current = None;
        self.searching = false;
        self.bar_rect = None;
    }

    pub fn reset_results(&mut self) {
        self.applied_query.clear();
        self.needs_initial_select = !self.query.is_empty();
        self.total = 0;
        self.current = None;
        self.searching = false;
    }
}

/// Active inline IME preedit composition state for a terminal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalImePreedit {
    pub text: String,
    pub active_range_chars: Option<std::ops::Range<usize>>,
    /// Screen-erase epoch when this composition began or updated.
    pub erase_epoch: u64,
}

/// Bounded hover state and non-blocking local file existence cache for terminal links.
#[derive(Default)]
pub struct TerminalLinkHover {
    pub hovered_cell: Option<(u16, u16)>,
    pub line_revision: u64,
    #[cfg(hexu_ui_ghostty)]
    pub logical_line: Option<crate::terminal::LogicalLine>,
    pub links: Vec<crate::terminal_osc::DetectedLink>,
    pub active_index: Option<usize>,
    /// Viewport `(row, start_col, end_col_excl)` spans of the currently hovered link.
    pub active_cells: Vec<(u16, u16, u16)>,
    pub pending_candidates: Vec<crate::terminal_osc::LocalFileCandidate>,
    pub probe_cache: HashMap<std::path::PathBuf, (bool, Instant)>,
    pub probe_in_flight: HashSet<std::path::PathBuf>,
    pub probe_rx: Option<crossbeam_channel::Receiver<(std::path::PathBuf, bool)>>,
    pub probe_tx: Option<crossbeam_channel::Sender<(std::path::PathBuf, bool)>>,
    /// Link that was hovered when the user opened the terminal context menu.
    pub menu_link: Option<crate::terminal_osc::DetectedLink>,
}

impl TerminalLinkHover {
    pub fn clear_hover(&mut self) {
        self.hovered_cell = None;
        #[cfg(hexu_ui_ghostty)]
        {
            self.logical_line = None;
        }
        self.links.clear();
        self.active_index = None;
        self.active_cells.clear();
        self.pending_candidates.clear();
    }

    pub fn active_link(&self) -> Option<&crate::terminal_osc::DetectedLink> {
        self.active_index.and_then(|idx| self.links.get(idx))
    }
}

#[derive(Default)]
pub struct TerminalDock {
    pub generation: u64,
    pub observing: Option<String>,
    pub ready: bool,
    /// True while reattaching an existing terminal screen after a transient disconnect.
    pub reconnecting: bool,
    pub error: Option<String>,
    pub size: Option<(u16, u16)>,
    pub anchor: Option<(u16, u16)>,
    pub wheel_remainder: f32,
    /// The mouse button that a program in the terminal was told about.
    pub mouse_button: Option<egui::PointerButton>,
    pub mouse_cell: Option<(u16, u16)>,
    pub focus: Option<egui::Id>,
    /// Whether this split terminal pane was active on the previous frame (for focus transitions).
    pub was_active: bool,
    /// The next size and colours that go to the daemon take the terminal over.
    pub claim: bool,
    pub window_focused: bool,
    #[cfg(hexu_ui_ghostty)]
    pub mobile_keys: hexu_navigation_api::TerminalModifiers,
    #[cfg(hexu_ui_ghostty)]
    pub mobile_keys_attachment: Option<(u64, u64, u64)>,
    #[cfg(hexu_ui_ghostty)]
    pub mobile_keyboard_hidden: bool,
    /// When the last key went to the terminal, in seconds.
    pub typed_at: f64,
    /// The colours that the daemon has from this window.
    pub colors: Option<crate::protocol::TerminalColors>,
    /// Keys whose press was sent to the terminal, so releases match under Kitty report-events.
    pub held_keys: Vec<egui::Key>,
    /// What was typed before the daemon sent the terminal. The shell gets it afterwards.
    pub typed_ahead: Vec<egui::Event>,
    /// Keystrokes typed during a transient disconnect, flushed in order on stream resume.
    pub pending_input: PendingTerminalInput,
    /// Last acknowledged `(epoch, byte_offset)` cursor for zero-drop terminal stream resume.
    pub stream_cursor: Option<TerminalStreamCursor>,
    /// The terminal that `grid` shows. It stays there until the daemon has sent it again.
    pub shown: Option<String>,
    /// Monotonic counter bumped when terminal output, scroll, or resize changes visible cells.
    pub content_revision: u64,
    /// Monotonic counter bumped on screen clear / reset / alt-screen switch to drop stale IME preedit.
    pub screen_erase_epoch: u64,
    /// Active inline IME preedit text at the terminal cursor.
    pub ime_preedit: Option<TerminalImePreedit>,
    /// Signals the platform IME to interrupt composition on the next frame.
    pub interrupt_ime_once: bool,
    /// In-pane find bar state.
    pub find: TerminalFindState,
    /// Hovered link detection and underline state.
    pub link_hover: TerminalLinkHover,
    #[cfg(hexu_ui_ghostty)]
    pub grid: Option<crate::terminal::Terminal>,
    /// What the daemon has sent so far of a screen that takes the place of `grid`.
    #[cfg(hexu_ui_ghostty)]
    pub incoming: Option<crate::terminal::Terminal>,
    #[cfg(hexu_ui_ghostty)]
    pub kitty_textures: HashMap<(u32, u64), (egui::TextureHandle, [u32; 2])>,
    #[cfg(hexu_ui_ghostty)]
    pub kitty_storage_gen: u64,
}

impl AppState {
    pub fn sync_terminal_tabs(&mut self) {
        if !cfg!(hexu_ui_ghostty) || !matches!(self.connection, ConnectionState::Connected(_)) {
            return;
        }
        let cwd = self.selected_directory().map(str::to_owned);
        let workspace = self.selected_workspace_id.clone();
        if self.terminal_tabs.cwd != cwd || self.terminal_tabs.workspace != workspace {
            self.observe_terminal(false, None, 24, 80);
            let split_ids: Vec<u64> = self.split_terminal_docks.keys().copied().collect();
            for pid in split_ids {
                self.observe_terminal_slot(TerminalSlot::SplitPane(pid), None, 24, 80);
            }
            self.split_terminal_docks.clear();
            self.pending_terminal_pane = None;
            self.quick_terminal.leave();
            if cwd.is_none() && self.terminal_tabs.listed {
                self.send_cmd(UiCommand::WatchTerminals(None));
            }
            self.terminal_tabs = TerminalTabs {
                workspace,
                cwd: cwd.clone(),
                ..TerminalTabs::default()
            };
        }
        if !self.terminal_tabs.listed && let Some(cwd) = cwd {
            self.terminal_tabs.listed = true;
            self.terminal_tabs.error = None;
            let workspace = self.terminal_tabs.workspace.clone();
            self.send_cmd(UiCommand::WatchTerminals(Some((cwd, workspace))));
        }
        if self.active_view != ActiveView::Terminal && self.terminal_dock.observing.is_some() {
            self.observe_terminal(false, None, 24, 80);
        }
        let active_split_terminal_panes: HashSet<u64> = if self.active_view == ActiveView::Conversation {
            self.split_layout
                .as_ref()
                .map(|layout| {
                    layout
                        .pane_ids()
                        .into_iter()
                        .filter(|pid| layout.content_of_pane(*pid).is_some_and(PaneContent::is_terminal))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            HashSet::new()
        };
        let stale_panes: Vec<u64> = self
            .split_terminal_docks
            .keys()
            .copied()
            .filter(|pid| !active_split_terminal_panes.contains(pid))
            .collect();
        for pid in stale_panes {
            if self
                .split_terminal_docks
                .get(&pid)
                .is_some_and(|d| d.observing.is_some())
            {
                self.observe_terminal_slot(TerminalSlot::SplitPane(pid), None, 24, 80);
            }
            self.split_terminal_docks.remove(&pid);
        }
        if !self.quick_terminal.is_visible() && self.quick_terminal.dock.observing.is_some() {
            self.observe_terminal(true, None, 24, 80);
        }
    }

    /// The terminals with a tab. The Quick Terminal has a place of its own, unless it is turned off.
    pub fn tab_terminals(&self) -> impl Iterator<Item = &crate::protocol::TerminalInfo> {
        let apart = self.config.builtin_plugin_uis.uses_builtin_for("quick-terminal");
        self.terminal_tabs.entries.iter().filter(move |terminal| !apart || !self.quick_terminal.owns(terminal))
    }

    pub fn open_terminal_tabs(&mut self) {
        self.active_view = ActiveView::Terminal;
        self.sync_terminal_tabs();
    }

    pub(super) fn remove_terminal_tab(&mut self, id: &str) {
        let Some(index) = self.terminal_tabs.entries.iter().position(|terminal| terminal.id == id) else {
            return;
        };
        let tab = self.tab_terminals().position(|terminal| terminal.id == id);
        self.terminal_tabs.entries.remove(index);
        self.terminal_commands.remove(id);
        self.dismiss_alert(&format!("terminal:{id}"));
        self.quick_terminal.closed(id);
        if self.terminal_tabs.selected.as_deref() == Some(id) {
            let next = tab.and_then(|at| self.tab_terminals().nth(at)).or_else(|| self.tab_terminals().last());
            self.terminal_tabs.selected = next.map(|tab| tab.id.clone());
        }
        for quick in [false, true] {
            if self.dock_mut(quick).observing.as_deref() == Some(id) {
                self.observe_terminal(quick, None, 24, 80);
            }
        }
        let split_panes: Vec<u64> = self
            .split_terminal_docks
            .iter()
            .filter_map(|(pid, dock)| (dock.observing.as_deref() == Some(id)).then_some(*pid))
            .collect();
        for pid in split_panes {
            self.observe_terminal_slot(TerminalSlot::SplitPane(pid), None, 24, 80);
            self.split_terminal_docks.remove(&pid);
        }
        if let Some(mut layout) = self.split_layout.take() {
            let mut remaining_single = None;
            let mut keep_split = true;
            while let Some(pane_id) = layout.pane_for_terminal(id) {
                if let Some(rem) = layout.close_pane_content(pane_id) {
                    keep_split = false;
                    remaining_single = rem;
                    break;
                }
            }
            if keep_split {
                self.split_layout = Some(layout);
                self.sync_selection_to_active_pane();
            } else if let Some(content) = remaining_single {
                self.open_single_content(content);
            }
        }
    }

    pub fn create_terminal_tab(&mut self) {
        self.sync_terminal_tabs();
        if !self.terminal_tabs.creating
            && let Some(cwd) = self.terminal_tabs.cwd.clone()
        {
            self.quick_terminal.hide();
            self.active_view = ActiveView::Terminal;
            self.terminal_tabs.creating = true;
            self.terminal_tabs.error = None;
            // The daemon rejects unknown workspace IDs and looks up workspaces by folder.
            let workspace = self.terminal_tabs.workspace.clone().filter(|id| self.workspaces.contains_key(id));
            let colors = crate::protocol::TerminalColors::from(&self.terminal_palette());
            self.send_cmd(UiCommand::CreateTerminal { cwd, workspace, rows: 24, cols: 80, colors, quick: None, install: None });
        }
    }

    /// Resolves the active terminal color scheme (independent of the app theme unless `MatchApp`).
    pub fn terminal_palette(&self) -> crate::theme::TerminalPalette {
        crate::theme::TerminalPalette::resolve(self.config.terminal_theme, &self.palette)
    }

    /// Returns the terminal slot whose canvas currently owns keyboard focus, if any.
    pub fn focused_terminal_slot(&self, ctx: &egui::Context) -> Option<TerminalSlot> {
        if egui::Popup::is_any_open(ctx) {
            return None;
        }
        let has_focus = |dock: &TerminalDock| {
            dock.focus
                .is_some_and(|id| ctx.memory(|memory| memory.has_focus(id)))
        };
        if self.quick_terminal.open_id().is_some() && has_focus(&self.quick_terminal.dock) {
            return Some(TerminalSlot::Quick);
        }
        if self.is_split_visible()
            && let Some(layout) = &self.split_layout
            && layout.active_content().is_some_and(PaneContent::is_terminal)
            && self
                .split_terminal_docks
                .get(&layout.active_pane)
                .is_some_and(has_focus)
        {
            return Some(TerminalSlot::SplitPane(layout.active_pane));
        }
        if self.active_view == ActiveView::Terminal && has_focus(&self.terminal_dock) {
            return Some(TerminalSlot::Main);
        }
        None
    }

    /// Android can replay a terminal pane even after its containing phone view loses focus.
    #[cfg(all(target_os = "android", hexu_ui_ghostty))]
    pub(crate) fn reset_unfocused_terminal_keys(&mut self, ctx: &egui::Context, view_active: bool) {
        let focused = view_active.then(|| self.focused_terminal_slot(ctx)).flatten();
        let reset = |slot, dock: &mut TerminalDock| {
            if focused != Some(slot) {
                dock.mobile_keys = Default::default();
            }
        };
        reset(TerminalSlot::Main, &mut self.terminal_dock);
        reset(TerminalSlot::Quick, &mut self.quick_terminal.dock);
        for (&pane, dock) in &mut self.split_terminal_docks {
            reset(TerminalSlot::SplitPane(pane), dock);
        }
    }

    /// Returns the terminal slot whose inline find bar input currently owns keyboard focus, if any.
    pub fn terminal_find_focused_slot(&self, ctx: &egui::Context) -> Option<TerminalSlot> {
        let find_focused = |dock: &TerminalDock| {
            dock.find.open
                && dock
                    .find
                    .input_id
                    .is_some_and(|id| ctx.memory(|memory| memory.has_focus(id)))
        };
        if self.quick_terminal.open_id().is_some() && find_focused(&self.quick_terminal.dock) {
            return Some(TerminalSlot::Quick);
        }
        if self.is_split_visible() {
            for (&pane_id, dock) in &self.split_terminal_docks {
                if find_focused(dock) {
                    return Some(TerminalSlot::SplitPane(pane_id));
                }
            }
        }
        if self.active_view == ActiveView::Terminal && find_focused(&self.terminal_dock) {
            return Some(TerminalSlot::Main);
        }
        None
    }

    /// Opens or focuses the inline find bar for the currently focused terminal (canvas or find bar).
    pub fn open_terminal_find_for_focused(&mut self, ctx: &egui::Context) -> bool {
        let Some(slot) = self
            .terminal_find_focused_slot(ctx)
            .or_else(|| self.focused_terminal_slot(ctx))
        else {
            return false;
        };
        self.dock_for_slot_mut(slot).find.open();
        ctx.request_repaint();
        true
    }

    /// Steps the open find bar for the focused terminal (`forward` = next/newer, `false` = prev/older).
    pub fn step_terminal_find_for_focused(&mut self, ctx: &egui::Context, forward: bool) -> bool {
        let Some(slot) = self
            .terminal_find_focused_slot(ctx)
            .or_else(|| self.focused_terminal_slot(ctx))
        else {
            return false;
        };
        let dock = self.dock_for_slot_mut(slot);
        if !dock.find.open {
            return false;
        }
        dock.find.pending_step = Some(forward);
        ctx.request_repaint();
        true
    }

    /// Closes the focused terminal's find bar and returns focus to its terminal canvas.
    pub fn close_terminal_find_if_focused(&mut self, ctx: &egui::Context) -> bool {
        let Some(slot) = self.terminal_find_focused_slot(ctx) else {
            return false;
        };
        let dock = self.dock_for_slot_mut(slot);
        dock.find.close();
        #[cfg(hexu_ui_ghostty)]
        if let Some(grid) = &mut dock.grid {
            grid.search_set("");
        }
        if let Some(focus_id) = dock.focus {
            ctx.memory_mut(|m| m.request_focus(focus_id));
        }
        ctx.request_repaint();
        true
    }

    /// Whether keys go to a terminal, or to the desktop of an agent.
    pub fn terminal_has_focus(&self, ctx: &egui::Context) -> bool {
        let cua_focus = self
            .cua
            .control
            .focus
            .is_some_and(|id| ctx.memory(|memory| memory.has_focus(id)))
            || (self.active_view == ActiveView::Cua
                && self
                    .cua
                    .tailremote_viewport_focus
                    .is_some_and(|id| ctx.memory(|memory| memory.has_focus(id))));
        (self.focused_terminal_slot(ctx).is_some() || cua_focus) && !egui::Popup::is_any_open(ctx)
    }

    /// Opens a workspace-local file in the right Explorer Files viewer, optionally scrolling to a
    /// 1-based line number. Returns `true` when the file is inside the active workspace directory.
    pub fn open_workspace_file_in_explorer(
        &mut self,
        full_path: &std::path::Path,
        line: Option<u32>,
    ) -> bool {
        let cwd = self
            .terminal_tabs
            .cwd
            .clone()
            .or_else(|| self.selected_directory().map(str::to_owned));
        let Some(cwd) = cwd else {
            return false;
        };
        let base = std::path::Path::new(&cwd);
        let rel = full_path
            .strip_prefix(base)
            .ok()
            .or_else(|| {
                let canon_base = std::fs::canonicalize(base).ok()?;
                let canon_file = std::fs::canonicalize(full_path).ok()?;
                canon_file.strip_prefix(canon_base).ok().map(|_| full_path)
            });
        let rel_path = if let Ok(r) = full_path.strip_prefix(base) {
            r.to_string_lossy().replace('\\', "/")
        } else if rel.is_some() {
            let canon_base = std::fs::canonicalize(base).unwrap_or_else(|_| base.to_path_buf());
            let canon_file =
                std::fs::canonicalize(full_path).unwrap_or_else(|_| full_path.to_path_buf());
            match canon_file.strip_prefix(&canon_base) {
                Ok(r) => r.to_string_lossy().replace('\\', "/"),
                Err(_) => return false,
            }
        } else {
            return false;
        };
        self.preview_workspace_file(cwd, rel_path, line)
    }

    pub(crate) fn preview_workspace_file(&mut self, cwd: String, rel_path: String, line: Option<u32>) -> bool {
        if rel_path.is_empty() {
            return false;
        }
        self.focus_mode = false;
        self.show_right_explorer = true;
        self.explorer.active_tab = ExplorerTab::Files;
        self.explorer.current_cwd = cwd.clone();
        self.explorer.preview_error = None;
        self.explorer.preview_scroll_line = line.map(|l| (rel_path.clone(), l));
        self.explorer.preview_highlight_line = line.map(|l| (rel_path.clone(), l));
        if crate::ui::explorer::is_raster_image_path(&rel_path) {
            self.explorer.preview_request = None;
            self.explorer.preview_path = Some(rel_path);
            self.explorer.preview_content.clear();
        } else {
            self.explorer.preview_path = Some(rel_path.clone());
            if !self.explorer.open_prefetched_file(&rel_path) {
                self.request_explorer_preview(cwd, rel_path);
            }
        }
        self.changes.pane(crate::pane::Pane::Explorer);
        true
    }

    /// Returns the terminal ID currently targeted by the user (quick terminal, main terminal tab,
    /// or active/focused split terminal pane).
    pub fn active_terminal_id(&self, ctx: Option<&egui::Context>) -> Option<String> {
        if let Some(id) = self.quick_terminal.open_id() {
            return Some(id.to_owned());
        }
        if self.active_view == ActiveView::Terminal {
            return self.terminal_dock.observing.clone();
        }
        if self.is_split_visible() {
            if let Some(ctx) = ctx {
                for dock in self.split_terminal_docks.values() {
                    if dock
                        .focus
                        .is_some_and(|id| ctx.memory(|memory| memory.has_focus(id)))
                        && let Some(tid) = dock.observing.as_ref()
                    {
                        return Some(tid.clone());
                    }
                }
            }
            if let Some(layout) = self.split_layout.as_ref()
                && let Some(dock) = self.split_terminal_docks.get(&layout.active_pane)
                && let Some(tid) = dock.observing.as_ref()
            {
                return Some(tid.clone());
            }
        }
        None
    }

    /// Sends pasted text into a terminal, respecting bracketed paste mode when the terminal grid
    /// is attached.
    pub fn paste_text_into_terminal(&mut self, terminal_id: &str, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        #[cfg(hexu_ui_ghostty)]
        let encoded = {
            let dock = if self.quick_terminal.dock.observing.as_deref() == Some(terminal_id) {
                Some(&mut self.quick_terminal.dock)
            } else if self.terminal_dock.observing.as_deref() == Some(terminal_id) {
                Some(&mut self.terminal_dock)
            } else {
                self.split_terminal_docks
                    .values_mut()
                    .find(|d| d.observing.as_deref() == Some(terminal_id))
            };
            dock.and_then(|d| d.grid.as_mut())
                .and_then(|g| g.paste(text))
                .unwrap_or_else(|| text.to_owned())
        };
        #[cfg(not(hexu_ui_ghostty))]
        let encoded = text.to_owned();

        self.send_cmd(UiCommand::SendTerminalInput {
            terminal_id: terminal_id.to_owned(),
            data: encoded,
        });
        true
    }

    /// The dock of the Quick Terminal, or of the terminal tabs.
    pub fn dock_mut(&mut self, quick: bool) -> &mut TerminalDock {
        if quick { &mut self.quick_terminal.dock } else { &mut self.terminal_dock }
    }

    /// Returns the mutable `TerminalDock` for any terminal slot (Main, Quick, or SplitPane).
    pub fn dock_for_slot_mut(&mut self, slot: TerminalSlot) -> &mut TerminalDock {
        match slot {
            TerminalSlot::Main => &mut self.terminal_dock,
            TerminalSlot::Quick => &mut self.quick_terminal.dock,
            TerminalSlot::SplitPane(pane_id) => self.split_terminal_docks.entry(pane_id).or_default(),
        }
    }

    pub(super) fn slot_for_terminal_generation(&self, generation: u64) -> Option<TerminalSlot> {
        if generation == 0 {
            return None;
        }
        if self.quick_terminal.dock.generation == generation {
            return Some(TerminalSlot::Quick);
        }
        if self.terminal_dock.generation == generation {
            return Some(TerminalSlot::Main);
        }
        self.split_terminal_docks
            .iter()
            .find_map(|(&pane_id, dock)| {
                (dock.generation == generation).then_some(TerminalSlot::SplitPane(pane_id))
            })
    }

    pub fn observe_terminal_slot(
        &mut self,
        slot: TerminalSlot,
        terminal_id: Option<String>,
        rows: u16,
        cols: u16,
    ) {
        self.next_terminal_generation = self
            .next_terminal_generation
            .max(self.terminal_dock.generation)
            .max(self.quick_terminal.dock.generation)
            .wrapping_add(1)
            .max(1);
        let generation = self.next_terminal_generation;
        let quick = slot == TerminalSlot::Quick;
        let supports_resume = self.features().terminal_stream_resume;
        let dock = self.dock_for_slot_mut(slot);
        let old = std::mem::take(dock);
        // The Quick Terminal comes down again with what it showed.
        let hides = quick && terminal_id.is_none();
        let same_terminal = terminal_id.is_some() && old.shown == terminal_id;
        #[cfg(hexu_ui_ghostty)]
        let known = old.grid.filter(|_| hides || same_terminal);
        #[cfg(hexu_ui_ghostty)]
        let has_known_grid = known.is_some();
        #[cfg(not(hexu_ui_ghostty))]
        let has_known_grid = false;
        let preserved_cursor = if hides || same_terminal { old.stream_cursor } else { None };
        let preserved_pending_input = if same_terminal {
            old.pending_input
        } else {
            PendingTerminalInput::default()
        };
        let resume = if supports_resume && same_terminal && has_known_grid {
            preserved_cursor
                .as_ref()
                .map(|cursor| (cursor.epoch.clone(), cursor.offset))
        } else {
            None
        };
        *dock = TerminalDock {
            generation,
            observing: terminal_id.clone(),
            reconnecting: same_terminal && old.reconnecting,
            size: terminal_id.as_ref().map(|_| (rows, cols)),
            pending_input: preserved_pending_input,
            stream_cursor: preserved_cursor,
            // Show empty screen until daemon replies so typing routes here.
            #[cfg(hexu_ui_ghostty)]
            grid: known.or_else(|| terminal_id.as_ref().and_then(|_| crate::terminal::Terminal::new(rows, cols))),
            shown: if hides { old.shown } else { terminal_id.clone() },
            ..TerminalDock::default()
        };
        self.send_cmd(UiCommand::ObserveTerminal {
            slot,
            terminal_id,
            generation,
            rows,
            cols,
            resume,
        });
    }

    pub fn observe_terminal(&mut self, quick: bool, terminal_id: Option<String>, rows: u16, cols: u16) {
        let slot = if quick { TerminalSlot::Quick } else { TerminalSlot::Main };
        self.observe_terminal_slot(slot, terminal_id, rows, cols);
    }

    fn flush_pending_terminal_input(&mut self, slot: TerminalSlot) {
        let (terminal_id, chunks) = {
            let dock = self.dock_for_slot_mut(slot);
            let Some(terminal_id) = dock.observing.clone() else {
                return;
            };
            (terminal_id, dock.pending_input.drain_valid(Instant::now()))
        };
        for data in chunks {
            if !data.is_empty() {
                self.send_cmd(UiCommand::SendTerminalInput {
                    terminal_id: terminal_id.clone(),
                    data,
                });
            }
        }
    }

    pub(super) fn apply_terminal_resumed(
        &mut self,
        generation: u64,
        stream_epoch: Option<String>,
        stream_offset: Option<u64>,
    ) {
        let Some(slot) = self.slot_for_terminal_generation(generation) else {
            return;
        };
        let is_split = matches!(slot, TerminalSlot::SplitPane(_));
        let ready = {
            let dock = self.dock_for_slot_mut(slot);
            if generation != dock.generation {
                return;
            }
            dock.reconnecting = false;
            dock.error = None;
            if let (Some(epoch), Some(offset)) = (stream_epoch, stream_offset) {
                dock.stream_cursor = Some(TerminalStreamCursor {
                    epoch,
                    offset,
                    pending_preamble_bytes: 0,
                });
            }
            #[cfg(hexu_ui_ghostty)]
            {
                dock.ready = dock.grid.is_some();
            }
            #[cfg(not(hexu_ui_ghostty))]
            {
                dock.ready = false;
            }
            dock.ready
        };
        if ready {
            self.flush_pending_terminal_input(slot);
        }
        if is_split {
            self.changes.pane(crate::pane::Pane::Conversation);
        }
    }

    pub(super) fn apply_terminal_frame(&mut self, generation: u64, frame: crate::protocol::TerminalFrame) {
        use crate::protocol::TerminalFrame::*;
        let Some(slot) = self.slot_for_terminal_generation(generation) else {
            return;
        };
        #[cfg(hexu_ui_ghostty)]
        let is_split = matches!(slot, TerminalSlot::SplitPane(_));
        let (terminal_id, was_ready) = {
            let dock = self.dock_for_slot_mut(slot);
            if generation != dock.generation {
                return;
            }
            (dock.observing.clone(), dock.ready)
        };

        // Feed OSC 133 / OSC 633 command lifecycle scanner without affecting ANSI rendering.
        if let Some(ref tid) = terminal_id {
            match &frame {
                ReplayBegin { .. } => {
                    if let Some(tracker) = self.terminal_commands.get_mut(tid) {
                        tracker.reset_for_replay();
                    }
                }
                Restore(data) => {
                    let tracker = self.terminal_commands.entry(tid.clone()).or_default();
                    tracker.reset_for_replay();
                    self.record_terminal_osc_bytes(tid, data, false);
                }
                ReplayData(data) => {
                    self.record_terminal_osc_bytes(tid, data, false);
                }
                Output(data) => {
                    self.record_terminal_osc_bytes(tid, data, was_ready);
                }
                ReplayEnd => {}
            }
        }

        #[cfg(hexu_ui_ghostty)]
        {
            let dock = self.dock_for_slot_mut(slot);
            let mut reply_cmd = None;
            let mut became_ready = false;
            match frame {
                ReplayBegin {
                    rows,
                    cols,
                    stream_epoch,
                    stream_offset,
                    preamble_bytes,
                } => {
                    dock.ready = false;
                    dock.error = None;
                    dock.ime_preedit = None;
                    dock.interrupt_ime_once = true;
                    dock.screen_erase_epoch = dock.screen_erase_epoch.wrapping_add(1);
                    dock.content_revision = dock.content_revision.wrapping_add(1);
                    dock.link_hover.clear_hover();
                    dock.stream_cursor =
                        stream_epoch
                            .zip(stream_offset)
                            .map(|(epoch, offset)| TerminalStreamCursor {
                                epoch,
                                offset,
                                pending_preamble_bytes: preamble_bytes,
                            });
                    dock.incoming = crate::terminal::Terminal::new(rows, cols);
                    if dock.incoming.is_none() {
                        dock.grid = None;
                        dock.error = Some("Could not initialize Ghostty".into());
                    }
                }
                Restore(data) => {
                    let (rows, cols) = dock.size.unwrap_or((24, 80));
                    dock.anchor = None;
                    dock.held_keys.clear();
                    dock.ime_preedit = None;
                    dock.interrupt_ime_once = true;
                    dock.screen_erase_epoch = dock.screen_erase_epoch.wrapping_add(1);
                    dock.content_revision = dock.content_revision.wrapping_add(1);
                    dock.link_hover.clear_hover();
                    dock.find.reset_results();
                    dock.kitty_textures.clear();
                    dock.kitty_storage_gen = 0;
                    dock.stream_cursor = None;
                    dock.grid = crate::terminal::Terminal::new(rows, cols);
                    if let Some(grid) = &mut dock.grid {
                        grid.write(&data);
                        dock.ready = true;
                        dock.reconnecting = false;
                        became_ready = true;
                    } else {
                        dock.error = Some("Could not initialize Ghostty".into());
                    }
                }
                ReplayData(data) => {
                    if let Some(grid) = &mut dock.incoming {
                        grid.write(&data);
                    }
                }
                Output(data) => {
                    if crate::terminal_osc::contains_screen_clear(&data) {
                        dock.screen_erase_epoch = dock.screen_erase_epoch.wrapping_add(1);
                        if dock.ime_preedit.take().is_some() {
                            dock.interrupt_ime_once = true;
                        }
                    }
                    dock.content_revision = dock.content_revision.wrapping_add(1);
                    if let Some(cursor) = &mut dock.stream_cursor {
                        cursor.advance(data.len());
                    }
                    let reply = if let Some(grid) = dock.incoming.as_mut().or(dock.grid.as_mut()) {
                        if dock.ready {
                            grid.write_live(&data)
                        } else {
                            grid.write(&data);
                            String::new()
                        }
                    } else {
                        String::new()
                    };
                    if !reply.is_empty()
                        && let Some(terminal_id) = dock.observing.clone()
                    {
                        reply_cmd = Some(UiCommand::SendTerminalInput {
                            terminal_id,
                            data: reply,
                        });
                    }
                }
                ReplayEnd => {
                    if let Some(grid) = dock.incoming.take() {
                        dock.anchor = None;
                        dock.held_keys.clear();
                        dock.ime_preedit = None;
                        dock.screen_erase_epoch = dock.screen_erase_epoch.wrapping_add(1);
                        dock.content_revision = dock.content_revision.wrapping_add(1);
                        dock.link_hover.clear_hover();
                        dock.find.reset_results();
                        dock.kitty_textures.clear();
                        dock.kitty_storage_gen = 0;
                        dock.grid = Some(grid);
                    }
                    dock.ready = dock.grid.is_some();
                    dock.reconnecting = false;
                    became_ready = dock.ready;
                }
            }
            if became_ready {
                self.flush_pending_terminal_input(slot);
            }
            if let Some(cmd) = reply_cmd {
                self.send_cmd(cmd);
            }
            if is_split {
                self.changes.pane(crate::pane::Pane::Conversation);
            }
        }
    }

    pub fn terminal_command_status(&self, terminal_id: &str) -> crate::terminal_osc::TerminalCommandStatus {
        self.terminal_commands
            .get(terminal_id)
            .map_or(crate::terminal_osc::TerminalCommandStatus::Idle, |t| t.status)
    }

    pub fn focus_terminal_tab(&mut self, terminal_id: &str) {
        self.dismiss_alert(&format!("terminal:{terminal_id}"));
        if let Some(tracker) = self.terminal_commands.get_mut(terminal_id)
            && tracker.clear_done_on_focus()
        {
            self.changes.pane(crate::pane::Pane::Tabs);
            self.changes.pane(crate::pane::Pane::Conversation);
        }
    }

    pub fn is_terminal_focused(&self, terminal_id: &str) -> bool {
        if !self.presence.window_focused() {
            return false;
        }
        if self.quick_terminal.open_id() == Some(terminal_id) {
            return true;
        }
        match self.active_view {
            ActiveView::Terminal => self.terminal_tabs.selected.as_deref() == Some(terminal_id),
            ActiveView::Conversation => self.split_layout.as_ref().is_some_and(|layout| {
                matches!(
                    layout.content_of_pane(layout.active_pane),
                    Some(PaneContent::Terminal { id: Some(tid), .. }) if tid == terminal_id
                )
            }),
            _ => false,
        }
    }

    fn record_terminal_osc_bytes(&mut self, terminal_id: &str, bytes: &[u8], live: bool) {
        let now = Instant::now();
        let (changed, completed) = {
            let tracker = self.terminal_commands.entry(terminal_id.to_owned()).or_default();
            tracker.feed(bytes, live, now)
        };
        if changed {
            self.changes.pane(crate::pane::Pane::Tabs);
            self.changes.pane(crate::pane::Pane::Conversation);
        }
        for done in completed {
            if let Some(duration) = done.duration {
                self.notify_terminal_command_finished(terminal_id, done.exit_code, duration);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{DaemonClientHandle, DaemonEvent};
    use crate::config::AppConfig;
    use crate::protocol::ServerInfo;
    use crate::theme::ThemeKind;

    #[test]
    fn terminal_stream_cursor_and_pending_input_bounds() {
        let mut cursor = TerminalStreamCursor {
            epoch: "ep-1".into(),
            offset: 100,
            pending_preamble_bytes: 8,
        };
        // First 5 bytes are part of replayPreamble -> offset stays 100.
        cursor.advance(5);
        assert_eq!(cursor.offset, 100);
        assert_eq!(cursor.pending_preamble_bytes, 3);
        // Next 10 bytes contain remaining 3 preamble bytes + 7 real PTY bytes.
        cursor.advance(10);
        assert_eq!(cursor.offset, 107);
        assert_eq!(cursor.pending_preamble_bytes, 0);
        // Pure live output advances 1:1.
        cursor.advance(25);
        assert_eq!(cursor.offset, 132);

        // Bounded FIFO pending input queue (4 KiB / 30s).
        let t0 = Instant::now();
        let mut queue = PendingTerminalInput::default();
        assert!(queue.push("ls".into(), t0));
        assert!(queue.push(" -la\n".into(), t0 + Duration::from_secs(5)));
        assert_eq!(queue.len_bytes(), 7);
        // Exceeding 4 KiB cap is rejected without corrupting earlier entries.
        assert!(!queue.push(
            "x".repeat(MAX_PENDING_TERMINAL_INPUT_BYTES),
            t0 + Duration::from_secs(6)
        ));
        assert_eq!(queue.len_bytes(), 7);
        // Entries older than 30s expire while newer entries stay.
        let flushed = queue.drain_valid(t0 + Duration::from_secs(32));
        assert_eq!(flushed, vec![" -la\n".to_owned()]);
        assert!(queue.is_empty());
        assert_eq!(queue.len_bytes(), 0);
    }

    #[cfg(hexu_ui_ghostty)]
    #[test]
    fn terminal_roaming_resumes_at_offset_and_flushes_buffered_input() {
        let ctx = egui::Context::default();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, event_rx) = crossbeam_channel::unbounded();
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            ThemeKind::PaseoDark,
            fastframe_text::TextRendering::default(),
            Some(DaemonClientHandle { cmd_tx, event_rx }),
            AppConfig::default(),
        );

        let mut info = ServerInfo::default();
        info.server_id = "srv-roam".into();
        info.features.terminal_stream_resume = true;
        state.connection = ConnectionState::Connected(info.clone());

        // Initial attach receives ReplayBegin cursor + live output.
        state.observe_terminal(false, Some("t1".into()), 24, 80);
        let gen1 = state.terminal_dock.generation;
        while cmd_rx.try_recv().is_ok() {}
        state.apply_terminal_frame(
            gen1,
            crate::protocol::TerminalFrame::ReplayBegin {
                rows: 24,
                cols: 80,
                stream_epoch: Some("epoch-9".into()),
                stream_offset: Some(50),
                preamble_bytes: 8,
            },
        );
        state.apply_terminal_frame(gen1, crate::protocol::TerminalFrame::ReplayData(b"hi".to_vec()));
        state.apply_terminal_frame(gen1, crate::protocol::TerminalFrame::ReplayEnd);
        state.apply_terminal_frame(
            gen1,
            crate::protocol::TerminalFrame::Output(b"\x1b[?2004hhello".to_vec()),
        );
        assert_eq!(
            state.terminal_dock.stream_cursor,
            Some(TerminalStreamCursor {
                epoch: "epoch-9".into(),
                offset: 55,
                pending_preamble_bytes: 0,
            })
        );
        assert!(!state.terminal_dock.reconnecting);

        // Transient disconnect keeps grid + cursor, marks reconnecting, and buffers typed input.
        event_tx
            .send(DaemonEvent::Disconnected { reason: "wifi switched".into() })
            .unwrap();
        state.drain_daemon_events(&ctx);
        assert!(state.terminal_dock.reconnecting);
        assert!(state.terminal_dock.grid.is_some());
        assert!(state.terminal_dock.pending_input.push("pwd\n".into(), Instant::now()));

        // Reconnect re-observes same terminal with exact resume cursor.
        event_tx.send(DaemonEvent::Connected(info)).unwrap();
        state.drain_daemon_events(&ctx);
        while cmd_rx.try_recv().is_ok() {}
        state.observe_terminal(false, Some("t1".into()), 24, 80);
        let gen2 = state.terminal_dock.generation;
        let observe_cmd = cmd_rx.try_recv().expect("ObserveTerminal sent");
        match observe_cmd {
            UiCommand::ObserveTerminal { terminal_id, resume, .. } => {
                assert_eq!(terminal_id.as_deref(), Some("t1"));
                assert_eq!(resume, Some(("epoch-9".into(), 55)));
            }
            other => panic!("expected ObserveTerminal, got {other:?}"),
        }

        // Server confirms seamless resume -> reconnecting clears and buffered input flushes.
        event_tx
            .send(DaemonEvent::TerminalResumed {
                generation: gen2,
                stream_epoch: Some("epoch-9".into()),
                stream_offset: Some(55),
            })
            .unwrap();
        state.drain_daemon_events(&ctx);
        assert!(!state.terminal_dock.reconnecting);
        assert!(state.terminal_dock.ready);
        assert!(state.terminal_dock.pending_input.is_empty());
        let flushed = cmd_rx.try_recv().expect("buffered keystrokes flushed");
        assert!(matches!(
            flushed,
            UiCommand::SendTerminalInput { terminal_id, data } if terminal_id == "t1" && data == "pwd\n"
        ));

        // Older daemon (terminal_stream_resume = false) omits resume cursor cleanly.
        let legacy = ServerInfo::default();
        state.connection = ConnectionState::Connected(legacy);
        while cmd_rx.try_recv().is_ok() {}
        state.observe_terminal(false, Some("t1".into()), 24, 80);
        match cmd_rx.try_recv().expect("ObserveTerminal sent") {
            UiCommand::ObserveTerminal { resume, .. } => assert_eq!(resume, None),
            other => panic!("expected ObserveTerminal, got {other:?}"),
        }
    }
}
