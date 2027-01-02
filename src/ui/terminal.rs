use super::workspace_tab::{Action, Rail, Tab};
#[cfg(hexu_ui_ghostty)]
use crate::toast::Toast;
#[cfg(hexu_ui_ghostty)]
use crate::ui::widgets::{ButtonKind, TextButton};
use crate::{
    ask::RenameTarget,
    icons::Icon,
    protocol::TerminalInfo,
    state::{ActiveView, AppState},
    tabs_layout::PaneContent,
    theme::Palette,
    ui::widgets::empty_state,
};
use egui::Ui;

#[cfg(hexu_ui_ghostty)]
use crate::{
    client::{TerminalSlot, UiCommand},
    clipboard::write_clipboard_text,
    mono_font, motion,
    state::{ConnectionState, FileTreeStore, TerminalImePreedit, TerminalLinkHover},
    terminal::{
        ImageLayer, KeyAction, KeyCode, KeyInput, MouseAction, Pointer, SearchSpan, SearchStatus,
        key_mods, mouse_button,
    },
    terminal_osc::{
        DetectedLink, TerminalLinkKind, detect_immediate_links, detect_terminal_links,
        extract_local_file_candidates,
    },
    theme::{TerminalPalette, contrast, icon_px, packed_rgb, ui_font, ui_row},
    ui::{
        cell_lines,
        composer::take_enter,
        widgets::{
            FxBuildHasher, IconButton, MenuRow, cached_no_wrap_galley, context_menu, field_fill,
            menu_row, menu_separator, paint_icon, paint_spinner, put_line_edit, row_galley_top,
            tooltip, tooltip_text,
        },
    },
};
#[cfg(hexu_ui_ghostty)]
use egui::{
    Align2, Color32, ColorImage, CornerRadius, FontId, Galley, Id, Key, Mesh, Painter, Pos2, Rect,
    Sense, Stroke, StrokeKind, TextFormat, TextureHandle, TextureOptions, Vec2,
    emath::GuiRounding,
    epaint::{Vertex, text::RowVisuals},
    output::IMEOutput,
    text::LayoutJob,
};
#[cfg(hexu_ui_ghostty)]
use fastframe_fonts::Weight;
#[cfg(hexu_ui_ghostty)]
use std::collections::{HashMap, HashSet};
#[cfg(hexu_ui_ghostty)]
use std::path::{Path, PathBuf};
#[cfg(hexu_ui_ghostty)]
use std::sync::Arc;
#[cfg(hexu_ui_ghostty)]
use crate::time::{Duration, Instant};

/// Seconds without a key after which the next one takes the terminal back from another device.
#[cfg(hexu_ui_ghostty)]
const CLAIM_AFTER: f64 = 5.0;

const FIND_BAR_WIDTH: f32 = 316.0;
const FIND_BAR_MARGIN: f32 = 8.0;
#[cfg(hexu_ui_ghostty)]
const LINK_PROBE_CACHE_MAX: usize = 256;
#[cfg(hexu_ui_ghostty)]
const LINK_PROBE_TTL: Duration = Duration::from_secs(5);
#[cfg(hexu_ui_ghostty)]
const SEARCH_TICKS_PER_FRAME: u32 = 16;

/// Computes the terminal find bar rect at top-right or bottom-right of `pane`.
pub(crate) fn find_bar_rect(pane: egui::Rect, width: f32, height: f32, bottom: bool) -> egui::Rect {
    let margin_x = FIND_BAR_MARGIN.min((pane.width() * 0.5).max(0.0));
    let margin_y = FIND_BAR_MARGIN.min((pane.height() * 0.5).max(0.0));
    let max_w = (pane.width() - 2.0 * margin_x).max(0.0);
    let max_h = (pane.height() - 2.0 * margin_y).max(0.0);
    let w = width.min(max_w);
    let h = height.min(max_h);
    let x = (pane.right() - margin_x - w)
        .max(pane.left() + margin_x)
        .round();
    let y = if bottom {
        (pane.bottom() - margin_y - h)
            .max(pane.top() + margin_y)
            .round()
    } else {
        (pane.top() + margin_y).round()
    };
    egui::Rect::from_min_size(egui::Pos2::new(x, y), egui::Vec2::new(w, h))
}

/// Returns true when placing the find bar at top-right would cover the active search match.
pub(crate) fn should_place_find_bar_bottom(
    pane: egui::Rect,
    bar_size: egui::Vec2,
    active_match: Option<egui::Rect>,
) -> bool {
    let Some(match_rect) = active_match else {
        return false;
    };
    let top_rect = find_bar_rect(pane, bar_size.x, bar_size.y, false);
    match_rect.intersects(top_rect.expand(4.0))
}

/// Formats the terminal find match counter (`"3/17"`, `"17"`, or `"No matches"`).
pub(crate) fn format_find_status(query: &str, total: usize, current: Option<usize>) -> String {
    if query.is_empty() {
        return String::new();
    }
    if total == 0 {
        return "No matches".to_owned();
    }
    match current {
        Some(idx) if idx < total => format!("{}/{total}", idx + 1),
        _ => format!("{total}"),
    }
}

#[cfg(hexu_ui_ghostty)]
pub(super) struct CodeMetrics {
    pub font: FontId,
    /// Regular, bold, italic and both.
    faces: [FontId; 4],
    has_italic: bool,
    row_height: f32,
    /// From the top of a cell.
    baseline: f32,
    /// The tops of the lines below and through the letters, also from the top of a cell, and how
    /// thick those are.
    underline: f32,
    strike: f32,
    thickness: f32,
    column_width: f32,
}

#[cfg(hexu_ui_ghostty)]
impl CodeMetrics {
    /// Cells cover whole pixels, since glyphs start on one. Else the gaps between letters differ,
    /// and fills of neighbouring cells show a seam.
    pub fn new(ctx: &egui::Context, size: f32) -> Self {
        let font = FontId::monospace(size);
        let scale = ctx.pixels_per_point();
        let whole = |length: f32| (length * scale).round().max(1.0) / scale;
        let (column_width, line) = ctx.fonts_mut(|fonts| {
            let line = fonts.layout_no_wrap("0".to_owned(), font.clone(), Color32::PLACEHOLDER);
            (fonts.glyph_width(&font, '0'), line)
        });
        let row_height = whole(line.size().y.max(size * 1.25));
        let baseline = whole((row_height - line.size().y) * 0.5 + baseline_of(&line));
        let thickness = scale.round().max(1.0) / scale;
        Self {
            font,
            faces: [(false, false), (true, false), (false, true), (true, true)]
                .map(|(bold, italic)| mono_font::face(size, bold, italic)),
            has_italic: mono_font::has_italic(ctx),
            row_height,
            baseline,
            underline: whole(baseline + size * 0.12).min(row_height - thickness),
            strike: whole(baseline - size * 0.3),
            thickness,
            column_width: whole(column_width),
        }
    }

    /// The rows and columns that fit into `area`.
    pub fn size_in(&self, area: Rect) -> (u16, u16) {
        // A width that is a whole number of cells may come out a little smaller.
        let fit = |length: f32, cell: f32| (length / cell + 0.01) as u16;
        let (rows, cols) = (fit(area.height(), self.row_height), fit(area.width(), self.column_width));
        (rows.clamp(2, 256), cols.clamp(2, 512))
    }
}

/// The letters of a terminal, which are painted as a single text. Laying out and painting one for
/// each cell would take longer than the rest of the frame.
#[cfg(hexu_ui_ghostty)]
struct Letters<'a> {
    painter: &'a Painter,
    metrics: &'a CodeMetrics,
    /// Those that were laid out for this frame, with their face.
    known: HashMap<(char, usize), Arc<Galley>, FxBuildHasher>,
    mesh: Mesh,
}

#[cfg(hexu_ui_ghostty)]
impl<'a> Letters<'a> {
    fn new(painter: &'a Painter, metrics: &'a CodeMetrics, cells: usize) -> Self {
        let mut mesh = Mesh::default();
        // Two rectangles for each cell at most, apart from a few texts of several letters.
        mesh.reserve_vertices(8 * cells);
        mesh.reserve_triangles(4 * cells);
        Self { painter, metrics, known: HashMap::default(), mesh }
    }

    /// Adds the text of the cell at `pos`. `gain` is how much of it to paint a second time.
    fn add(&mut self, pos: Pos2, text: &str, face: usize, color: Color32, gain: f32) {
        let (painter, metrics) = (self.painter, self.metrics);
        let lay_out = || {
            let format = TextFormat {
                font_id: metrics.faces[face].clone(),
                color: Color32::PLACEHOLDER,
                italics: face >= 2 && !metrics.has_italic,
                ..Default::default()
            };
            let mut job = LayoutJob::single_section(text.to_owned(), format);
            job.wrap.max_width = f32::INFINITY;
            painter.layout_job(job)
        };
        let mut characters = text.chars();
        let several;
        let line = match (characters.next(), characters.next()) {
            (None | Some(' '), None) => return,
            (Some(character), None) => &*self.known.entry((character, face)).or_insert_with(lay_out),
            _ => {
                several = lay_out();
                &several
            }
        };
        let Some(row) = line.rows.first() else { return };
        let offset = pos.to_vec2() + Vec2::new(0.0, metrics.baseline - baseline_of(line)) + row.pos.to_vec2();
        let is_picture = row.glyphs.iter().any(|glyph| glyph.is_color);
        let color = if is_picture { Color32::from_white_alpha(color.a()) } else { color };
        let again = (gain > 0.0 && !is_picture).then(|| color.gamma_multiply(gain));
        for color in again.into_iter().chain([color]) {
            let first = self.mesh.vertices.len() as u32;
            self.mesh.indices.extend(row.visuals.mesh.indices.iter().map(|index| index + first));
            let vertices = row.visuals.mesh.vertices.iter();
            self.mesh.vertices.extend(vertices.map(|v| Vertex { pos: v.pos + offset, uv: v.uv, color }));
        }
    }

    fn show(self) {
        if self.mesh.is_empty() {
            return;
        }
        let bounds = self.mesh.calc_bounds();
        // Any text will do: its row is replaced.
        let any = self.painter.layout_no_wrap(" ".to_owned(), self.metrics.font.clone(), Color32::WHITE);
        let mut text = Galley::clone(&any);
        (text.rect, text.mesh_bounds) = (bounds, bounds);
        (text.num_vertices, text.num_indices) = (self.mesh.vertices.len(), self.mesh.indices.len());
        let row = &mut text.rows[0];
        row.pos = Pos2::ZERO;
        let row = Arc::make_mut(&mut row.row);
        row.glyphs.clear();
        row.visuals = RowVisuals { mesh: self.mesh, mesh_bounds: bounds, ..Default::default() };
        self.painter.galley(Pos2::ZERO, Arc::new(text), Color32::WHITE);
    }
}

/// The baseline of a line of text, from its top.
#[cfg(hexu_ui_ghostty)]
fn baseline_of(line: &Galley) -> f32 {
    line.rows.first().and_then(|row| Some(row.pos.y + row.glyphs.first()?.pos.y)).unwrap_or_default()
}

/// Where the cells of a terminal in `pane` go.
#[cfg(hexu_ui_ghostty)]
pub(super) fn cell_area(ctx: &egui::Context, pane: Rect) -> Rect {
    let area = pane.shrink2(Vec2::new(12.0, 10.0));
    Rect::from_min_max(area.min.round_to_pixels(ctx.pixels_per_point()), area.max)
}

/// How a terminal looks in its place.
#[cfg(hexu_ui_ghostty)]
#[derive(Clone, Copy)]
pub(super) struct Look {
    pub terminal: TerminalPalette,
    /// How much its background hides of what is behind it.
    pub opacity: f32,
    /// The corners of the part in view.
    pub corners: CornerRadius,
}

#[cfg(hexu_ui_ghostty)]
impl Look {
    pub fn fill(&self, painter: &egui::Painter, pane: Rect, color: Color32) {
        let square = self.corners == CornerRadius::ZERO;
        let pane = if square { pane } else { pane.intersect(painter.clip_rect()) };
        painter.rect_filled(pane, self.corners, color.gamma_multiply(self.opacity));
    }
}

#[cfg(not(hexu_ui_ghostty))]
pub fn show(ui: &mut Ui, state: &mut AppState) {
    empty_state(
        ui,
        &state.palette,
        Icon::SquareTerminal,
        "Terminal unavailable",
        "This build does not include libghostty-vt.",
        None,
    );
}

#[cfg(not(hexu_ui_ghostty))]
pub fn show_in_pane(
    ui: &mut Ui,
    state: &mut AppState,
    _pane_id: u64,
    _terminal_id: Option<&str>,
    _is_active: bool,
) {
    show(ui, state);
}

#[cfg(hexu_ui_ghostty)]
pub fn show(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    let Some(id) = state.terminal_tabs.selected.clone() else {
        let tabs = &state.terminal_tabs;
        let connected = matches!(state.connection, ConnectionState::Connected(_));
        let has_dir = state.selected_directory().is_some();
        let can_create = connected && has_dir && !tabs.creating;
        let (icon, title, hint) = match &tabs.error {
            Some(error) => (Icon::CircleAlert, "Could not start terminal", error.as_str()),
            None if !connected => (
                Icon::SquareTerminal,
                "Not connected",
                "Terminals are available once the daemon is connected.",
            ),
            None if !has_dir => (
                Icon::SquareTerminal,
                "No workspace selected",
                "Select a workspace to open a terminal.",
            ),
            None if tabs.creating => (
                Icon::SquareTerminal,
                "Starting a terminal",
                "Starting a shell in this workspace.",
            ),
            None => (
                Icon::SquareTerminal,
                "No terminals",
                "Start a new terminal in this workspace.",
            ),
        };
        let btn_label = if tabs.error.is_some() { "Try again" } else { "New terminal" };
        let btn = can_create.then(|| TextButton::new(ButtonKind::Primary, btn_label));
        if empty_state(ui, &p, icon, title, hint, btn) {
            state.create_terminal_tab();
        }
        return;
    };
    let look = Look { terminal: state.terminal_palette(), opacity: 1.0, corners: CornerRadius::ZERO };
    show_session(ui, state, false, id, look);
}

#[cfg(hexu_ui_ghostty)]
pub fn show_in_pane(
    ui: &mut Ui,
    state: &mut AppState,
    pane_id: u64,
    terminal_id: Option<&str>,
    is_active: bool,
) {
    let p = state.palette;
    let resolved = terminal_id
        .filter(|id| {
            !state.terminal_tabs.listed
                || state.terminal_tabs.entries.iter().any(|t| t.id == *id)
        })
        .map(str::to_owned)
        .or_else(|| {
            terminal_id
                .is_none()
                .then(|| state.terminal_tabs.selected.clone())
                .flatten()
        });
    let Some(id) = resolved else {
        let tabs = &state.terminal_tabs;
        let connected = matches!(state.connection, ConnectionState::Connected(_));
        let has_dir = state.selected_directory().is_some();
        let can_create = connected && has_dir && !tabs.creating;
        let (icon, title, hint) = match &tabs.error {
            Some(error) => (Icon::CircleAlert, "Could not start terminal", error.as_str()),
            None if !connected => (
                Icon::SquareTerminal,
                "Not connected",
                "Terminals are available once the daemon is connected.",
            ),
            None if !has_dir => (
                Icon::SquareTerminal,
                "No workspace selected",
                "Select a workspace to open a terminal.",
            ),
            None if tabs.creating => (
                Icon::SquareTerminal,
                "Starting a terminal",
                "Starting a shell in this workspace.",
            ),
            None if terminal_id.is_some() => (
                Icon::SquareTerminal,
                "Terminal closed",
                "This terminal is no longer open in the current workspace.",
            ),
            None => (
                Icon::SquareTerminal,
                "No terminals",
                "Start a new terminal in this workspace.",
            ),
        };
        let btn_label = if tabs.error.is_some() { "Try again" } else { "New terminal" };
        let btn = can_create.then(|| TextButton::new(ButtonKind::Primary, btn_label));
        if empty_state(ui, &p, icon, title, hint, btn) {
            state.create_terminal_in_pane(pane_id);
        }
        return;
    };
    let look = Look { terminal: state.terminal_palette(), opacity: 1.0, corners: CornerRadius::ZERO };
    show_session_in_slot(ui, state, TerminalSlot::SplitPane(pane_id), id, look, is_active);
}

/// Paints what the Quick Terminal showed last, while it goes away.
#[cfg(hexu_ui_ghostty)]
pub(super) fn show_leaving(ui: &Ui, state: &mut AppState, pane: Rect, look: Look) {
    let chrome = state.palette;
    let metrics = CodeMetrics::new(ui.ctx(), state.config.terminal_font_size);
    let dock = state.dock_mut(true);
    let Some(grid) = &mut dock.grid else {
        look.fill(ui.painter(), pane, look.terminal.background);
        return;
    };
    let area = cell_area(ui.ctx(), pane);
    let scale = ui.ctx().pixels_per_point();
    paint_terminal(
        ui,
        pane,
        area,
        &metrics,
        scale,
        grid.render(),
        &dock.kitty_textures,
        &[],
        &[],
        None,
        true,
        &look,
        &chrome,
    );
}

#[cfg(hexu_ui_ghostty)]
pub(super) fn show_session(ui: &mut Ui, state: &mut AppState, quick: bool, id: String, look: Look) {
    let slot = if quick { TerminalSlot::Quick } else { TerminalSlot::Main };
    show_session_in_slot(ui, state, slot, id, look, true);
}

#[cfg(hexu_ui_ghostty)]
fn show_session_in_slot(
    ui: &mut Ui,
    state: &mut AppState,
    slot: TerminalSlot,
    id: String,
    mut look: Look,
    auto_focus: bool,
) {
    if super::terminal_handoff::show_with_corners(ui, state, &id, look.corners) {
        look.corners.nw = 0;
        look.corners.ne = 0;
    }
    let chrome = state.palette;
    let term = look.terminal;
    let metrics = CodeMetrics::new(ui.ctx(), state.config.terminal_font_size);
    let pane = ui.available_rect_before_wrap();
    let area = cell_area(ui.ctx(), pane);
    let (rows, cols) = metrics.size_in(area);
    let connected = matches!(state.connection, ConnectionState::Connected(_));
    let has_retained_grid = {
        let dock = state.dock_for_slot_mut(slot);
        dock.grid.is_some() && dock.shown.as_deref() == Some(id.as_str())
    };
    if !connected && !has_retained_grid {
        look.fill(ui.painter(), pane, chrome.surface0);
        let hint = "The terminal will reconnect once the daemon is connected.";
        empty_state(ui, &chrome, Icon::SquareTerminal, "Not connected", hint, None);
        return;
    }
    if connected && state.dock_for_slot_mut(slot).observing.as_ref() != Some(&id) {
        state.observe_terminal_slot(slot, Some(id.clone()), rows, cols);
    }
    let shares_colors = state.features().terminal_palette_ownership;
    let workspace_cwd: Option<PathBuf> = state
        .terminal_tabs
        .cwd
        .clone()
        .or_else(|| state.selected_directory().map(str::to_owned))
        .map(PathBuf::from);
    let anim_time = state.anim_time();
    let next_paste_id = state.next_pasted_image_id;
    let explorer_tree = &state.explorer.file_tree;
    let dock = match slot {
        TerminalSlot::Main => &mut state.terminal_dock,
        TerminalSlot::Quick => &mut state.quick_terminal.dock,
        TerminalSlot::SplitPane(pane_id) => state.split_terminal_docks.entry(pane_id).or_default(),
    };
    let reconnecting = !connected || dock.reconnecting;
    if reconnecting {
        dock.pending_input.prune(Instant::now());
    }
    let Some(grid) = &mut dock.grid else {
        look.fill(ui.painter(), pane, chrome.surface0);
        let has_error = dock.error.is_some();
        let icon = if has_error { Icon::CircleAlert } else { Icon::SquareTerminal };
        let title = if has_error { "Could not start terminal" } else { "Terminal unavailable" };
        let error = dock.error.as_deref().unwrap_or("Could not initialize the terminal.");
        empty_state(ui, &chrome, icon, title, error, None);
        return;
    };
    grid.set_colors(theme_colors(&term));
    ui.allocate_space(pane.size());
    let response = ui.interact(
        area,
        ui.scope_id().with(("terminal", slot, &id)),
        Sense::click_and_drag(),
    );
    let hover_pos = ui.input(|i| i.pointer.hover_pos());
    let bar_height = ui_row(36.0);
    let reconnecting_top_offset = if dock.find.open && !dock.find.placement_bottom {
        FIND_BAR_MARGIN + bar_height + 6.0
    } else {
        10.0
    };
    let reconnecting_rect = reconnecting.then(|| {
        reconnecting_banner_rect(
            ui,
            pane,
            reconnecting_top_offset,
            dock.pending_input.len_bytes(),
        )
    });
    let pointer_in_find_bar = dock.find.open
        && hover_pos.is_some_and(|pos| {
            let rect = dock.find.bar_rect.unwrap_or_else(|| {
                find_bar_rect(pane, FIND_BAR_WIDTH, bar_height, dock.find.placement_bottom)
            });
            rect.contains(pos)
        });
    let pointer_in_overlay = pointer_in_find_bar
        || reconnecting_rect.is_some_and(|rect| hover_pos.is_some_and(|pos| rect.contains(pos)));
    let find_input_focused = dock.find.open
        && dock
            .find
            .input_id
            .is_some_and(|fid| ui.memory(|m| m.has_focus(fid)));
    let dragging_tab = crate::ui::tab_drag::is_active(ui.ctx());
    let first_frame = dock.focus != Some(response.id);
    dock.focus = Some(response.id);
    let pressed = !dragging_tab && !pointer_in_overlay && (response.clicked() || response.drag_started());
    let pressed_down = !dragging_tab
        && !pointer_in_overlay
        && response.is_pointer_button_down_on()
        && ui.input(|i| i.pointer.primary_pressed());
    if matches!(slot, TerminalSlot::SplitPane(_)) {
        if !auto_focus {
            dock.was_active = false;
            if response.has_focus() {
                ui.memory_mut(|m| m.surrender_focus(response.id));
            }
        } else {
            let became_active = !dock.was_active;
            dock.was_active = true;
            let auto = (first_frame || became_active) && !find_input_focused;
            if (auto || pressed || pressed_down)
                && !dragging_tab
                && !dock.find.focus_input
                && !egui::Popup::is_any_open(ui.ctx())
            {
                response.request_focus();
            }
        }
    } else {
        let auto = first_frame && auto_focus && !find_input_focused;
        if (auto || pressed || pressed_down)
            && !dock.find.focus_input
            && !egui::Popup::is_any_open(ui.ctx())
        {
            response.request_focus();
        }
    }
    // The shell takes the size and colours of the device that someone uses last. A window that only
    // lays out again leaves them to a phone with the same terminal.
    let (window_focused, typed, now) = ui.input(|input| {
        let typed = input.events.iter().any(|event| {
            matches!(event, egui::Event::Text(_) | egui::Event::Key { pressed: true, .. })
        });
        (input.focused, typed, input.time)
    });
    let returned = window_focused && !std::mem::replace(&mut dock.window_focused, window_focused);
    if response.has_focus() {
        dock.claim |= returned || pressed || response.gained_focus();
        if typed {
            dock.claim |= now - dock.typed_at > CLAIM_AFTER;
            dock.typed_at = now;
        }
    }
    // Clear stale IME preedit on blur, window unfocus, popup open, or screen clear.
    if !response.has_focus()
        || !window_focused
        || egui::Popup::is_any_open(ui.ctx())
        || dock
            .ime_preedit
            .as_ref()
            .is_some_and(|p| p.erase_epoch != dock.screen_erase_epoch)
    {
        if dock.ime_preedit.take().is_some() {
            dock.interrupt_ime_once = true;
        }
    }
    let gained_focus_now = pressed || response.gained_focus();
    let claim = connected && dock.ready && std::mem::take(&mut dock.claim);
    let resize = connected
        && dock.ready
        && (claim
            || ((grid.rows, grid.cols) != (rows, cols)
                && (response.has_focus() || dock.size != Some((rows, cols)))));
    let colors = crate::protocol::TerminalColors::from(&term);
    let recolor = connected && shares_colors && dock.ready && (claim || dock.colors != Some(colors));
    if recolor {
        dock.colors = Some(colors);
    }

    let scale = ui.ctx().pixels_per_point();
    let cell_width = (metrics.column_width * scale).round().max(1.0) as u32;
    let cell_height = (metrics.row_height * scale).round().max(1.0) as u32;
    if resize {
        grid.resize(rows, cols, cell_width, cell_height);
        dock.size = Some((rows, cols));
        dock.content_revision = dock.content_revision.wrapping_add(1);
    } else {
        grid.set_cell_size(cell_width, cell_height);
    }
    let mut output = Vec::new();
    let mods = ui.input(|input| terminal_mods(input.modifiers));
    let pointer = grid.pointer();
    // As in other terminals, Shift takes the mouse back from the program.
    let to_program = dock.ready && pointer == Pointer::Program && mods & 1 == 0;
    if matches!(slot, TerminalSlot::SplitPane(_)) && to_program && !dragging_tab {
        crate::pane::scrub(area);
    }
    let (last_col, last_row) = (grid.cols - 1, grid.rows - 1);
    let cell_at = |position: Pos2| {
        let offset = position - area.min;
        (
            ((offset.x / metrics.column_width) as u16).min(last_col),
            ((offset.y / metrics.row_height) as u16).min(last_row),
        )
    };
    if response.hovered() && !dragging_tab && !pointer_in_overlay {
        use egui::MouseWheelUnit::{Line, Page, Point};
        dock.wheel_remainder += ui.input(|input| {
            input
                .events
                .iter()
                .filter_map(|event| match event {
                    egui::Event::MouseWheel { unit, delta, .. } => Some(
                        delta.y
                            * match unit {
                                Point => 1.0 / metrics.row_height,
                                Line => 3.0,
                                Page => f32::from(rows),
                            },
                    ),
                    _ => None,
                })
                .sum::<f32>()
        });
        let lines = dock.wheel_remainder.trunc() as i32;
        if lines != 0 {
            let steps = lines.unsigned_abs() as usize;
            if to_program {
                let button = if lines > 0 { mouse_button::WHEEL_UP } else { mouse_button::WHEEL_DOWN };
                let cell = hover_pos.map(cell_at).unwrap_or_default();
                output.push(grid.mouse(MouseAction::Press, button, mods, cell).repeat(steps));
            } else if pointer == Pointer::Arrows && dock.ready {
                let arrow = if lines > 0 { KeyCode::ArrowUp } else { KeyCode::ArrowDown };
                output.push(
                    grid.key(KeyInput {
                        key: arrow,
                        ..Default::default()
                    })
                    .repeat(steps),
                );
            } else {
                grid.scroll(-lines);
                dock.content_revision = dock.content_revision.wrapping_add(1);
            }
            dock.wheel_remainder -= lines as f32;
        }
    }

    // Drain any background file-existence probe completions before hover evaluation.
    drain_link_probes(&mut dock.link_hover, dock.content_revision, grid.rows);

    let mut pending_link_action: Option<LinkAction> = None;
    let can_hover_links = !dragging_tab
        && !to_program
        && !pointer_in_overlay
        && dock.mouse_button.is_none()
        && !response.dragged()
        && !egui::Popup::is_any_open(ui.ctx());
    if can_hover_links
        && response.hovered()
        && let Some(pos) = hover_pos
        && area.contains(pos)
    {
        let cell = cell_at(pos);
        update_link_hover(
            ui.ctx(),
            &mut dock.link_hover,
            grid,
            cell,
            dock.content_revision,
            workspace_cwd.as_deref(),
            explorer_tree,
        );
    } else if !super::widgets::has_open_menu(ui, &response) {
        dock.link_hover.active_index = None;
        dock.link_hover.active_cells.clear();
    }

    let hovered_link = dock.link_hover.active_link().cloned();
    if !dragging_tab && !pointer_in_overlay {
        if to_program || dock.mouse_button.is_some() {
            send_mouse(ui, dock, &response, cell_at, mods, &mut output);
        } else if hovered_link.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        } else if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
    }
    if let Some(link) = &hovered_link
        && !egui::Popup::is_any_open(ui.ctx())
    {
        let tip = link_tooltip_text(&link.kind);
        egui::Tooltip::for_enabled(&response)
            .at_pointer()
            .show(|ui| tooltip_text(ui, &chrome, &tip, None));
    }

    let mut deferred_pastes: Vec<crate::clipboard::ClipboardTerminalPaste> = Vec::new();
    let Some(grid) = &mut dock.grid else { return };
    if dragging_tab || to_program || pointer_in_overlay {
        dock.anchor = None;
    } else if response.drag_started() {
        dock.anchor = ui.input(|input| input.pointer.press_origin()).map(cell_at);
    }
    let tip = response.interact_pointer_pos().map(cell_at);
    if !dragging_tab
        && !pointer_in_overlay
        && (response.dragged() || response.drag_stopped())
        && let (Some(anchor), Some(tip)) = (dock.anchor, tip)
    {
        grid.select(anchor, tip);
    } else if !dragging_tab && !pointer_in_overlay && response.clicked() {
        let had_selection = grid.copy().is_some_and(|text| !text.is_empty());
        grid.clear_selection();
        if !had_selection && let Some(link) = hovered_link.clone() {
            let (side, shift, mod_external) = ui.input(|i| {
                (
                    i.modifiers.command,
                    i.modifiers.shift,
                    i.modifiers.command || i.modifiers.ctrl,
                )
            });
            pending_link_action = Some(match link.kind {
                TerminalLinkKind::Url(url) => {
                    let external = if crate::browser::is_file_url(&url) {
                        mod_external || shift
                    } else {
                        shift
                    };
                    LinkAction::OpenUrl { url, external }
                }
                TerminalLinkKind::LocalFile { path, line, .. } => {
                    if side {
                        LinkAction::OpenFileSide { path, line }
                    } else {
                        LinkAction::OpenFileMain { path, line }
                    }
                }
            });
        }
    }

    // Snapshot hovered link when opening the right-click context menu.
    if response.secondary_clicked()
        || (response.hovered() && ui.input(|i| i.pointer.secondary_pressed()))
    {
        dock.link_hover.menu_link = hovered_link.clone();
    }
    let menu_open = super::widgets::has_open_menu(ui, &response);
    if !menu_open && !response.secondary_clicked() {
        dock.link_hover.menu_link = None;
    }
    let menu_link = dock.link_hover.menu_link.clone();
    let copy_shortcut = if cfg!(target_os = "macos") { "Cmd+C" } else { "Ctrl+Shift+C" };
    let paste_shortcut = if cfg!(target_os = "macos") { "Cmd+V" } else { "Ctrl+Shift+V" };
    let menu = |ui: &mut Ui| {
        if let Some(link) = &menu_link {
            match &link.kind {
                TerminalLinkKind::Url(url) => {
                    let open = MenuRow {
                        icon: Some(Icon::Globe),
                        label: "Open link",
                        ..Default::default()
                    };
                    if menu_row(ui, &chrome, open).clicked() {
                        pending_link_action = Some(LinkAction::OpenUrl {
                            url: url.clone(),
                            external: false,
                        });
                    }
                    let external = MenuRow {
                        icon: Some(Icon::ExternalLink),
                        label: "Open externally",
                        ..Default::default()
                    };
                    if menu_row(ui, &chrome, external).clicked() {
                        pending_link_action = Some(LinkAction::OpenUrl {
                            url: url.clone(),
                            external: true,
                        });
                    }
                    let copy_link = MenuRow {
                        icon: Some(Icon::Link),
                        label: "Copy link",
                        ..Default::default()
                    };
                    if menu_row(ui, &chrome, copy_link).clicked() {
                        write_clipboard_text(ui.ctx(), url);
                    }
                }
                TerminalLinkKind::LocalFile { path, line, .. } => {
                    let open_file = MenuRow {
                        icon: Some(Icon::FileText),
                        label: "Open file",
                        ..Default::default()
                    };
                    if menu_row(ui, &chrome, open_file).clicked() {
                        pending_link_action = Some(LinkAction::OpenFileMain {
                            path: path.clone(),
                            line: *line,
                        });
                    }
                    let open_side = MenuRow {
                        icon: Some(Icon::Columns2),
                        label: "Open in side explorer",
                        ..Default::default()
                    };
                    if menu_row(ui, &chrome, open_side).clicked() {
                        pending_link_action = Some(LinkAction::OpenFileSide {
                            path: path.clone(),
                            line: *line,
                        });
                    }
                    let copy_path = MenuRow {
                        icon: Some(Icon::Copy),
                        label: "Copy path",
                        ..Default::default()
                    };
                    if menu_row(ui, &chrome, copy_path).clicked() {
                        let text = path.to_string_lossy();
                        write_clipboard_text(ui.ctx(), &text);
                    }
                }
            }
            menu_separator(ui, &chrome);
        }
        let copy = MenuRow {
            icon: Some(Icon::Copy),
            label: "Copy",
            shortcut: copy_shortcut,
            ..Default::default()
        };
        let selected = grid.copy().filter(|text| !text.is_empty());
        let row = ui.add_enabled_ui(selected.is_some(), |ui| menu_row(ui, &chrome, copy)).inner;
        if let Some(text) = selected.filter(|_| row.clicked()) {
            write_clipboard_text(ui.ctx(), &text);
        }
        let paste = MenuRow {
            icon: Some(Icon::ClipboardPaste),
            label: "Paste",
            shortcut: paste_shortcut,
            ..Default::default()
        };
        let row = ui.add_enabled_ui(dock.ready, |ui| menu_row(ui, &chrome, paste)).inner;
        if row.clicked()
            && let Some(pasted) = crate::clipboard::read_clipboard_for_terminal(next_paste_id)
        {
            match pasted {
                crate::clipboard::ClipboardTerminalPaste::Text(text) => {
                    if let Some(bytes) = grid.paste(&text) {
                        output.push(bytes);
                    }
                }
                other => deferred_pastes.push(other),
            }
        }
        let select_all = MenuRow {
            icon: Some(Icon::ListChecks),
            label: "Select all",
            ..Default::default()
        };
        if menu_row(ui, &chrome, select_all).clicked() {
            grid.select_all();
        }
    };
    if !to_program || menu_open {
        context_menu(&response, menu);
    }
    let can_encode_input = dock.ready || reconnecting;
    if response.has_focus() && !find_input_focused && !egui::Popup::is_any_open(ui.ctx()) {
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            )
        });
        let events = ui.input(|input| input.events.clone());
        let events = if reconnecting {
            events
        } else {
            with_typed_ahead(&mut dock.typed_ahead, dock.ready, events)
        };
        let ctx = ui.ctx().clone();
        encode_events_with_ime(
            grid,
            &mut dock.held_keys,
            &mut dock.ime_preedit,
            dock.screen_erase_epoch,
            &mut dock.interrupt_ime_once,
            can_encode_input,
            &events,
            &mut output,
            |text| write_clipboard_text(&ctx, text),
            || match crate::clipboard::read_clipboard_for_terminal(next_paste_id) {
                Some(crate::clipboard::ClipboardTerminalPaste::Text(text)) => Some(text),
                Some(other) => {
                    deferred_pastes.push(other);
                    None
                }
                None => None,
            },
        );
    } else {
        dock.held_keys.clear();
    }

    // Drive incremental terminal search while the inline find bar is open.
    let mut search_spans: Vec<SearchSpan> = Vec::new();
    let bar_width = find_bar_rect(pane, FIND_BAR_WIDTH, bar_height, false).width();
    if dock.find.open {
        if dock.find.query != dock.find.applied_query {
            grid.search_set(&dock.find.query);
            dock.find.applied_query = dock.find.query.clone();
            dock.find.needs_initial_select = !dock.find.query.is_empty();
            dock.find.total = 0;
            dock.find.current = None;
        }
        if !dock.find.query.is_empty() {
            let status = grid.search_advance(SEARCH_TICKS_PER_FRAME);
            dock.find.searching = status != SearchStatus::Complete;
            if dock.find.searching {
                ui.ctx().request_repaint();
            }
            if let Some(forward) = dock.find.pending_step.take() {
                if forward {
                    grid.search_select_newer();
                } else {
                    grid.search_select_older();
                }
                dock.content_revision = dock.content_revision.wrapping_add(1);
            }
            let mut results = grid.search_results();
            if dock.find.needs_initial_select && results.total > 0 {
                dock.find.needs_initial_select = false;
                grid.search_select_older();
                dock.content_revision = dock.content_revision.wrapping_add(1);
                results = grid.search_results();
            }
            dock.find.total = results.total;
            dock.find.current = results.current;
            search_spans = results.spans;
        } else {
            dock.find.searching = false;
            dock.find.total = 0;
            dock.find.current = None;
            dock.find.pending_step = None;
        }
    } else if !dock.find.applied_query.is_empty() {
        grid.search_set("");
        dock.find.applied_query.clear();
    }

    let now_ms = (now * 1000.0).max(0.0) as u64;
    if let Some(delay_ms) = grid.tick_animations(now_ms) {
        ui.ctx().request_repaint_after(Duration::from_millis(delay_ms));
    }
    let frame = grid.render();
    if dock.kitty_storage_gen != frame.kitty_storage_gen
        || dock.kitty_textures.len() > frame.images.len().saturating_add(32)
    {
        dock.kitty_storage_gen = frame.kitty_storage_gen;
        let visible: HashSet<(u32, u64)> = frame
            .images
            .iter()
            .map(|image| (image.image_id, image.generation))
            .collect();
        dock.kitty_textures.retain(|key, _| visible.contains(key));
    }
    for placement in &frame.images {
        let key = (placement.image_id, placement.generation);
        if !dock.kitty_textures.contains_key(&key)
            && let Some(pixels) = grid.kitty_image(placement.image_id)
        {
            let color_image = ColorImage::from_rgba_unmultiplied(
                [pixels.width as usize, pixels.height as usize],
                &pixels.rgba,
            );
            let texture = ui.ctx().load_texture(
                format!("hexu_ui_kitty_{}_{}", placement.image_id, placement.generation),
                color_image,
                TextureOptions::LINEAR,
            );
            dock.kitty_textures
                .insert(key, (texture, [pixels.width, pixels.height]));
        }
    }

    let active_match_rect = active_search_match_rect(area, &metrics, scale, &search_spans);
    if dock.find.open {
        dock.find.placement_bottom = should_place_find_bar_bottom(
            pane,
            Vec2::new(bar_width, bar_height),
            active_match_rect,
        );
    }

    let ime_cursor_rect = paint_terminal(
        ui,
        pane,
        area,
        &metrics,
        scale,
        frame,
        &dock.kitty_textures,
        &search_spans,
        &dock.link_hover.active_cells,
        dock.ime_preedit.as_ref(),
        response.has_focus(),
        &look,
        &chrome,
    );
    if response.has_focus() && !find_input_focused && !egui::Popup::is_any_open(ui.ctx()) {
        let should_interrupt = std::mem::take(&mut dock.interrupt_ime_once);
        ui.ctx().output_mut(|o| {
            o.ime = Some(IMEOutput {
                purpose: egui::IMEPurpose::Terminal,
                rect: area,
                cursor_rect: ime_cursor_rect,
                should_interrupt_composition: should_interrupt,
            });
        });
    }

    if dock.find.open {
        let find_id = ui.scope_id().with(("terminal_find", slot, &id));
        let bar_rect = find_bar_rect(pane, bar_width, bar_height, dock.find.placement_bottom);
        dock.find.bar_rect = Some(bar_rect);
        let order = if slot == TerminalSlot::Quick {
            egui::Order::Foreground
        } else {
            egui::Order::Middle
        };
        let (closed, step) = show_terminal_find_bar(
            ui.ctx(),
            find_id,
            bar_rect,
            order,
            &chrome,
            &mut dock.find,
            anim_time,
        );
        if let Some(forward) = step {
            dock.find.pending_step = Some(forward);
            ui.ctx().request_repaint();
        }
        if closed {
            dock.find.close();
            if let Some(grid) = &mut dock.grid {
                grid.search_set("");
            }
            dock.find.applied_query.clear();
            response.request_focus();
            ui.ctx().request_repaint();
        }
    } else {
        dock.find.bar_rect = None;
    }

    let buffered_bytes = if reconnecting {
        let now_inst = Instant::now();
        for data in output.drain(..).filter(|data| !data.is_empty()) {
            dock.pending_input.push(data, now_inst);
        }
        dock.pending_input.len_bytes()
    } else {
        0
    };
    let banner_top_offset = if dock.find.open && !dock.find.placement_bottom {
        FIND_BAR_MARGIN + bar_height + 6.0
    } else {
        10.0
    };
    if reconnecting
        && paint_reconnecting_banner(
            ui,
            pane,
            banner_top_offset,
            slot,
            &id,
            buffered_bytes,
            &chrome,
        )
    {
        dock.pending_input.clear();
    }
    if let Some(error) = dock.error.as_deref() {
        let painter = ui.painter().with_clip_rect(pane);
        let font = ui_font(Weight::Regular, 12.0);
        let ink = chrome.status_text(chrome.status_danger, chrome.surface1);
        let icon_size = icon_px(14.0);
        let icon_gap = 6.0;
        let right_limit = if dock.find.open
            && dock.find.placement_bottom
            && let Some(find_rect) = dock.find.bar_rect
        {
            (find_rect.left() - 8.0).max(area.left() + 80.0)
        } else {
            area.right()
        };
        let avail_rect = Rect::from_min_max(area.min, Pos2::new(right_limit, area.bottom()));
        let wrap_w = (avail_rect.width() - 20.0 - icon_size - icon_gap).max(40.0);
        let galley = painter.layout(error.to_owned(), font, ink, wrap_w);
        let content_size = Vec2::new(
            icon_size + icon_gap + galley.size().x,
            galley.size().y.max(icon_size),
        );
        let content = Align2::LEFT_BOTTOM
            .align_size_within_rect(content_size, avail_rect.shrink2(Vec2::new(10.0, 6.0)));
        let back = content
            .expand2(Vec2::new(10.0, 6.0))
            .intersect(pane)
            .round_to_pixels(scale);
        let err_resp = ui.interact(
            back,
            ui.scope_id().with(("terminal_error_banner", slot, &id)),
            Sense::hover(),
        );
        let spoken = error.to_owned();
        err_resp.widget_info(move || {
            egui::WidgetInfo::labeled(egui::Role::Label, true, spoken.clone())
        });
        let corner = if chrome.win2k || chrome.macos9 || chrome.nextstep {
            CornerRadius::ZERO
        } else if chrome.winxp {
            CornerRadius::same(4)
        } else {
            CornerRadius::same(6)
        };
        if chrome.win2k {
            crate::win2k::paint_bevel(&painter, back, chrome.surface1, crate::win2k::Edge::Raised);
        } else {
            let stroke = if chrome.high_contrast {
                Stroke::new(1.5, ink)
            } else {
                Stroke::new(1.0, ink.gamma_multiply(0.55))
            };
            painter.rect(back, corner, chrome.surface1, stroke, StrokeKind::Inside);
            if let Some(g) = chrome.glass {
                super::glass::paint_top_specular_rim(
                    &painter,
                    back,
                    f32::from(corner.nw),
                    g.rim_top.gamma_multiply(0.75),
                );
            }
        }
        let icon_center = Pos2::new(
            content.left() + icon_size * 0.5,
            content.center().y,
        )
        .round_to_pixels(scale);
        crate::ui::widgets::paint_icon_at(
            ui.ctx(),
            &painter,
            Icon::CircleAlert,
            icon_center,
            icon_size,
            ink,
        );
        let text_pos = Pos2::new(
            content.left() + icon_size + icon_gap,
            (content.center().y - galley.size().y * 0.5).max(content.top()),
        )
        .round_to_pixels(scale);
        painter.galley(text_pos, galley, ink);
    }
    if resize {
        state.send_cmd(UiCommand::ResizeTerminal {
            terminal_id: id.clone(),
            rows,
            cols,
            claim,
        });
    }
    if recolor {
        state.send_cmd(UiCommand::ColorTerminal {
            terminal_id: id.clone(),
            colors,
            claim,
        });
    }
    if !reconnecting {
        for data in output.into_iter().filter(|data| !data.is_empty()) {
            state.send_cmd(UiCommand::SendTerminalInput {
                terminal_id: id.clone(),
                data,
            });
        }
    }
    if let Some(action) = pending_link_action {
        execute_link_action(ui.ctx(), state, workspace_cwd.as_deref(), action);
    }
    if gained_focus_now {
        state.focus_terminal_tab(&id);
    }
    for pasted in deferred_pastes {
        if matches!(pasted, crate::clipboard::ClipboardTerminalPaste::Image(_)) {
            state.next_pasted_image_id += 1;
        }
        state.handle_terminal_paste(id.clone(), pasted);
    }
}

/// Computes the bounding rect of the "Reconnecting" status pill so pointer hit-testing
/// and layout stay aligned without overlapping the terminal find bar.
#[cfg(hexu_ui_ghostty)]
fn reconnecting_banner_rect(
    ui: &Ui,
    pane: Rect,
    top_offset: f32,
    buffered_bytes: usize,
) -> Rect {
    let ppp = ui.ctx().pixels_per_point();
    let label = if buffered_bytes > 0 {
        format!("Reconnecting ({buffered_bytes} B queued)")
    } else {
        "Reconnecting".to_owned()
    };
    let font = ui_font(Weight::Medium, 11.5);
    let text_galley = cached_no_wrap_galley(ui.painter(), &label, font.clone(), Color32::PLACEHOLDER);
    let clear_pad_x = 6.0;
    let gap = 6.0;
    let clear_w = if buffered_bytes > 0 {
        let clear_galley = cached_no_wrap_galley(ui.painter(), "Clear", font, Color32::PLACEHOLDER);
        (clear_galley.size().x + clear_pad_x * 2.0).ceil() + gap
    } else {
        0.0
    };
    let pad_x = 10.0;
    let pad_y = 5.0;
    let icon_size = icon_px(12.0);
    let margin = 10.0;
    let max_w = (pane.width() - 2.0 * margin).max(80.0);
    let pill_w = (pad_x * 2.0 + icon_size + gap + text_galley.size().x + clear_w)
        .ceil()
        .min(max_w);
    let pill_h = (text_galley.size().y.max(icon_size) + pad_y * 2.0).ceil();
    let pill_pos = Pos2::new(
        (pane.right() - margin - pill_w).max(pane.left() + margin),
        pane.top() + top_offset,
    )
    .round_to_pixels(ppp);
    Rect::from_min_size(pill_pos, Vec2::new(pill_w, pill_h))
}

/// Paints a non-intrusive, Palette-colored "Reconnecting" status pill in the top-right
/// of the terminal pane. Returns `true` if the user clicked the Clear button to discard
/// buffered keystrokes.
#[cfg(hexu_ui_ghostty)]
fn paint_reconnecting_banner(
    ui: &mut Ui,
    pane: Rect,
    top_offset: f32,
    slot: TerminalSlot,
    terminal_id: &str,
    buffered_bytes: usize,
    chrome: &Palette,
) -> bool {
    let ppp = ui.ctx().pixels_per_point();
    let painter = ui.painter().with_clip_rect(pane);
    let label = if buffered_bytes > 0 {
        format!("Reconnecting ({buffered_bytes} B queued)")
    } else {
        "Reconnecting".to_owned()
    };
    let font = ui_font(Weight::Medium, 11.5);
    let text_galley = cached_no_wrap_galley(&painter, &label, font.clone(), chrome.foreground);
    let clear_galley = (buffered_bytes > 0)
        .then(|| cached_no_wrap_galley(&painter, "Clear", font, Color32::PLACEHOLDER));

    let pad_x = 10.0;
    let icon_size = icon_px(12.0);
    let gap = 6.0;
    let clear_pad_x = 6.0;
    let pill_rect = reconnecting_banner_rect(ui, pane, top_offset, buffered_bytes);
    let pill_h = pill_rect.height();

    let pill_resp = ui.interact(
        pill_rect,
        ui.scope_id().with(("terminal_reconnecting_pill", slot, terminal_id)),
        Sense::hover(),
    );
    let spoken = if buffered_bytes > 0 {
        format!("Terminal reconnecting, {buffered_bytes} bytes of input queued")
    } else {
        "Terminal reconnecting".to_owned()
    };
    pill_resp.widget_info(move || egui::WidgetInfo::labeled(egui::Role::Label, true, spoken.clone()));

    let warn = chrome.status_text(chrome.status_warning, chrome.surface1);
    let corner = if chrome.win2k || chrome.macos9 || chrome.nextstep {
        CornerRadius::ZERO
    } else if chrome.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same((pill_h * 0.5).round() as u8)
    };
    if chrome.win2k {
        crate::win2k::paint_bevel(&painter, pill_rect, chrome.surface1, crate::win2k::Edge::Raised);
    } else {
        let stroke = Stroke::new(if chrome.high_contrast { 2.0 } else { 1.0 }, warn);
        painter.rect(
            pill_rect,
            corner,
            chrome.surface1,
            stroke,
            egui::StrokeKind::Inside,
        );
        if let Some(g) = chrome.glass {
            super::glass::paint_top_specular_rim(
                &painter,
                pill_rect,
                f32::from(corner.nw),
                g.rim_top.gamma_multiply(0.75),
            );
        }
    }

    let icon_center = Pos2::new(pill_rect.left() + pad_x + icon_size * 0.5, pill_rect.center().y)
        .round_to_pixels(ppp);
    crate::ui::widgets::paint_icon_at(
        ui.ctx(),
        &painter,
        Icon::RefreshCw,
        icon_center,
        icon_size,
        warn,
    );

    let mut cleared = false;
    let clear_reserved = clear_galley
        .as_ref()
        .map_or(0.0, |g| (g.size().x + clear_pad_x * 2.0).ceil() + gap);
    let text_left = pill_rect.left() + pad_x + icon_size + gap;
    let text_clip_right = (pill_rect.right() - pad_x - clear_reserved).max(text_left);
    let text_clip = Rect::from_x_y_ranges(text_left..=text_clip_right, pill_rect.y_range())
        .intersect(painter.clip_rect());
    let text_pos = Pos2::new(
        text_left,
        row_galley_top(&painter, pill_rect.center().y, &text_galley),
    )
    .round_to_pixels(ppp);
    painter
        .with_clip_rect(text_clip)
        .galley(text_pos, text_galley, chrome.foreground);

    if let Some(clear_galley) = clear_galley {
        let btn_w = (clear_galley.size().x + clear_pad_x * 2.0)
            .ceil()
            .min((pill_rect.width() - pad_x * 2.0).max(0.0));
        let btn_h = (pill_h - 6.0).max(14.0).round();
        let btn_rect = Rect::from_min_size(
            Pos2::new(
                (pill_rect.right() - pad_x - btn_w).max(pill_rect.left() + pad_x),
                pill_rect.center().y - btn_h * 0.5,
            )
            .round_to_pixels(ppp),
            Vec2::new(btn_w, btn_h),
        );
        let btn_resp = ui.interact(
            btn_rect,
            ui.scope_id().with(("terminal_reconnecting_clear", slot, terminal_id)),
            Sense::click(),
        );
        btn_resp.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                true,
                "Discard queued terminal input",
            )
        });
        let hovered = btn_resp.hovered();
        let pressed = btn_resp.is_pointer_button_down_on();
        let focused = btn_resp.has_focus();
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let fill = if pressed {
            chrome.surface3
        } else if hovered {
            chrome.surface2
        } else {
            chrome.surface0
        };
        if chrome.win2k {
            crate::win2k::paint_bevel(
                &painter,
                btn_rect,
                fill,
                if pressed {
                    crate::win2k::Edge::Sunken
                } else {
                    crate::win2k::Edge::Raised
                },
            );
        } else if chrome.winxp {
            crate::winxp::paint_button(
                &painter,
                btn_rect,
                crate::winxp::XpButtonKind::Standard,
                hovered,
                pressed,
                focused,
                false,
            );
        } else {
            let stroke = if focused {
                Stroke::new(if chrome.high_contrast { 2.0 } else { 1.5 }, chrome.border_focus)
            } else if chrome.high_contrast {
                Stroke::new(1.5, chrome.border_accent)
            } else {
                Stroke::new(1.0, chrome.border)
            };
            let btn_corner = if chrome.macos9 || chrome.nextstep {
                CornerRadius::ZERO
            } else {
                CornerRadius::same((btn_h * 0.5).round() as u8)
            };
            painter.rect(
                btn_rect,
                btn_corner,
                fill,
                stroke,
                egui::StrokeKind::Inside,
            );
            if let Some(g) = chrome.glass
                && (hovered || focused)
            {
                super::glass::paint_top_specular_rim(
                    &painter,
                    btn_rect,
                    f32::from(btn_corner.nw),
                    g.rim_top.gamma_multiply(0.70),
                );
            }
        }
        let clear_pos = Pos2::new(
            btn_rect.center().x - clear_galley.size().x * 0.5,
            row_galley_top(&painter, btn_rect.center().y, &clear_galley),
        )
        .round_to_pixels(ppp);
        let clear_color = if hovered || pressed || chrome.high_contrast {
            chrome.foreground
        } else {
            chrome.foreground_muted
        };
        painter.galley(clear_pos, clear_galley, clear_color);
        if tooltip(btn_resp, chrome, "Discard queued input", None).clicked() {
            cleared = true;
        }
    }
    cleared
}

/// Buffers input until the terminal is ready and flushes it before new input.
#[cfg(hexu_ui_ghostty)]
fn with_typed_ahead(held: &mut Vec<egui::Event>, ready: bool, new: Vec<egui::Event>) -> Vec<egui::Event> {
    use egui::Event;
    if ready && held.is_empty() {
        return new;
    }
    let input = |event: &Event| matches!(event, Event::Text(_) | Event::Key { .. } | Event::Paste(_) | Event::Ime(_));
    held.extend(new.into_iter().filter(input));
    if ready { std::mem::take(held) } else { Vec::new() }
}

#[cfg(hexu_ui_ghostty)]
fn terminal_mods(modifiers: egui::Modifiers) -> u8 {
    u8::from(modifiers.shift)
        | (u8::from(modifiers.ctrl) << 1)
        | (u8::from(modifiers.alt) << 2)
}

#[cfg(hexu_ui_ghostty)]
fn key_event_mods(modifiers: egui::Modifiers, held_keys: &[Key]) -> u16 {
    let mut mods = u16::from(terminal_mods(modifiers));
    if held_keys.iter().any(|key| matches!(key, Key::SuperLeft | Key::SuperRight)) {
        mods |= key_mods::SUPER;
    }
    mods
}

#[cfg(all(test, hexu_ui_ghostty))]
fn encode_events(
    grid: &mut crate::terminal::Terminal,
    held_keys: &mut Vec<Key>,
    ready: bool,
    events: &[egui::Event],
    output: &mut Vec<String>,
    on_copy: impl FnMut(&str),
    on_paste: impl FnMut() -> Option<String>,
) {
    let mut preedit = None;
    let mut interrupt = false;
    encode_events_with_ime(
        grid,
        held_keys,
        &mut preedit,
        0,
        &mut interrupt,
        ready,
        events,
        output,
        on_copy,
        on_paste,
    );
}

#[cfg(hexu_ui_ghostty)]
#[allow(clippy::too_many_arguments)]
fn encode_events_with_ime(
    grid: &mut crate::terminal::Terminal,
    held_keys: &mut Vec<Key>,
    ime_preedit: &mut Option<TerminalImePreedit>,
    screen_erase_epoch: u64,
    interrupt_ime: &mut bool,
    ready: bool,
    events: &[egui::Event],
    output: &mut Vec<String>,
    mut on_copy: impl FnMut(&str),
    mut on_paste: impl FnMut() -> Option<String>,
) {
    use egui::Event;

    let mut i = 0;
    while i < events.len() {
        match &events[i] {
            Event::Copy => {
                if let Some(text) = grid.copy() {
                    on_copy(&text);
                } else if ready && !cfg!(target_os = "macos") {
                    if !held_keys.contains(&Key::C) {
                        held_keys.push(Key::C);
                    }
                    output.push(grid.key(KeyInput {
                        key: KeyCode::C,
                        action: KeyAction::Press,
                        mods: key_mods::CTRL,
                        unshifted: Some('c'),
                        text: "c",
                        ..Default::default()
                    }));
                }
            }
            Event::Cut if ready && !cfg!(target_os = "macos") => {
                if !held_keys.contains(&Key::X) {
                    held_keys.push(Key::X);
                }
                output.push(grid.key(KeyInput {
                    key: KeyCode::X,
                    action: KeyAction::Press,
                    mods: key_mods::CTRL,
                    unshifted: Some('x'),
                    text: "x",
                    ..Default::default()
                }));
            }
            Event::Paste(text) if ready => {
                if ime_preedit.take().is_some() {
                    *interrupt_ime = true;
                }
                output.extend(grid.paste(text));
            }
            Event::Text(text) if ready && !text.is_empty() && !text.chars().any(char::is_control) => {
                output.push(text.clone());
            }
            Event::Ime(egui::ImeEvent::Preedit {
                text,
                active_range_chars,
            }) => {
                if text.is_empty() {
                    *ime_preedit = None;
                } else {
                    if ime_preedit.is_none() {
                        grid.scroll_to_bottom();
                    }
                    *ime_preedit = Some(TerminalImePreedit {
                        text: text.clone(),
                        active_range_chars: active_range_chars.clone(),
                        erase_epoch: screen_erase_epoch,
                    });
                }
            }
            Event::Ime(egui::ImeEvent::Commit(text)) => {
                *ime_preedit = None;
                if ready && !text.is_empty() {
                    output.push(text.clone());
                }
            }
            Event::Key {
                key,
                physical_key,
                pressed,
                repeat,
                modifiers,
            } if ready => {
                if *pressed && *key == Key::Escape && ime_preedit.take().is_some() {
                    *interrupt_ime = true;
                    i += 1;
                    continue;
                }
                let paired_text = if *pressed {
                    match events.get(i + 1) {
                        Some(Event::Text(text))
                            if !text.is_empty() && !text.chars().any(char::is_control) =>
                        {
                            Some(text.as_str())
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                if *pressed && modifiers.command && modifiers.shift && *key == Key::C {
                    if let Some(text) = grid.copy() {
                        on_copy(&text);
                    }
                    if paired_text.is_some() {
                        i += 1;
                    }
                } else if *pressed && modifiers.command && modifiers.shift && *key == Key::V {
                    if let Some(text) = on_paste() {
                        output.extend(grid.paste(&text));
                    }
                    if paired_text.is_some() {
                        i += 1;
                    }
                } else if !modifiers.mac_cmd {
                    let physical = physical_key.unwrap_or(*key);
                    let code = ghostty_key(physical);
                    let functional = is_functional_key(physical);
                    let unshifted = unshifted_char(*key, *physical_key, *modifiers);
                    if !*pressed {
                        if let Some(pos) = held_keys.iter().position(|held| held == key) {
                            let mods = key_event_mods(*modifiers, held_keys);
                            held_keys.remove(pos);
                            if code != KeyCode::Unidentified || unshifted.is_some() {
                                output.push(grid.key(KeyInput {
                                    key: code,
                                    action: KeyAction::Release,
                                    mods,
                                    unshifted,
                                    ..Default::default()
                                }));
                            }
                        }
                    } else {
                        if !held_keys.contains(key) {
                            held_keys.push(*key);
                        }
                        let mut mods = key_event_mods(*modifiers, held_keys);
                        // Modifier key presses may arrive before egui updates `modifiers`.
                        mods |= modifier_bit_for_key(physical);
                        let action = if *repeat {
                            KeyAction::Repeat
                        } else {
                            KeyAction::Press
                        };
                        let mut consumed_mods = 0u16;
                        let mut fallback = [0u8; 4];
                        let text: &str = if functional {
                            ""
                        } else if let Some(typed) = paired_text {
                            i += 1;
                            if modifiers.shift
                                && unshifted.is_none_or(|plain| {
                                    typed != plain.encode_utf8(&mut [0u8; 4])
                                })
                            {
                                consumed_mods |= key_mods::SHIFT;
                            }
                            if modifiers.alt && !typed.is_ascii() {
                                consumed_mods |= key_mods::ALT;
                            }
                            typed
                        } else if mods & (key_mods::CTRL | key_mods::ALT | key_mods::SUPER) != 0 {
                            if let Some(ch) = shifted_or_unshifted_char(*key, unshifted, modifiers.shift)
                            {
                                ch.encode_utf8(&mut fallback)
                            } else {
                                ""
                            }
                        } else {
                            // Unmodified non-functional key with no Event::Text (e.g. Compose dead key).
                            ""
                        };
                        if functional
                            || paired_text.is_some()
                            || (mods & (key_mods::CTRL | key_mods::ALT | key_mods::SUPER) != 0
                                && (code != KeyCode::Unidentified || unshifted.is_some()))
                        {
                            output.push(grid.key(KeyInput {
                                key: code,
                                action,
                                mods,
                                consumed_mods,
                                unshifted,
                                text,
                            }));
                        }
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
}

/// Forwards pointer presses, releases, and drags to terminal program.
#[cfg(hexu_ui_ghostty)]
fn send_mouse(
    ui: &Ui,
    dock: &mut crate::state::TerminalDock,
    response: &egui::Response,
    cell_at: impl Fn(Pos2) -> (u16, u16),
    mods: u8,
    output: &mut Vec<String>,
) {
    use egui::PointerButton::{Middle, Primary, Secondary};
    let Some(grid) = &mut dock.grid else { return };
    let code = |button| match button {
        Primary => Some(mouse_button::LEFT),
        Middle => Some(mouse_button::MIDDLE),
        Secondary => Some(mouse_button::RIGHT),
        _ => None,
    };
    for event in ui.input(|input| input.events.clone()) {
        match event {
            egui::Event::PointerButton { pos, button, pressed, .. } => {
                let Some(code) = code(button) else { continue };
                let action = if pressed { MouseAction::Press } else { MouseAction::Release };
                if pressed && response.hovered() {
                    dock.mouse_button = Some(button);
                } else if pressed || dock.mouse_button.take() != Some(button) {
                    continue;
                }
                dock.mouse_cell = Some(cell_at(pos));
                output.push(grid.mouse(action, code, mods, cell_at(pos)));
            }
            egui::Event::PointerMoved(pos) if response.hovered() || dock.mouse_button.is_some() => {
                let cell = cell_at(pos);
                if dock.mouse_cell.replace(cell) != Some(cell) {
                    let held = dock.mouse_button.and_then(code).unwrap_or(mouse_button::NONE);
                    output.push(grid.mouse(MouseAction::Motion, held, mods, cell));
                }
            }
            _ => {}
        }
    }
}

#[cfg(hexu_ui_ghostty)]
fn modifier_bit_for_key(key: Key) -> u16 {
    match key {
        Key::ShiftLeft | Key::ShiftRight => key_mods::SHIFT,
        Key::ControlLeft | Key::ControlRight => key_mods::CTRL,
        Key::AltLeft | Key::AltRight => key_mods::ALT,
        Key::SuperLeft | Key::SuperRight => key_mods::SUPER,
        _ => 0,
    }
}

#[cfg(hexu_ui_ghostty)]
fn is_functional_key(key: Key) -> bool {
    matches!(
        key,
        Key::Enter
            | Key::Backspace
            | Key::Tab
            | Key::Escape
            | Key::ArrowUp
            | Key::ArrowDown
            | Key::ArrowLeft
            | Key::ArrowRight
            | Key::Home
            | Key::End
            | Key::PageUp
            | Key::PageDown
            | Key::Insert
            | Key::Delete
            | Key::F1
            | Key::F2
            | Key::F3
            | Key::F4
            | Key::F5
            | Key::F6
            | Key::F7
            | Key::F8
            | Key::F9
            | Key::F10
            | Key::F11
            | Key::F12
            | Key::F13
            | Key::F14
            | Key::F15
            | Key::F16
            | Key::F17
            | Key::F18
            | Key::F19
            | Key::F20
            | Key::F21
            | Key::F22
            | Key::F23
            | Key::F24
            | Key::F25
            | Key::ShiftLeft
            | Key::ShiftRight
            | Key::ControlLeft
            | Key::ControlRight
            | Key::AltLeft
            | Key::AltRight
            | Key::SuperLeft
            | Key::SuperRight
            | Key::CapsLock
            | Key::NumLock
            | Key::ScrollLock
            | Key::PrintScreen
            | Key::Pause
            | Key::Menu
    )
}

#[cfg(hexu_ui_ghostty)]
fn ghostty_key(key: Key) -> KeyCode {
    match key {
        Key::Enter => KeyCode::Enter,
        Key::Backspace => KeyCode::Backspace,
        Key::Tab => KeyCode::Tab,
        Key::Escape => KeyCode::Escape,
        Key::ArrowUp => KeyCode::ArrowUp,
        Key::ArrowDown => KeyCode::ArrowDown,
        Key::ArrowLeft => KeyCode::ArrowLeft,
        Key::ArrowRight => KeyCode::ArrowRight,
        Key::Home => KeyCode::Home,
        Key::End => KeyCode::End,
        Key::PageUp => KeyCode::PageUp,
        Key::PageDown => KeyCode::PageDown,
        Key::Insert => KeyCode::Insert,
        Key::Delete => KeyCode::Delete,
        Key::Space => KeyCode::Space,
        Key::Backtick => KeyCode::Backquote,
        Key::Minus => KeyCode::Minus,
        Key::Equals | Key::Plus => KeyCode::Equal,
        Key::OpenBracket | Key::OpenCurlyBracket => KeyCode::BracketLeft,
        Key::CloseBracket | Key::CloseCurlyBracket => KeyCode::BracketRight,
        Key::Backslash | Key::Pipe => KeyCode::Backslash,
        Key::Semicolon | Key::Colon => KeyCode::Semicolon,
        Key::Quote => KeyCode::Quote,
        Key::Comma => KeyCode::Comma,
        Key::Period => KeyCode::Period,
        Key::Slash | Key::Questionmark => KeyCode::Slash,
        Key::Exclamationmark => KeyCode::Digit1,
        Key::IntlBackslash => KeyCode::IntlBackslash,
        Key::ShiftLeft => KeyCode::ShiftLeft,
        Key::ShiftRight => KeyCode::ShiftRight,
        Key::ControlLeft => KeyCode::ControlLeft,
        Key::ControlRight => KeyCode::ControlRight,
        Key::AltLeft => KeyCode::AltLeft,
        Key::AltRight => KeyCode::AltRight,
        Key::SuperLeft => KeyCode::MetaLeft,
        Key::SuperRight => KeyCode::MetaRight,
        Key::CapsLock => KeyCode::CapsLock,
        Key::NumLock => KeyCode::NumLock,
        Key::ScrollLock => KeyCode::ScrollLock,
        Key::PrintScreen => KeyCode::PrintScreen,
        Key::Pause => KeyCode::Pause,
        Key::Menu => KeyCode::ContextMenu,
        Key::A => KeyCode::A,
        Key::B => KeyCode::B,
        Key::C => KeyCode::C,
        Key::D => KeyCode::D,
        Key::E => KeyCode::E,
        Key::F => KeyCode::F,
        Key::G => KeyCode::G,
        Key::H => KeyCode::H,
        Key::I => KeyCode::I,
        Key::J => KeyCode::J,
        Key::K => KeyCode::K,
        Key::L => KeyCode::L,
        Key::M => KeyCode::M,
        Key::N => KeyCode::N,
        Key::O => KeyCode::O,
        Key::P => KeyCode::P,
        Key::Q => KeyCode::Q,
        Key::R => KeyCode::R,
        Key::S => KeyCode::S,
        Key::T => KeyCode::T,
        Key::U => KeyCode::U,
        Key::V => KeyCode::V,
        Key::W => KeyCode::W,
        Key::X => KeyCode::X,
        Key::Y => KeyCode::Y,
        Key::Z => KeyCode::Z,
        Key::Num0 => KeyCode::Digit0,
        Key::Num1 => KeyCode::Digit1,
        Key::Num2 => KeyCode::Digit2,
        Key::Num3 => KeyCode::Digit3,
        Key::Num4 => KeyCode::Digit4,
        Key::Num5 => KeyCode::Digit5,
        Key::Num6 => KeyCode::Digit6,
        Key::Num7 => KeyCode::Digit7,
        Key::Num8 => KeyCode::Digit8,
        Key::Num9 => KeyCode::Digit9,
        Key::F1 => KeyCode::F1,
        Key::F2 => KeyCode::F2,
        Key::F3 => KeyCode::F3,
        Key::F4 => KeyCode::F4,
        Key::F5 => KeyCode::F5,
        Key::F6 => KeyCode::F6,
        Key::F7 => KeyCode::F7,
        Key::F8 => KeyCode::F8,
        Key::F9 => KeyCode::F9,
        Key::F10 => KeyCode::F10,
        Key::F11 => KeyCode::F11,
        Key::F12 => KeyCode::F12,
        Key::F13 => KeyCode::F13,
        Key::F14 => KeyCode::F14,
        Key::F15 => KeyCode::F15,
        Key::F16 => KeyCode::F16,
        Key::F17 => KeyCode::F17,
        Key::F18 => KeyCode::F18,
        Key::F19 => KeyCode::F19,
        Key::F20 => KeyCode::F20,
        Key::F21 => KeyCode::F21,
        Key::F22 => KeyCode::F22,
        Key::F23 => KeyCode::F23,
        Key::F24 => KeyCode::F24,
        Key::F25 => KeyCode::F25,
        _ => KeyCode::Unidentified,
    }
}

#[cfg(hexu_ui_ghostty)]
fn plain_key_char(key: Key) -> Option<char> {
    match key {
        Key::Space => Some(' '),
        Key::Backtick => Some('`'),
        Key::Minus => Some('-'),
        Key::Equals => Some('='),
        Key::OpenBracket => Some('['),
        Key::CloseBracket => Some(']'),
        Key::Backslash => Some('\\'),
        Key::Semicolon => Some(';'),
        Key::Quote => Some('\''),
        Key::Comma => Some(','),
        Key::Period => Some('.'),
        Key::Slash => Some('/'),
        Key::A => Some('a'),
        Key::B => Some('b'),
        Key::C => Some('c'),
        Key::D => Some('d'),
        Key::E => Some('e'),
        Key::F => Some('f'),
        Key::G => Some('g'),
        Key::H => Some('h'),
        Key::I => Some('i'),
        Key::J => Some('j'),
        Key::K => Some('k'),
        Key::L => Some('l'),
        Key::M => Some('m'),
        Key::N => Some('n'),
        Key::O => Some('o'),
        Key::P => Some('p'),
        Key::Q => Some('q'),
        Key::R => Some('r'),
        Key::S => Some('s'),
        Key::T => Some('t'),
        Key::U => Some('u'),
        Key::V => Some('v'),
        Key::W => Some('w'),
        Key::X => Some('x'),
        Key::Y => Some('y'),
        Key::Z => Some('z'),
        Key::Num0 => Some('0'),
        Key::Num1 => Some('1'),
        Key::Num2 => Some('2'),
        Key::Num3 => Some('3'),
        Key::Num4 => Some('4'),
        Key::Num5 => Some('5'),
        Key::Num6 => Some('6'),
        Key::Num7 => Some('7'),
        Key::Num8 => Some('8'),
        Key::Num9 => Some('9'),
        _ => None,
    }
}

#[cfg(hexu_ui_ghostty)]
fn unshifted_char(key: Key, physical_key: Option<Key>, modifiers: egui::Modifiers) -> Option<char> {
    if let Some(ch) = plain_key_char(key) {
        return Some(ch);
    }
    let shifted_symbol = match key {
        Key::Colon => Some(':'),
        Key::Pipe => Some('|'),
        Key::Questionmark => Some('?'),
        Key::Exclamationmark => Some('!'),
        Key::OpenCurlyBracket => Some('{'),
        Key::CloseCurlyBracket => Some('}'),
        Key::Plus => Some('+'),
        _ => None,
    }?;
    if modifiers.shift
        && let Some(ch) = physical_key.and_then(plain_key_char)
    {
        return Some(ch);
    }
    Some(shifted_symbol)
}

#[cfg(hexu_ui_ghostty)]
fn shifted_or_unshifted_char(key: Key, unshifted: Option<char>, shift: bool) -> Option<char> {
    match key {
        Key::Colon => Some(':'),
        Key::Pipe => Some('|'),
        Key::Questionmark => Some('?'),
        Key::Exclamationmark => Some('!'),
        Key::OpenCurlyBracket => Some('{'),
        Key::CloseCurlyBracket => Some('}'),
        Key::Plus => Some('+'),
        _ => unshifted.map(|ch| if shift { ch.to_ascii_uppercase() } else { ch }),
    }
}

#[cfg(hexu_ui_ghostty)]
fn theme_colors(term: &TerminalPalette) -> crate::terminal::Colors {
    crate::terminal::Colors {
        foreground: packed_rgb(term.foreground),
        background: packed_rgb(term.background),
        ansi: term.ansi.map(packed_rgb),
    }
}

/// How much of a glyph to paint a second time over the first. The edges of light letters on dark come
/// out too dark otherwise, which makes them thin and ragged. What is fully covered stays the same.
#[cfg(hexu_ui_ghostty)]
fn edge_gain(text: Color32, behind: Color32) -> f32 {
    ((text.intensity() - behind.intensity()) * 0.6).max(0.0)
}

/// The colour of text on a background. Programs choose it for a dark or a light terminal, so it can
/// be hard to read on the other. On the terminal's own background it keeps as much of its hue as it can.
#[cfg(hexu_ui_ghostty)]
pub(crate) fn legible(text: Color32, behind: Color32, term: &TerminalPalette) -> Color32 {
    let least = if crate::high_contrast::is_active() { crate::high_contrast::TEXT } else { 4.5 };
    // Text of the same colour is hidden on purpose.
    if text == behind || contrast(text, behind) >= least {
        return text;
    }
    let of = |color: Color32| contrast(color, behind);
    let [a, b] = [term.foreground, term.background];
    let mut clearest = if of(a) > of(b) { a } else { b };
    if of(clearest) < least {
        for extreme in [Color32::WHITE, Color32::BLACK] {
            if of(extreme) > of(clearest) {
                clearest = extreme;
            }
        }
    }
    let mut steps = (1..10).map(|tenths| text.lerp_to_gamma(clearest, tenths as f32 / 10.0));
    steps.find(|step| behind == term.background && of(*step) >= least).unwrap_or(clearest)
}

#[cfg(hexu_ui_ghostty)]
enum LinkAction {
    OpenUrl {
        url: String,
        external: bool,
    },
    OpenFileMain {
        path: PathBuf,
        line: Option<u32>,
    },
    OpenFileSide {
        path: PathBuf,
        line: Option<u32>,
    },
}

#[cfg(hexu_ui_ghostty)]
fn link_tooltip_text(kind: &TerminalLinkKind) -> String {
    let side_mod = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };
    match kind {
        TerminalLinkKind::Url(url) => format!("{url} (Click to open)"),
        TerminalLinkKind::LocalFile {
            display, line, col, ..
        } => {
            let loc = match (line, col) {
                (Some(l), Some(c)) => format!("{display}:{l}:{c}"),
                (Some(l), None) => format!("{display}:{l}"),
                _ => display.clone(),
            };
            format!("{loc} (Click to open, {side_mod}+Click for side explorer)")
        }
    }
}

#[cfg(hexu_ui_ghostty)]
fn execute_link_action(
    ctx: &egui::Context,
    state: &mut AppState,
    cwd: Option<&Path>,
    action: LinkAction,
) {
    let cwd_str = cwd.and_then(|p| p.to_str());
    match action {
        LinkAction::OpenUrl { url, external } => {
            let res = if url
                .get(..7)
                .is_some_and(|p| p.eq_ignore_ascii_case("mailto:"))
            {
                crate::browser::open_external_url(&url)
            } else {
                crate::browser::open_link(ctx, &url, cwd_str, external)
            };
            if let Err(err) = res {
                log::warn!("failed to open terminal link {url}: {err}");
                state.show_toast(Toast::failed("Could not open the link").detail(err));
            }
        }
        LinkAction::OpenFileSide { path, line } | LinkAction::OpenFileMain { path, line } => {
            if !state.open_workspace_file_in_explorer(&path, line) {
                let anchor = line.map(|start| crate::browser::LineAnchor { start, end: None });
                crate::browser::open_local_file_in_app(ctx, path, anchor);
            }
        }
    }
}

/// Checks whether `path` is already known as a file inside the explorer's cached directory tree
/// without building or allocating a per-frame set of all workspace paths.
#[cfg(hexu_ui_ghostty)]
fn explorer_knows_file(
    file_tree: &FileTreeStore,
    cwd: Option<&Path>,
    path: &Path,
) -> bool {
    let Some(cwd) = cwd else {
        return false;
    };
    let Ok(rel) = path.strip_prefix(cwd) else {
        return false;
    };
    let Some(file_name) = rel.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let parent_raw = rel.parent().and_then(|p| p.to_str()).unwrap_or("");
    let parent_owned;
    let parent = if parent_raw.contains('\\') {
        parent_owned = parent_raw.replace('\\', "/");
        parent_owned.trim_matches('/')
    } else {
        parent_raw.trim_matches('/')
    };
    let rel_str = rel.to_str();
    let Some(listing) = file_tree.get_dir(parent) else {
        return false;
    };
    listing.entries.iter().any(|entry| {
        entry.kind == "file"
            && (entry.name == file_name
                || (!entry.path.is_empty() && rel_str == Some(entry.path.as_str())))
    })
}

#[cfg(hexu_ui_ghostty)]
fn drain_link_probes(hover: &mut TerminalLinkHover, content_revision: u64, rows: u16) {
    let mut updated = false;
    if let Some(rx) = &hover.probe_rx {
        while let Ok((path, exists)) = rx.try_recv() {
            hover.probe_in_flight.remove(&path);
            if hover.probe_cache.len() >= LINK_PROBE_CACHE_MAX {
                hover.probe_cache.clear();
            }
            hover.probe_cache.insert(path, (exists, Instant::now()));
            updated = true;
        }
    }
    if updated && hover.line_revision == content_revision {
        let mut added = false;
        let pending = std::mem::take(&mut hover.pending_candidates);
        let mut still_pending = Vec::new();
        for cand in pending {
            match hover.probe_cache.get(&cand.resolved) {
                Some(&(true, _)) => {
                    if !hover
                        .links
                        .iter()
                        .any(|l| l.range.start < cand.range.end && cand.range.start < l.range.end)
                    {
                        hover.links.push(DetectedLink {
                            range: cand.range,
                            kind: TerminalLinkKind::LocalFile {
                                path: cand.resolved,
                                display: cand.display,
                                line: cand.line,
                                col: cand.col,
                            },
                        });
                        added = true;
                    }
                }
                Some(&(false, _)) => {}
                None => still_pending.push(cand),
            }
        }
        hover.pending_candidates = still_pending;
        if added {
            hover.links.sort_by_key(|l| l.range.start);
            refresh_active_link(hover, rows);
        }
    }
}

#[cfg(hexu_ui_ghostty)]
fn update_link_hover(
    ctx: &egui::Context,
    hover: &mut TerminalLinkHover,
    grid: &crate::terminal::Terminal,
    cell: (u16, u16),
    content_revision: u64,
    cwd: Option<&Path>,
    file_tree: &FileTreeStore,
) {
    let need_line = hover.hovered_cell != Some(cell) || hover.line_revision != content_revision;
    if need_line {
        hover.hovered_cell = Some(cell);
        hover.line_revision = content_revision;
        let next_line = grid.logical_line(cell.0, cell.1);
        let unchanged = match (&hover.logical_line, &next_line) {
            (Some(prev), Some(curr)) => prev.text == curr.text && prev.hyperlinks == curr.hyperlinks,
            (None, None) => true,
            _ => false,
        };
        hover.logical_line = next_line;
        if !unchanged {
            hover.links.clear();
            hover.pending_candidates.clear();
            if let Some(line) = &hover.logical_line {
                let now = Instant::now();
                let mut to_probe: Vec<PathBuf> = Vec::new();
                let is_known_file = |path: &Path| -> Option<bool> {
                    if explorer_knows_file(file_tree, cwd, path) {
                        return Some(true);
                    }
                    if let Some(&(exists, at)) = hover.probe_cache.get(path)
                        && now.saturating_duration_since(at) < LINK_PROBE_TTL
                    {
                        return Some(exists);
                    }
                    None
                };

                // Immediate OSC 8 (http/https/mailto) + plaintext http(s):// URLs.
                let immediate = detect_immediate_links(&line.text, &line.hyperlinks);
                // Also resolve any OSC 8 file:// links against cached knowledge.
                let mut links = detect_terminal_links(&line.text, &line.hyperlinks, cwd, |path| {
                    is_known_file(path) == Some(true)
                });
                // Preserve immediate URLs in case OSC 8 file:// wasn't resolved yet.
                for imm in immediate {
                    if !links
                        .iter()
                        .any(|l| l.range.start < imm.range.end && imm.range.start < l.range.end)
                    {
                        links.push(imm);
                    }
                }
                let occupied: Vec<_> = links.iter().map(|l| l.range.clone()).collect();
                let candidates = extract_local_file_candidates(&line.text, &occupied, cwd);
                let mut pending = Vec::new();
                for cand in candidates {
                    match is_known_file(&cand.resolved) {
                        Some(true) => {
                            if !links.iter().any(|l| {
                                l.range.start < cand.range.end && cand.range.start < l.range.end
                            }) {
                                links.push(DetectedLink {
                                    range: cand.range,
                                    kind: TerminalLinkKind::LocalFile {
                                        path: cand.resolved,
                                        display: cand.display,
                                        line: cand.line,
                                        col: cand.col,
                                    },
                                });
                            }
                        }
                        Some(false) => {}
                        None => {
                            if hover.probe_in_flight.insert(cand.resolved.clone()) {
                                to_probe.push(cand.resolved.clone());
                            }
                            pending.push(cand);
                        }
                    }
                }
                links.sort_by_key(|l| l.range.start);
                hover.links = links;
                hover.pending_candidates = pending;

                if !to_probe.is_empty() {
                    let tx = hover.probe_tx.get_or_insert_with(|| {
                        let (tx, rx) = crossbeam_channel::unbounded();
                        hover.probe_rx = Some(rx);
                        tx
                    });
                    let tx = tx.clone();
                    let ctx = ctx.clone();
                    std::thread::Builder::new()
                        .name("hexu-ui-link-probe".into())
                        .spawn(move || {
                            for path in to_probe {
                                let exists = path.is_file();
                                let _ = tx.send((path, exists));
                            }
                            ctx.request_repaint();
                        })
                        .ok();
                }
            }
        }
    }
    refresh_active_link(hover, grid.rows);
}

#[cfg(hexu_ui_ghostty)]
fn refresh_active_link(hover: &mut TerminalLinkHover, rows: u16) {
    let (Some((col, row)), Some(line)) = (hover.hovered_cell, &hover.logical_line) else {
        hover.active_index = None;
        hover.active_cells.clear();
        return;
    };
    let Some(offset) = line.byte_offset_at(col, row) else {
        hover.active_index = None;
        hover.active_cells.clear();
        return;
    };
    if let Some((idx, link)) = hover
        .links
        .iter()
        .enumerate()
        .find(|(_, l)| l.range.contains(&offset))
    {
        hover.active_index = Some(idx);
        hover.active_cells = line.viewport_cells_in(link.range.clone(), rows);
    } else {
        hover.active_index = None;
        hover.active_cells.clear();
    }
}

#[cfg(hexu_ui_ghostty)]
fn snapped_cell_rect(area: Rect, metrics: &CodeMetrics, scale: f32, x: u16, y: u16) -> Rect {
    let cell_px_w = (metrics.column_width * scale).round().max(1.0);
    let cell_px_h = (metrics.row_height * scale).round().max(1.0);
    let origin_px_x = (area.min.x * scale).round();
    let origin_px_y = (area.min.y * scale).round();
    let x0 = (origin_px_x + f32::from(x) * cell_px_w) / scale;
    let y0 = (origin_px_y + f32::from(y) * cell_px_h) / scale;
    let x1 = (origin_px_x + f32::from(x + 1) * cell_px_w) / scale;
    let y1 = (origin_px_y + f32::from(y + 1) * cell_px_h) / scale;
    Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1))
}

#[cfg(hexu_ui_ghostty)]
fn active_search_match_rect(
    area: Rect,
    metrics: &CodeMetrics,
    scale: f32,
    spans: &[SearchSpan],
) -> Option<Rect> {
    let mut union: Option<Rect> = None;
    for span in spans.iter().filter(|s| s.selected) {
        let start = snapped_cell_rect(area, metrics, scale, span.start_col, span.row);
        let end = snapped_cell_rect(area, metrics, scale, span.end_col, span.row);
        let rect = start.union(end);
        union = Some(match union {
            Some(prev) => prev.union(rect),
            None => rect,
        });
    }
    union
}

#[cfg(hexu_ui_ghostty)]
fn show_terminal_find_bar(
    ctx: &egui::Context,
    id: Id,
    bar: Rect,
    order: egui::Order,
    p: &Palette,
    find: &mut crate::state::TerminalFindState,
    anim_time: f64,
) -> (bool, Option<bool>) {
    const PAD: f32 = 8.0;
    const MIN_INPUT_WIDTH: f32 = 40.0;
    if bar.width() < 40.0 || bar.height() < 16.0 {
        return (false, None);
    }
    let (mut close, mut step) = (false, None);
    let field = id.with("field");
    find.input_id = Some(field);
    let radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(10)
    };
    egui::Area::new(id.with("area"))
        .order(order)
        .fixed_pos(bar.min)
        .constrain(false)
        .fade_in(false)
        .show(ctx, |ui| {
            let (rect, bar_resp) = ui.allocate_exact_size(bar.size(), Sense::click());
            let focused = ui.memory(|m| m.has_focus(field));
            let bar_focused = focused
                || ui.memory(|m| {
                    [id.with("prev"), id.with("next"), id.with("close")]
                        .into_iter()
                        .any(|bid| m.has_focus(bid))
                });
            let shadow = p.shadow(ui.visuals().popup_shadow);
            if shadow != egui::Shadow::NONE {
                ui.painter().add(shadow.as_shape(rect, radius));
            }
            if p.win2k {
                crate::win2k::paint_bevel(ui.painter(), rect, p.surface1, crate::win2k::Edge::Raised);
            } else {
                let stroke = if focused {
                    Stroke::new(
                        if p.high_contrast { 2.0 } else { 1.0 },
                        p.surface1.blend(p.border_focus),
                    )
                } else if p.classic_controls() {
                    ui.visuals().window_stroke
                } else {
                    Stroke::new(1.0, p.surface1.blend(p.border_accent))
                };
                ui.painter().rect(rect, radius, p.surface1, stroke, StrokeKind::Inside);
                if let Some(g) = p.glass {
                    super::glass::paint_glass_overlay_chrome(
                        ui.painter(),
                        rect,
                        f32::from(radius.nw),
                        g,
                        0.9,
                    );
                }
            }
            let cy = rect.center().y;
            let show_icon = rect.width() >= 144.0;
            let mut left = if show_icon {
                paint_icon(
                    ui,
                    Icon::Search,
                    Pos2::new(rect.left() + 16.0, cy),
                    icon_px(14.0),
                    p.foreground_muted,
                );
                rect.left() + 30.0
            } else {
                rect.left() + PAD
            };
            let mut right = rect.right() - PAD - 24.0 * 3.0 - 10.0;

            let counter_bg = if p.classic_controls() {
                let half_well = (ui_row(24.0) * 0.5).min((rect.height() * 0.5 - 4.0).max(0.0));
                let well = Rect::from_x_y_ranges(left - 2.0..=right + 4.0, cy - half_well..=cy + half_well);
                if well.width() > 6.0 {
                    let hovered = ui.rect_contains_pointer(well);
                    if p.win2k {
                        crate::win2k::paint_bevel(
                            ui.painter(),
                            well,
                            crate::win2k::WINDOW,
                            crate::win2k::Edge::Sunken,
                        );
                    } else if p.macos9 {
                        crate::macos9::field(ui.painter(), well, focused, hovered);
                    } else if p.nextstep {
                        crate::nextstep::field(ui.painter(), well, focused, hovered);
                    } else if p.winxp {
                        crate::winxp::paint_field_frame(ui.painter(), well, focused, hovered);
                    }
                    left += 4.0;
                    right -= 2.0;
                    field_fill(p)
                } else {
                    p.surface1
                }
            } else {
                p.surface1
            };

            if find.searching {
                if right - left >= MIN_INPUT_WIDTH + 18.0 {
                    paint_spinner(
                        ui.painter(),
                        Pos2::new(right - 6.0, cy),
                        5.0,
                        p.foreground_muted,
                        anim_time,
                    );
                    if motion::effect(motion::Effect::StatusMotion) {
                        ui.ctx().request_repaint();
                    }
                    right -= 18.0;
                }
            } else {
                let status = format_find_status(&find.query, find.total, find.current);
                if !status.is_empty() {
                    let color = if find.total == 0 {
                        p.status_text(p.status_warning, counter_bg)
                    } else {
                        p.foreground_muted
                    };
                    let counter_room = right - left - MIN_INPUT_WIDTH - 8.0;
                    if counter_room > 0.0 {
                        let font = ui_font(Weight::Regular, 12.0);
                        let full = cached_no_wrap_galley(ui.painter(), &status, font.clone(), color);
                        let galley = if full.size().x <= counter_room {
                            Some(full)
                        } else if find.total == 0 {
                            let compact = cached_no_wrap_galley(ui.painter(), "0", font, color);
                            (compact.size().x <= counter_room).then_some(compact)
                        } else {
                            None
                        };
                        if let Some(galley) = galley {
                            right -= galley.size().x;
                            let at = Pos2::new(right, row_galley_top(ui.painter(), cy, &galley));
                            ui.painter().galley(at, galley, color);
                            right -= 8.0;
                        }
                    }
                }
            }

            if bar_focused {
                ui.input_mut(|i| {
                    if i.consume_key(egui::Modifiers::NONE, Key::Escape) {
                        close = true;
                    } else if focused && take_enter(&mut i.events, |m| m.shift) {
                        step = Some(false);
                    } else if focused && take_enter(&mut i.events, |m| m.is_none()) {
                        step = Some(true);
                    }
                });
            }
            let text_rect = Rect::from_x_y_ranges(left..=right.max(left), rect.y_range());
            let font = ui_font(Weight::Regular, 13.0);
            let resp = put_line_edit(
                ui,
                p,
                text_rect,
                field,
                &mut find.query,
                "Find in terminal",
                font,
                false,
            );
            if std::mem::take(&mut find.focus_input) {
                resp.request_focus();
                let mut edit = egui::TextEdit::load_state(ui.ctx(), field).unwrap_or_default();
                let (from, to) = (
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(find.query.chars().count()),
                );
                edit.cursor
                    .set_char_range(Some(egui::text::CCursorRange::two(from, to)));
                edit.store(ui.ctx(), field);
            } else if bar_resp.clicked() {
                resp.request_focus();
            }

            let mut button = |icon, tip, keys, right_offset: f32, salt: &str, enabled: bool| {
                let at = Pos2::new(rect.right() - PAD - 12.0 - right_offset, cy);
                ui.add_enabled_ui(enabled, |ui| {
                    IconButton::new(icon, tip)
                        .shortcut(keys)
                        .small()
                        .show_at(ui, p, at, id.with(salt))
                })
                .inner
                .clicked()
            };
            let has_matches = find.total > 0;
            if button(
                Icon::ChevronUp,
                "Previous match",
                "Shift+Enter",
                52.0,
                "prev",
                has_matches,
            ) {
                step = Some(false);
            }
            if button(Icon::ChevronDown, "Next match", "Enter", 26.0, "next", has_matches) {
                step = Some(true);
            }
            close |= button(Icon::X, "Close", "Esc", 0.0, "close", true);
        });
    (close, step)
}

/// Paints the cells and Kitty graphics into `area`. The rest of `pane` takes the terminal's background.
/// Returns the cursor rectangle (accounting for active IME preedit) for OS IME candidate placement.
#[cfg(hexu_ui_ghostty)]
#[allow(clippy::too_many_arguments)]
fn paint_terminal(
    ui: &Ui,
    pane: Rect,
    area: Rect,
    metrics: &CodeMetrics,
    scale: f32,
    frame: crate::terminal::Frame,
    textures: &HashMap<(u32, u64), (TextureHandle, [u32; 2])>,
    search_spans: &[SearchSpan],
    link_cells: &[(u16, u16, u16)],
    ime_preedit: Option<&TerminalImePreedit>,
    focused: bool,
    look: &Look,
    chrome: &Palette,
) -> Rect {
    let term = &look.terminal;
    let color = |rgb: u32| Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
    let painter = ui.painter().with_clip_rect(pane.intersect(ui.clip_rect()));
    let image_painter = painter.with_clip_rect(area.intersect(painter.clip_rect()));
    look.fill(&painter, pane, color(frame.background));

    let paint_images = |layer: ImageLayer| {
        for placement in frame.images.iter().filter(|image| image.layer == layer) {
            let Some((texture, [img_w, img_h])) =
                textures.get(&(placement.image_id, placement.generation))
            else {
                continue;
            };
            if *img_w == 0 || *img_h == 0 {
                continue;
            }
            let x = area.min.x
                + placement.col as f32 * metrics.column_width
                + placement.offset_x as f32 / scale;
            let y = area.min.y
                + placement.row as f32 * metrics.row_height
                + placement.offset_y as f32 / scale;
            let w = placement.pixel_width as f32 / scale;
            let h = placement.pixel_height as f32 / scale;
            let dest = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h));
            let uv = Rect::from_min_max(
                Pos2::new(
                    placement.source_x as f32 / *img_w as f32,
                    placement.source_y as f32 / *img_h as f32,
                ),
                Pos2::new(
                    (placement.source_x + placement.source_width) as f32 / *img_w as f32,
                    (placement.source_y + placement.source_height) as f32 / *img_h as f32,
                ),
            );
            image_painter.image(texture.id(), dest, uv, Color32::WHITE);
        }
    };

    paint_images(ImageLayer::BelowBackground);

    let selection = term.selection;
    let block = frame.cursor.filter(|&(_, _, style)| focused && style == 1 && ime_preedit.is_none());
    let rect_at = |x: u16, y: u16| snapped_cell_rect(area, metrics, scale, x, y);
    // One mesh for all cells, since a shape for each would take longer than the rest of the frame.
    let mut fills = Mesh::default();
    let mut run: Option<(Rect, Color32)> = None;
    for cell in &frame.cells {
        let fill = match cell.background {
            _ if cell.flags & 32 != 0 => selection,
            background if background != frame.background => color(background),
            _ => continue,
        };
        let rect = rect_at(cell.x, cell.y);
        match &mut run {
            Some((last, same)) if *same == fill && last.right_top() == rect.left_top() => last.max.x = rect.max.x,
            _ => {
                if let Some((rect, fill)) = run.replace((rect, fill)) {
                    fills.add_colored_rect(rect, fill);
                }
            }
        }
    }
    if let Some((rect, fill)) = run {
        fills.add_colored_rect(rect, fill);
    }
    painter.add(std::mem::take(&mut fills));

    // Paint search match fills behind text using Palette tokens only.
    let is_high_contrast = crate::high_contrast::is_active();
    let frame_bg = color(frame.background);
    if !search_spans.is_empty() {
        let match_corner = if chrome.win2k || chrome.macos9 || chrome.nextstep {
            CornerRadius::ZERO
        } else {
            CornerRadius::same(2)
        };
        let other_fill = chrome
            .status_warning
            .gamma_multiply(if term.dark { 0.24 } else { 0.32 });
        let other_stroke = legible(chrome.status_warning, frame_bg, term)
            .gamma_multiply(if is_high_contrast { 1.0 } else { 0.8 });
        let active_fill = chrome
            .accent
            .gamma_multiply(if term.dark { 0.44 } else { 0.36 });
        let active_stroke = legible(chrome.accent_bright, frame_bg, term);
        for span in search_spans {
            let start = rect_at(span.start_col, span.row);
            let end = rect_at(span.end_col, span.row);
            let rect = start.union(end);
            if span.selected {
                painter.rect(
                    rect,
                    match_corner,
                    active_fill,
                    Stroke::new(1.5, active_stroke),
                    StrokeKind::Inside,
                );
            } else {
                painter.rect(
                    rect,
                    match_corner,
                    other_fill,
                    Stroke::new(1.0, other_stroke),
                    StrokeKind::Inside,
                );
            }
        }
    }

    paint_images(ImageLayer::BelowText);

    if let Some((x, y, _)) = block {
        painter.rect_filled(rect_at(x, y), 0.0, term.cursor);
    }
    // What the lines and the letters of a cell are painted with, and how much of the letters twice.
    let colors_of = |cell: &crate::terminal::Cell, is_under_cursor: bool| {
        let is_selected = cell.flags & 32 != 0;
        let [mut foreground, mut behind] = [cell.foreground, cell.background].map(color);
        if is_under_cursor {
            [foreground, behind] = [color(frame.background), term.cursor];
        } else if is_selected {
            behind = color(frame.background).blend(selection);
        }
        let dimmed = |text: Color32| if cell.flags & 16 != 0 && !is_high_contrast { text.gamma_multiply(0.65) } else { text };
        // Parts of a line that lie over each other would show in a see-through colour.
        let lines = behind.blend(dimmed(foreground));
        let letters = dimmed(legible(foreground, behind, term));
        (lines, letters, edge_gain(behind.blend(letters), behind))
    };
    // Neighbours mostly have the same ones.
    let mut last = None;
    let mut letters = Letters::new(&painter, metrics, frame.cells.len());
    for cell in &frame.cells {
        let rect = rect_at(cell.x, cell.y);
        let is_under_cursor = block.is_some_and(|(x, y, _)| (x, y) == (cell.x, cell.y));
        let key = (cell.foreground, cell.background, cell.flags & 48, is_under_cursor);
        let (lines, foreground, gain) = match last {
            Some((same, colors)) if same == key => colors,
            _ => last.insert((key, colors_of(cell, is_under_cursor))).1,
        };
        let mut characters = cell.text.chars();
        let single = characters.next().filter(|_| characters.next().is_none());
        let is_drawn = single.is_some_and(|character| cell_lines::paint(&painter, &mut fills, rect, character, lines));
        if !is_drawn {
            letters.add(rect.min, &cell.text, usize::from(cell.flags >> 2 & 3), foreground, gain);
        }
        for (flag, y) in [(1, metrics.underline), (2, metrics.strike)] {
            if cell.flags & flag != 0 {
                let top = rect.top() + y;
                fills.add_colored_rect(Rect::from_x_y_ranges(rect.x_range(), top..=top + metrics.thickness), foreground);
            }
        }
    }

    // Paint hovered hyperlink underlines over the text runs.
    if !link_cells.is_empty() {
        let link_color = legible(chrome.accent_bright, color(frame.background), term);
        for &(row, start_col, end_col_excl) in link_cells {
            if end_col_excl <= start_col {
                continue;
            }
            let first = rect_at(start_col, row);
            let last_cell = rect_at(end_col_excl - 1, row);
            let top = first.top() + metrics.underline;
            fills.add_colored_rect(
                Rect::from_x_y_ranges(first.left()..=last_cell.right(), top..=top + metrics.thickness),
                link_color,
            );
        }
    }

    painter.add(fills);
    letters.show();

    let mut ime_cursor_rect = frame
        .cursor
        .map(|(x, y, _)| rect_at(x, y))
        .unwrap_or_else(|| rect_at(0, 0));

    if let Some((x, y, style)) = frame.cursor.filter(|_| block.is_none() && ime_preedit.is_none()) {
        let rect = rect_at(x, y);
        let cursor_color = if focused { term.cursor } else { term.cursor_unfocused };
        let thickness = metrics.thickness.max(1.0 / scale);
        match (style, focused) {
            (0, true) => {
                let bar = Rect::from_min_max(
                    rect.min,
                    Pos2::new((rect.left() + thickness).min(rect.right()), rect.bottom()),
                );
                painter.rect_filled(bar, 0.0, cursor_color);
            }
            (2, true) => {
                let underline = Rect::from_min_max(
                    Pos2::new(rect.left(), (rect.bottom() - thickness).max(rect.top())),
                    rect.max,
                );
                painter.rect_filled(underline, 0.0, cursor_color);
            }
            _ => {
                painter.rect_stroke(
                    rect,
                    0.0,
                    Stroke::new(thickness, cursor_color),
                    StrokeKind::Inside,
                );
            }
        }
    }

    // Paint inline IME composition text over the cursor cells with underline and active clause accent.
    if focused && let Some(preedit) = ime_preedit && !preedit.text.is_empty() {
        let clean: String = preedit
            .text
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let bg = color(frame.background);
        let fg = legible(term.foreground, bg, term);
        let galley = painter.layout_no_wrap(clean.clone(), metrics.font.clone(), fg);
        let width = galley.size().x.max(metrics.column_width);
        let (cx, cy) = frame.cursor.map(|(x, y, _)| (x, y)).unwrap_or((0, 0));
        let cursor_cell = rect_at(cx, cy);
        let x0 = cursor_cell
            .left()
            .min((area.right() - width).max(area.left()));
        let span_rect = Rect::from_min_size(Pos2::new(x0, cursor_cell.top()), Vec2::new(width, cursor_cell.height()))
            .intersect(area);
        let preedit_painter = painter.with_clip_rect(area.intersect(painter.clip_rect()));
        preedit_painter.rect_filled(span_rect, 0.0, bg);
        let text_top = cursor_cell.top() + metrics.baseline - baseline_of(&galley);
        preedit_painter.galley(Pos2::new(x0, text_top), galley.clone(), fg);

        // Full composition underline.
        let underline_y = (cursor_cell.top() + metrics.underline).min(cursor_cell.bottom() - metrics.thickness);
        let underline_rect = Rect::from_x_y_ranges(span_rect.x_range(), underline_y..=underline_y + metrics.thickness);
        preedit_painter.rect_filled(underline_rect, 0.0, fg);

        // Highlight active composition clause if provided by the OS IME.
        let mut caret_x = span_rect.right();
        if let Some(active) = &preedit.active_range_chars {
            let char_count = clean.chars().count();
            let start = active.start.min(char_count);
            let end = active.end.min(char_count);
            let start_x = x0 + galley.pos_from_cursor(egui::text::CCursor::new(start)).min.x;
            let end_x = x0 + galley.pos_from_cursor(egui::text::CCursor::new(end)).min.x;
            caret_x = end_x.clamp(area.left(), area.right());
            if end_x > start_x {
                let thick = (metrics.thickness * 2.0).min(3.0);
                let active_y = (cursor_cell.bottom() - thick).max(cursor_cell.top());
                let active_rect = Rect::from_x_y_ranges(
                    start_x.max(area.left())..=end_x.min(area.right()),
                    active_y..=active_y + thick,
                );
                let active_color = legible(chrome.accent_bright, bg, term);
                preedit_painter.rect_filled(active_rect, 0.0, active_color);
            }
        }
        ime_cursor_rect = Rect::from_min_size(
            Pos2::new(caret_x.clamp(area.left(), area.right()), cursor_cell.top()),
            Vec2::new(metrics.thickness.max(1.0), cursor_cell.height()),
        );
    }

    paint_images(ImageLayer::AboveText);

    // Classic Windows Command Prompt viewport framing (3D sunken bevel in Win2k, crisp Luna border in WinXP).
    if look.corners == CornerRadius::ZERO {
        if chrome.win2k {
            crate::win2k::paint_bevel(&painter, pane, Color32::TRANSPARENT, crate::win2k::Edge::Sunken);
        } else if chrome.winxp {
            painter.rect_stroke(
                pane,
                CornerRadius::same(1),
                Stroke::new(1.0, crate::winxp::BORDER),
                StrokeKind::Inside,
            );
        }
    }
    ime_cursor_rect
}


/// The folder out of a shell's "user@host:~/code/shop", which a tab has no room for.
fn short_title(title: &str) -> &str {
    let path = match title.split_once(':') {
        Some((host, path)) if host.contains('@') && !host.contains(' ') => path.trim_start(),
        _ => title,
    };
    if !path.starts_with(['/', '~']) {
        return title;
    }
    path.trim_end_matches('/').rsplit('/').next().filter(|name| !name.is_empty()).unwrap_or(path)
}

fn visible_tabs(state: &AppState) -> impl Iterator<Item = &TerminalInfo> {
    let shown = cfg!(hexu_ui_ghostty) && state.selected_directory().is_some();
    state.tab_terminals().filter(move |_| shown)
}

fn full_title(terminal: &TerminalInfo) -> &str {
    terminal.title.as_deref().filter(|title| !title.is_empty()).unwrap_or(&terminal.name)
}

/// Short display title for a terminal ID, used in split pane headers and drag ghosts.
pub(crate) fn terminal_title(state: &AppState, terminal_id: Option<&str>) -> String {
    let target = terminal_id.or(state.terminal_tabs.selected.as_deref());
    target
        .and_then(|id| state.terminal_tabs.entries.iter().find(|t| t.id == id))
        .map(|t| short_title(full_title(t)).to_owned())
        .unwrap_or_else(|| "Terminal".to_owned())
}

pub fn rail(ui: &Ui, state: &AppState, available: f32, others: impl FnOnce() -> f32) -> Rail {
    let items = visible_tabs(state).map(|terminal| {
        let status = state.terminal_command_status(&terminal.id);
        let extra = super::workspace_tab::terminal_status_badge_width(ui, status);
        (short_title(full_title(terminal)), extra)
    });
    Rail::new_with_extras(ui, items, false, available, others)
}

pub fn show_rail(ui: &mut Ui, state: &mut AppState, p: &Palette, left: f32, rail: &Rail, cy: f32) -> f32 {
    let workspace = state
        .terminal_tabs
        .workspace
        .clone()
        .or_else(|| state.selected_workspace_id.clone());
    let split_visible = state.is_split_visible();
    let entries = visible_tabs(state).map(|terminal| {
        let split_pane_id = if split_visible {
            state
                .split_layout
                .as_ref()
                .and_then(|layout| layout.pane_for_terminal(&terminal.id))
        } else {
            None
        };
        let active_in_split = split_pane_id.is_some()
            && state
                .split_layout
                .as_ref()
                .is_some_and(|layout| Some(layout.active_pane) == split_pane_id);
        let command_status = state.terminal_command_status(&terminal.id);
        let base_title = full_title(terminal);
        Tab {
            id: &terminal.id,
            title: short_title(base_title),
            tooltip: base_title,
            icon: Icon::SquareTerminal,
            selected: (state.active_view == ActiveView::Terminal
                && state.terminal_tabs.selected.as_ref() == Some(&terminal.id))
                || active_in_split,
            loading: false,
            command_status,
            pinned: false,
            close_label: "Close terminal",
            name: Some(base_title),
            split_content: Some(PaneContent::terminal(
                Some(terminal.id.clone()),
                workspace.clone(),
            )),
            split_pane_id,
        }
    });
    let clicked = rail.show(ui, state, p, "workspace_terminal_tabs", (left, cy), entries);
    if let Some((kept, Action::CloseMore(which))) = clicked {
        let ids = visible_tabs(state).enumerate().filter(|(place, _)| which.takes(kept, *place));
        let ids = ids.map(|(_, terminal)| terminal.id.clone()).collect();
        state.ask_to_close_terminals(ids);
        return left + rail.width;
    }
    let clicked = clicked.and_then(|(i, action)| Some((visible_tabs(state).nth(i)?.id.clone(), action)));
    match clicked {
        Some((id, Action::Close)) => {
            let terminal = state.terminal_tabs.entries.iter().find(|terminal| terminal.id == id);
            let name = terminal.map(|terminal| short_title(full_title(terminal)).to_owned());
            state.ask_to_close_terminal(id, name.unwrap_or_default(), ui.ctx());
        }
        Some((terminal_id, Action::Rename(title))) => state.rename(RenameTarget::Terminal(terminal_id), title),
        Some((id, Action::Select)) => {
            if state.is_split_visible()
                && let Some(pane_id) = state
                    .split_layout
                    .as_ref()
                    .and_then(|layout| layout.pane_for_terminal(&id))
            {
                state.focus_split_pane(pane_id);
            } else {
                state.quick_terminal.hide();
                if state.terminal_dock.error.is_some() {
                    state.observe_terminal(false, None, 24, 80);
                }
                state.terminal_tabs.selected = Some(id.clone());
                state.active_view = ActiveView::Terminal;
                state.focus_terminal_tab(&id);
            }
        }
        Some((id, Action::Split(axis))) => {
            let content = PaneContent::terminal(Some(id), workspace);
            state.split_content_tab(content, axis);
        }
        Some((id, Action::MoveToPane(pane_id))) => {
            let content = PaneContent::terminal(Some(id), workspace);
            state.set_split_pane_content(pane_id, content);
        }
        Some((id, Action::ShowOnlyPane)) => {
            let content = PaneContent::terminal(Some(id), workspace);
            state.unsplit_to_content(Some(content));
        }
        Some((_, Action::CloseSplitPane(pane_id))) => {
            state.close_split_pane(pane_id);
        }
        Some((_, Action::CloseMore(_))) | None => {}
    }
    left + rail.width
}

#[cfg(test)]
mod tests {
    use super::short_title;

    #[cfg(hexu_ui_ghostty)]
    #[test]
    fn keys_typed_before_the_terminal_is_ready_come_first() {
        use egui::Event::Text;
        let mut held = Vec::new();
        assert!(super::with_typed_ahead(&mut held, false, vec![Text("l".into())]).is_empty());
        assert!(super::with_typed_ahead(&mut held, false, vec![egui::Event::PointerGone]).is_empty());
        let all = super::with_typed_ahead(&mut held, true, vec![Text("s".into())]);
        assert_eq!(all, [Text("l".into()), Text("s".into())]);
        assert!(held.is_empty());
    }

    #[cfg(hexu_ui_ghostty)]
    #[test]
    fn cells_cover_whole_pixels() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let ctx = egui::Context::default();
            let mut fonts = egui::FontDefinitions::default();
            crate::mono_font::add_to(&mut fonts, crate::mono_font::INCLUDED);
            ctx.set_fonts(fonts);
            let input = egui::RawInput {
                viewports: std::iter::once((
                    egui::ViewportId::ROOT,
                    egui::ViewportInfo { native_pixels_per_point: Some(scale), ..Default::default() },
                ))
                .collect(),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                for size in [11.0, 12.0, 13.0, 14.5] {
                    let metrics = super::CodeMetrics::new(ui.ctx(), size);
                    for length in [metrics.column_width, metrics.row_height] {
                        let pixels = length * scale;
                        assert!((pixels - pixels.round()).abs() < 1e-3, "{size} at {scale}: {pixels}");
                    }
                    let letters = "Mdgjpq|()[]{}".to_owned();
                    let line = ui.painter().layout_no_wrap(letters, metrics.font.clone(), egui::Color32::WHITE);
                    let ink = line.mesh_bounds.translate(egui::vec2(0.0, metrics.baseline - super::baseline_of(&line)));
                    assert!(ink.top() > -0.01 && ink.bottom() < metrics.row_height + 0.01, "{size} at {scale}: {ink}");
                    let cells = egui::vec2(100.0 * metrics.column_width, 20.0 * metrics.row_height);
                    let area = egui::Rect::from_min_size(egui::pos2(7.0, 3.0), cells);
                    assert_eq!(metrics.size_in(area), (20, 100), "{size} at {scale}");
                }
            });
            out.textures_delta.clear();
        }
    }

    #[cfg(hexu_ui_ghostty)]
    #[test]
    fn text_stays_readable_in_every_theme() {
        use crate::config::TerminalTheme;
        use crate::theme::{Palette, TerminalPalette, ThemeKind, contrast};
        for kind in ThemeKind::ALL {
            let app = Palette::for_theme(kind);
            for preset in TerminalTheme::ALL {
                let term = TerminalPalette::resolve(preset, &app);
                let ansi = term.ansi;
                for (text, behind) in ansi
                    .iter()
                    .flat_map(|text| ansi.iter().map(move |behind| (*text, *behind)))
                {
                    let shown = super::legible(text, behind, &term);
                    if text == behind {
                        assert_eq!(shown, text, "hidden text stays hidden");
                    } else {
                        assert!(
                            contrast(shown, behind) >= 3.0,
                            "{} / {:?} {text:?} on {behind:?}",
                            kind.name(),
                            preset
                        );
                    }
                }
                for text in ansi.into_iter().filter(|text| *text != term.background) {
                    let shown = super::legible(text, term.background, &term);
                    assert!(
                        contrast(shown, term.background) >= 4.5,
                        "{} / {:?} {text:?}",
                        kind.name(),
                        preset
                    );
                }
            }
        }
        let [white, black] = [egui::Color32::WHITE, egui::Color32::BLACK];
        let light = TerminalPalette::light();
        assert_eq!(super::legible(white, black, &light), white, "readable as it is");
        let green = super::legible(egui::Color32::from_rgb(60, 200, 90), light.background, &light);
        assert!(green.g() > green.r() + 30 && green.g() > green.b() + 20, "still green: {green:?}");
        assert!(super::edge_gain(white, black) > 0.5 && super::edge_gain(black, white) == 0.0);
    }

    #[test]
    fn a_tab_names_the_folder_of_a_shell_title() {
        for (title, short) in [
            ("dev@host:~/code/shop", "shop"),
            ("@host:/srv/shop/", "shop"),
            ("dev@host: ~", "~"),
            ("~/code/my shop", "my shop"),
            ("/", "/"),
            ("vim src/main.rs", "vim src/main.rs"),
            ("deploy: staging", "deploy: staging"),
            ("Terminal 1", "Terminal 1"),
        ] {
            assert_eq!(short_title(title), short);
        }
    }

    #[cfg(hexu_ui_ghostty)]
    #[test]
    fn egui_events_encode_legacy_and_kitty_keyboard_protocol() {
        use super::encode_events;
        use crate::terminal::Terminal;
        use egui::{Event, Key, Modifiers};

        let mut grid = Terminal::new(5, 20).unwrap();
        let mut held = Vec::new();
        let run = |grid: &mut Terminal, held: &mut Vec<Key>, events: &[Event]| {
            let mut out = Vec::new();
            encode_events(grid, held, true, events, &mut out, |_| {}, || None);
            out.concat()
        };

        // Legacy: paired Key + Text emits the character once, not twice.
        let typed_a = [
            Event::Key {
                key: Key::A,
                physical_key: Some(Key::A),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
            Event::Text("a".into()),
            Event::Key {
                key: Key::A,
                physical_key: Some(Key::A),
                pressed: false,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
        ];
        assert_eq!(run(&mut grid, &mut held, &typed_a), "a");
        assert!(held.is_empty());

        // Legacy: Enter -> CR, Shift+Enter -> modifyOtherKeys CSI, Ctrl+C (via Copy) -> ETX.
        assert_eq!(
            run(
                &mut grid,
                &mut held,
                &[Event::Key {
                    key: Key::Enter,
                    physical_key: Some(Key::Enter),
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }]
            ),
            "\r"
        );
        held.clear();
        assert_eq!(
            run(
                &mut grid,
                &mut held,
                &[Event::Key {
                    key: Key::Enter,
                    physical_key: Some(Key::Enter),
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::SHIFT,
                }]
            ),
            "\x1b[27;2;13~"
        );
        held.clear();
        if !cfg!(target_os = "macos") {
            assert_eq!(run(&mut grid, &mut held, &[Event::Copy]), "\x03");
            held.clear();
        }

        // Enable Kitty keyboard protocol: disambiguate + events + alternates + all + associated (31).
        grid.write(b"\x1b[>31u");

        // Plain 'a' press + release reports associated text and release event.
        assert_eq!(run(&mut grid, &mut held, &typed_a), "\x1b[97;;97u\x1b[97;1:3u");

        // Shift+Enter -> CSI 13;2 u.
        assert_eq!(
            run(
                &mut grid,
                &mut held,
                &[
                    Event::Key {
                        key: Key::Enter,
                        physical_key: Some(Key::Enter),
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::SHIFT,
                    },
                    Event::Key {
                        key: Key::Enter,
                        physical_key: Some(Key::Enter),
                        pressed: false,
                        repeat: false,
                        modifiers: Modifiers::SHIFT,
                    },
                ]
            ),
            "\x1b[13;2u\x1b[13;2:3u"
        );

        // Shift+1 ('!') reports unshifted '1', shifted '!', and associated '!'.
        assert_eq!(
            run(
                &mut grid,
                &mut held,
                &[
                    Event::Key {
                        key: Key::Exclamationmark,
                        physical_key: Some(Key::Num1),
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::SHIFT,
                    },
                    Event::Text("!".into()),
                ]
            ),
            "\x1b[49:33;2;33u"
        );
        held.clear();

        // Standalone ShiftLeft modifier press under report-all.
        assert_eq!(
            run(
                &mut grid,
                &mut held,
                &[Event::Key {
                    key: Key::ShiftLeft,
                    physical_key: Some(Key::ShiftLeft),
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }]
            ),
            "\x1b[57441;2u"
        );
        held.clear();

        // Ctrl+[ and Ctrl+C under Kitty.
        assert_eq!(
            run(
                &mut grid,
                &mut held,
                &[Event::Key {
                    key: Key::OpenBracket,
                    physical_key: Some(Key::OpenBracket),
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::CTRL,
                }]
            ),
            "\x1b[91;5u"
        );
        held.clear();
        if !cfg!(target_os = "macos") {
            assert_eq!(run(&mut grid, &mut held, &[Event::Copy]), "\x1b[99;5u");
            held.clear();
        }

        // Unpaired IME text passes through cleanly.
        assert_eq!(
            run(
                &mut grid,
                &mut held,
                &[Event::Ime(egui::ImeEvent::Commit("é".into()))]
            ),
            "é"
        );
    }

    #[test]
    fn find_bar_repositions_to_bottom_when_top_right_covers_active_match() {
        let pane = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 500.0));
        let bar_size = egui::vec2(316.0, 36.0);

        // No active match -> stays at top-right.
        assert!(!super::should_place_find_bar_bottom(pane, bar_size, None));

        // Match in top-left -> does not intersect top-right find bar -> stays at top-right.
        let top_left = egui::Rect::from_min_size(egui::pos2(20.0, 14.0), egui::vec2(60.0, 16.0));
        assert!(!super::should_place_find_bar_bottom(pane, bar_size, Some(top_left)));

        // Match in top-right -> covered by top-right find bar -> flips to bottom-right.
        let top_right = egui::Rect::from_min_size(egui::pos2(600.0, 14.0), egui::vec2(80.0, 16.0));
        assert!(super::should_place_find_bar_bottom(pane, bar_size, Some(top_right)));

        let top_rect = super::find_bar_rect(pane, bar_size.x, bar_size.y, false);
        let bot_rect = super::find_bar_rect(pane, bar_size.x, bar_size.y, true);
        assert!(bot_rect.top() > top_rect.bottom());
        assert!(!top_right.intersects(bot_rect));

        // Status formatting.
        assert_eq!(super::format_find_status("", 0, None), "");
        assert_eq!(super::format_find_status("foo", 0, None), "No matches");
        assert_eq!(super::format_find_status("foo", 17, Some(2)), "3/17");
        assert_eq!(super::format_find_status("foo", 17, None), "17");
    }

    #[cfg(hexu_ui_ghostty)]
    #[test]
    fn ime_preedit_updates_commits_and_clears_on_escape_and_empty_preedit() {
        use super::encode_events_with_ime;
        use crate::terminal::Terminal;
        use egui::{Event, ImeEvent, Key, Modifiers};

        let mut grid = Terminal::new(4, 20).unwrap();
        let mut held = Vec::new();
        let mut preedit = None;
        let mut interrupt = false;
        let mut out = Vec::new();

        encode_events_with_ime(
            &mut grid,
            &mut held,
            &mut preedit,
            7,
            &mut interrupt,
            true,
            &[Event::Ime(ImeEvent::Preedit {
                text: "nihon".into(),
                active_range_chars: Some(0..5),
            })],
            &mut out,
            |_| {},
            || None,
        );
        assert!(out.is_empty(), "preedit must not transmit bytes to PTY");
        let active = preedit.as_ref().expect("preedit should be active");
        assert_eq!(active.text, "nihon");
        assert_eq!(active.active_range_chars, Some(0..5));
        assert_eq!(active.erase_epoch, 7);

        // Escape cancels active composition without leaking Escape to the PTY.
        encode_events_with_ime(
            &mut grid,
            &mut held,
            &mut preedit,
            7,
            &mut interrupt,
            true,
            &[Event::Key {
                key: Key::Escape,
                physical_key: Some(Key::Escape),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            &mut out,
            |_| {},
            || None,
        );
        assert!(preedit.is_none());
        assert!(interrupt);
        assert!(out.is_empty());

        // New preedit followed by Commit clears preedit and transmits committed text.
        interrupt = false;
        encode_events_with_ime(
            &mut grid,
            &mut held,
            &mut preedit,
            8,
            &mut interrupt,
            true,
            &[
                Event::Ime(ImeEvent::Preedit {
                    text: "日本".into(),
                    active_range_chars: Some(0..2),
                }),
                Event::Ime(ImeEvent::Commit("日本".into())),
            ],
            &mut out,
            |_| {},
            || None,
        );
        assert!(preedit.is_none());
        assert_eq!(out.concat(), "日本");

        // Empty preedit dismisses composition.
        encode_events_with_ime(
            &mut grid,
            &mut held,
            &mut preedit,
            8,
            &mut interrupt,
            true,
            &[
                Event::Ime(ImeEvent::Preedit {
                    text: "a".into(),
                    active_range_chars: None,
                }),
                Event::Ime(ImeEvent::Preedit {
                    text: String::new(),
                    active_range_chars: None,
                }),
            ],
            &mut out,
            |_| {},
            || None,
        );
        assert!(preedit.is_none());
    }

    #[cfg(hexu_ui_ghostty)]
    #[test]
    fn paint_terminal_reports_ime_cursor_rect_and_renders_preedit_and_search_highlights() {
        let (ctx, state) = super::super::tests::test_ctx_and_state();
        let pane = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(640.0, 320.0));
        let mut grid = crate::terminal::Terminal::new(10, 40).unwrap();
        grid.write(b"hello world\r\nfind target here");
        grid.search_set("target");
        grid.search_advance(16);
        grid.search_select_older();
        let search = grid.search_results();
        assert_eq!(search.total, 1);

        let preedit = crate::state::TerminalImePreedit {
            text: "テスト".into(),
            active_range_chars: Some(0..3),
            erase_epoch: 0,
        };
        let mut cursor_rect = egui::Rect::NOTHING;
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(pane),
                ..Default::default()
            },
            |ui| {
                let chrome = state.palette;
                let look = super::Look {
                    terminal: state.terminal_palette(),
                    opacity: 1.0,
                    corners: egui::CornerRadius::ZERO,
                };
                let metrics = super::CodeMetrics::new(ui.ctx(), 13.0);
                let area = super::cell_area(ui.ctx(), pane);
                cursor_rect = super::paint_terminal(
                    ui,
                    pane,
                    area,
                    &metrics,
                    ui.ctx().pixels_per_point(),
                    grid.render(),
                    &std::collections::HashMap::new(),
                    &search.spans,
                    &[(0, 0, 5)],
                    Some(&preedit),
                    true,
                    &look,
                    &chrome,
                );
            },
        );
        out.textures_delta.clear();
        assert!(pane.contains_rect(cursor_rect), "IME cursor rect inside pane: {cursor_rect:?}");
        assert!(!out.shapes.is_empty());
        // Select All covers all written lines.
        assert!(grid.select_all());
        let copied = grid.copy().unwrap();
        assert!(copied.contains("hello world") && copied.contains("find target here"));
    }

    #[cfg(hexu_ui_ghostty)]
    #[test]
    fn terminal_pane_shows_reconnecting_banner_buffers_input_and_clears_on_resume() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });

        let mut info = crate::protocol::ServerInfo::default();
        info.features.terminal_stream_resume = true;
        state.connection = crate::state::ConnectionState::Connected(info.clone());
        state.terminal_tabs.entries.push(crate::protocol::TerminalInfo {
            id: "t-ui".into(),
            name: "shell".into(),
            ..Default::default()
        });
        state.terminal_tabs.selected = Some("t-ui".into());
        state.observe_terminal(false, Some("t-ui".into()), 24, 80);
        let gen1 = state.terminal_dock.generation;
        event_tx
            .send(crate::client::DaemonEvent::TerminalFrame {
                generation: gen1,
                frame: crate::protocol::TerminalFrame::ReplayBegin {
                    rows: 24,
                    cols: 80,
                    stream_epoch: Some("ep-ui".into()),
                    stream_offset: Some(0),
                    preamble_bytes: 0,
                },
            })
            .unwrap();
        event_tx
            .send(crate::client::DaemonEvent::TerminalFrame {
                generation: gen1,
                frame: crate::protocol::TerminalFrame::ReplayEnd,
            })
            .unwrap();
        state.drain_daemon_events(&ctx);
        while cmd_rx.try_recv().is_ok() {}

        let run_frame =
            |ctx: &egui::Context, state: &mut crate::state::AppState, events: Vec<egui::Event>| -> Vec<String> {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::Vec2::new(800.0, 500.0),
                    )),
                    events,
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| super::show(ui, state));
                out.textures_delta.clear();
                out.shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                        _ => None,
                    })
                    .collect()
            };

        // Initial connected frame: focus terminal, no Reconnecting pill.
        let texts = run_frame(&ctx, &mut state, vec![]);
        assert!(!texts.iter().any(|t| t.contains("Reconnecting")));

        // Transient disconnect keeps terminal grid visible and renders the Reconnecting pill.
        event_tx
            .send(crate::client::DaemonEvent::Disconnected {
                reason: "network switched".into(),
            })
            .unwrap();
        state.drain_daemon_events(&ctx);
        let texts = run_frame(
            &ctx,
            &mut state,
            vec![
                egui::Event::Text("ls".into()),
                egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: Some(egui::Key::Enter),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(
            texts.iter().any(|t| t.contains("Reconnecting (3 B queued)")),
            "expected the Reconnecting pill with queued bytes, got {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t == "Not connected"),
            "must keep terminal grid visible instead of Not connected empty state"
        );
        assert_eq!(state.terminal_dock.pending_input.len_bytes(), 3);

        // Reconnect and resume: banner clears and buffered keystrokes flush.
        event_tx
            .send(crate::client::DaemonEvent::Connected(info))
            .unwrap();
        state.drain_daemon_events(&ctx);
        let _ = run_frame(&ctx, &mut state, vec![]);
        let gen2 = state.terminal_dock.generation;
        event_tx
            .send(crate::client::DaemonEvent::TerminalResumed {
                generation: gen2,
                stream_epoch: Some("ep-ui".into()),
                stream_offset: Some(0),
            })
            .unwrap();
        state.drain_daemon_events(&ctx);
        let texts = run_frame(&ctx, &mut state, vec![]);
        assert!(
            !texts.iter().any(|t| t.contains("Reconnecting")),
            "Reconnecting pill must clear once stream resumes, got {texts:?}"
        );
        assert!(state.terminal_dock.pending_input.is_empty());
    }

    #[cfg(hexu_ui_ghostty)]
    #[test]
    fn explorer_knows_file_resolves_root_and_nested_entries_without_allocating_set() {
        use crate::protocol::FileEntry;
        use crate::state::FileTreeStore;
        use std::path::Path;

        let mut tree = FileTreeStore::default();
        tree.apply_loaded(
            "",
            vec![
                FileEntry {
                    name: "Cargo.toml".into(),
                    path: "Cargo.toml".into(),
                    kind: "file".into(),
                    size: None,
                },
                FileEntry {
                    name: "src".into(),
                    path: "src".into(),
                    kind: "directory".into(),
                    size: None,
                },
            ],
            None,
        );
        tree.apply_loaded(
            "src/ui",
            vec![FileEntry {
                name: "terminal.rs".into(),
                path: "src/ui/terminal.rs".into(),
                kind: "file".into(),
                size: None,
            }],
            None,
        );
        let cwd = Some(Path::new("/repo"));
        assert!(super::explorer_knows_file(&tree, cwd, Path::new("/repo/Cargo.toml")));
        assert!(super::explorer_knows_file(
            &tree,
            cwd,
            Path::new("/repo/src/ui/terminal.rs")
        ));
        assert!(!super::explorer_knows_file(&tree, cwd, Path::new("/repo/src")));
        assert!(!super::explorer_knows_file(&tree, cwd, Path::new("/repo/missing.rs")));
        assert!(!super::explorer_knows_file(&tree, cwd, Path::new("/other/Cargo.toml")));
        assert!(!super::explorer_knows_file(&tree, None, Path::new("/repo/Cargo.toml")));
    }

    #[cfg(hexu_ui_ghostty)]
    #[test]
    fn link_probe_cache_hits_and_stays_bounded() {
        use crate::state::{FileTreeStore, TerminalLinkHover};
        use crate::terminal::Terminal;
        use std::path::{Path, PathBuf};

        let ctx = egui::Context::default();
        let mut hover = TerminalLinkHover::default();
        let (tx, rx) = crossbeam_channel::unbounded();
        hover.probe_tx = Some(tx.clone());
        hover.probe_rx = Some(rx);

        // Fill beyond LINK_PROBE_CACHE_MAX and verify drain enforces the bound.
        for i in 0..(super::LINK_PROBE_CACHE_MAX + 12) {
            tx.send((PathBuf::from(format!("/repo/f{i}.rs")), true)).unwrap();
        }
        super::drain_link_probes(&mut hover, 1, 10);
        assert!(
            hover.probe_cache.len() <= super::LINK_PROBE_CACHE_MAX,
            "probe_cache exceeded bound: {}",
            hover.probe_cache.len()
        );

        // Seed a cached positive hit and verify update_link_hover resolves it without spawning a probe.
        let cached_path = PathBuf::from("/repo/src/main.rs");
        hover.probe_cache.insert(cached_path.clone(), (true, crate::time::Instant::now()));
        let mut grid = Terminal::new(5, 40).unwrap();
        grid.write(b"see src/main.rs:42");
        let empty_tree = FileTreeStore::default();
        super::update_link_hover(
            &ctx,
            &mut hover,
            &grid,
            (6, 0),
            2,
            Some(Path::new("/repo")),
            &empty_tree,
        );
        assert!(
            hover.probe_in_flight.is_empty(),
            "cache hit must not queue a background filesystem probe"
        );
        assert!(
            hover.active_link().is_some(),
            "cached file path should resolve immediately as an active link"
        );
    }

    #[cfg(hexu_ui_ghostty)]
    #[test]
    fn reconnecting_banner_clears_top_right_find_bar() {
        let (ctx, _) = crate::ui::tests::test_ctx_and_state();
        let pane = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(640.0, 400.0));
        let bar_h = crate::theme::ui_row(36.0);
        let find_rect = super::find_bar_rect(pane, super::FIND_BAR_WIDTH, bar_h, false);
        let top_offset = super::FIND_BAR_MARGIN + bar_h + 6.0;
        let mut pill_rect = egui::Rect::NOTHING;
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(pane),
                ..Default::default()
            },
            |ui| {
                pill_rect = super::reconnecting_banner_rect(ui, pane, top_offset, 12);
            },
        );
        out.textures_delta.clear();
        assert!(!find_rect.intersects(pill_rect), "find={find_rect:?} pill={pill_rect:?}");
        assert!(pane.contains_rect(pill_rect), "pill={pill_rect:?} outside pane={pane:?}");
    }

    #[test]
    fn find_bar_rect_stays_inside_narrow_and_tiny_panes() {
        for size in [
            egui::vec2(200.0, 120.0),
            egui::vec2(120.0, 60.0),
            egui::vec2(12.0, 12.0),
        ] {
            let pane = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), size);
            for bottom in [false, true] {
                let rect = super::find_bar_rect(pane, super::FIND_BAR_WIDTH, 36.0, bottom);
                assert!(
                    pane.contains_rect(rect),
                    "find bar {rect:?} overflowed pane {pane:?} (bottom={bottom})"
                );
            }
        }
    }

    #[cfg(hexu_ui_ghostty)]
    #[test]
    fn clicking_terminal_canvas_returns_focus_from_find_input() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (_event_tx, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        state.connection = crate::state::ConnectionState::Connected(Default::default());
        state.terminal_tabs.entries.push(crate::protocol::TerminalInfo {
            id: "t-find-focus".into(),
            name: "shell".into(),
            ..Default::default()
        });
        state.terminal_tabs.selected = Some("t-find-focus".into());
        state.observe_terminal(false, Some("t-find-focus".into()), 24, 80);
        state.terminal_dock.ready = true;
        state.terminal_dock.find.open();

        let pane = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(800.0, 500.0));
        // Frame 1: find bar opens and focuses its text input.
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(pane),
                ..Default::default()
            },
            |ui| super::show(ui, &mut state),
        )
        .textures_delta
        .clear();
        let find_id = state.terminal_dock.find.input_id.expect("find input id");
        assert!(ctx.memory(|m| m.has_focus(find_id)));

        // Frame 2: click the terminal canvas outside the find bar -> focus returns to terminal.
        let click_pos = egui::pos2(120.0, 260.0);
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(pane),
                events: vec![
                    egui::Event::PointerMoved(click_pos),
                    egui::Event::PointerButton {
                        pos: click_pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                    egui::Event::PointerButton {
                        pos: click_pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| super::show(ui, &mut state),
        )
        .textures_delta
        .clear();
        let term_focus = state.terminal_dock.focus.expect("terminal focus id");
        assert!(
            ctx.memory(|m| m.has_focus(term_focus)),
            "clicking terminal canvas must transfer focus back from find input"
        );
    }
}
