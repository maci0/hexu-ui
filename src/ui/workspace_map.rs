//! Every workspace as a tile, project by project. A tile keeps its place while its size and mark
//! change, so that it can be found by where it is.

use crate::display::{plural, relative_time};
use crate::markdown::InlineSpan;
use crate::navigate::{DAY, WEEK};
use crate::protocol::AgentStatus;
use crate::state::{ActiveView, AppState};
use crate::sidebar_tree::identity_initial;
use crate::theme::{Palette, contrast, icon_px, identity_color, ui_font, ui_row};
use crate::ui::timeline::show_unconnected;
use crate::ui::widgets::{
    cached_no_wrap_galley, empty_state, lines_tooltip, open_question, page, page_header,
    paint_cached_text, paint_project_icon, paint_status_indicator, paint_truncated_text,
    pointer_in, pulse_phase, search_field, tooltip,
};
use crate::icons::Icon;
use egui::{Align2, Color32, CornerRadius, Key, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2};
use fastframe_fonts::Weight;
use std::collections::BTreeMap;

const CELL: f32 = 30.0;
const COLUMNS: usize = 6;
const BLOCK_GAP: Vec2 = Vec2::new(24.0, 18.0);
const LABEL_HEIGHT: f32 = 22.0;
/// Size of the icon beside a project's name.
const ICON: f32 = 14.0;
/// Room for a project's name above a single tile.
const NARROWEST: f32 = 4.0 * CELL;

struct Tile {
    id: String,
    size: f32,
}

struct Block {
    label: String,
    project_id: Option<String>,
    tiles: Vec<Tile>,
}

#[derive(Default)]
pub struct WorkspaceMap {
    query: String,
    /// The versions of agents, workspaces, visits, the minute, and the open workspace that `blocks` were made for.
    key: Option<(u64, u64, u64, i64, Option<String>)>,
    blocks: Vec<Block>,
    was_shown: bool,
    #[cfg(test)]
    rebuilds: usize,
}

impl WorkspaceMap {
    fn refresh(&mut self, state: &AppState) {
        let key = (
            state.agents_version,
            state.workspaces_version,
            state.sweep_version,
            state.frame_now_secs / 60,
            state.selected_workspace_id.clone(),
        );
        if self.key.as_ref() != Some(&key) {
            self.blocks = blocks(state);
            self.key = Some(key);
            #[cfg(test)]
            {
                self.rebuilds += 1;
            }
        }
    }
}

/// How large the tile of a workspace is after `age` seconds without a visit.
const fn tile_size(age: Option<i64>) -> f32 {
    match age {
        Some(..DAY) => 26.0,
        Some(..WEEK) => 20.0,
        Some(..2_592_000) => 14.0,
        _ => 10.0,
    }
}

/// The projects by when their first workspace was made, so that a new one goes to the end.
fn blocks(state: &AppState) -> Vec<Block> {
    let mut projects: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    for (id, ws) in &state.workspaces {
        let project = ws.project_id.as_deref().filter(|id| !id.is_empty()).unwrap_or_else(|| ws.effective_project_name());
        projects.entry(project).or_default().push((ws.created_at.as_deref().unwrap_or_default(), id));
    }
    let mut projects: Vec<_> = projects.into_iter().collect();
    for (_, members) in &mut projects {
        members.sort_unstable();
    }
    projects.sort_by(|(a, first), (b, second)| first[0].0.cmp(second[0].0).then_with(|| a.cmp(b)));
    let tile = |id: &str| Tile {
        id: id.to_owned(),
        size: tile_size(state.workspace_touched_secs(id).map(|secs| state.frame_now_secs - secs)),
    };
    projects
        .into_iter()
        .map(|(_, members)| {
            let first = &state.workspaces[members[0].1];
            Block {
                label: first.effective_project_name().to_owned(),
                project_id: first.project_id.clone(),
                tiles: members.iter().map(|(_, id)| tile(id)).collect(),
            }
        })
        .collect()
}

/// Number of tile columns that fit within `width` at `cell`.
fn block_columns(width: f32, cell: f32) -> usize {
    ((width / cell).floor() as usize).clamp(1, COLUMNS)
}

/// Where the projects go on shelves of `width`, and the height of all shelves.
fn shelves(blocks: &[Block], width: f32, cell: f32) -> (Vec<Rect>, f32) {
    let max_cols = block_columns(width, cell);
    let min_block = NARROWEST.min(width.max(cell));
    let (mut at, mut shelf) = (Pos2::ZERO, 0.0_f32);
    let places = blocks.iter().map(|block| {
        let columns = block.tiles.len().min(max_cols) as f32;
        let rows = block.tiles.len().div_ceil(max_cols) as f32;
        let size = Vec2::new((columns * cell).max(min_block), ui_row(LABEL_HEIGHT) + rows * cell);
        if at.x > 0.0 && at.x + size.x > width {
            at = Pos2::new(0.0, at.y + shelf + BLOCK_GAP.y);
            shelf = 0.0;
        }
        let place = Rect::from_min_size(at, size);
        at.x += size.x + BLOCK_GAP.x;
        shelf = shelf.max(size.y);
        place
    });
    (places.collect(), at.y + shelf)
}

/// The size of a cell: larger than [`CELL`] while all projects still fit into `room`.
fn cell_size(blocks: &[Block], room: Vec2) -> f32 {
    let larger = [3.0 * CELL, 2.0 * CELL, 1.5 * CELL];
    larger
        .into_iter()
        .find(|&cell| {
            let fits_width = blocks
                .iter()
                .all(|block| (block.tiles.len().min(COLUMNS) as f32 * cell).max(NARROWEST) <= room.x);
            fits_width && shelves(blocks, room.x, cell).1 <= room.y
        })
        .unwrap_or(CELL)
}

pub fn show(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    let mut map = std::mem::take(&mut state.workspace_map);
    map.refresh(state);
    // Typing goes to the search as soon as the page opens.
    let opened = !std::mem::replace(&mut map.was_shown, true);
    let mut open = None;
    page(ui, "workspace_map", 1400.0, |ui| {
        let mut subtitle = "The larger the tile, the more recently you were there.".to_owned();
        if !map.blocks.is_empty() {
            let workspaces = plural(state.workspaces.len(), "workspace");
            subtitle = format!("{workspaces} in {}. {subtitle}", plural(map.blocks.len(), "project"));
        }
        let mut entered = false;
        let mut search_id = None;
        page_header(ui, &p, "Map", &subtitle, |ui| {
            let width = ui.available_width().min(ui_row(280.0));
            let field = search_field(ui, &p, "map_search", &mut map.query, "Find a workspace", width);
            search_id = Some(field.id);
            if opened {
                field.request_focus();
            }
            if !map.query.is_empty()
                && !state.command_center.open
                && state.switcher.is_none()
                && open_question(ui.ctx()).is_none()
                && !egui::Popup::is_any_open(ui.ctx())
                && ui.ctx().memory(|m| m.top_modal_layer().is_none())
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
            {
                map.query.clear();
                field.request_focus();
            }
            entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        });
        if map.blocks.is_empty() {
            if !show_unconnected(ui, state, &p) {
                empty_state(
                    ui,
                    &p,
                    Icon::LayoutGrid,
                    "No workspaces yet",
                    "Create a workspace to see it here.",
                    None,
                );
            }
            return;
        }
        let query = map.query.trim().to_ascii_lowercase();
        let finds = |id: &str| {
            query.is_empty()
                || state.workspaces.get(id).is_some_and(|ws| ws.matches(&query))
                || !state.workspace_agents_matching(id, &query).is_empty()
        };
        let first = (!query.is_empty())
            .then(|| {
                map.blocks
                    .iter()
                    .flat_map(|b| &b.tiles)
                    .find(|t| finds(&t.id))
                    .map(|t| t.id.clone())
            })
            .flatten();
        let has_match = query.is_empty() || first.is_some();
        ui.scope(|ui| show_legend(ui, &p, !query.is_empty(), has_match));
        if !query.is_empty() && !has_match {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("No matching workspaces")
                    .font(ui_font(Weight::Regular, 12.0))
                    .color(p.foreground_muted),
            );
        }
        ui.add_space(16.0);
        let (origin, width) = (ui.cursor().min, ui.available_width());
        let label_height = ui_row(LABEL_HEIGHT);
        let cell_size = cell_size(&map.blocks, ui.available_size());
        let cols = block_columns(width, cell_size);
        // The largest tiles begin where the name of their project does.
        let inset = (cell_size - cell_size / CELL * tile_size(Some(0))) * 0.5;
        let (places, height) = shelves(&map.blocks, width, cell_size);
        let clip = ui.clip_rect();
        for (block_idx, (block, place)) in map.blocks.iter().zip(places).enumerate() {
            let place = place.translate(origin.to_vec2());
            if !ui.is_rect_visible(place) {
                continue;
            }
            let own = identity_color(&block.label);
            let id = block.project_id.as_deref();
            // A black or white icon would leave the tiles invisible.
            let raw_color = id.and_then(|id| state.project_icon_color(id)).unwrap_or(own);
            let toned = if p.eink { crate::eink::grey(raw_color) } else { raw_color };
            let color = if contrast(toned, p.surface0) < 1.6 {
                p.foreground_extra_muted
            } else {
                toned
            };
            let grid_top = place.min.y + label_height;
            let total_rows = block.tiles.len().div_ceil(cols);
            let first_row = ((clip.top() - grid_top) / cell_size).floor().max(0.0) as usize;
            let end_row = (((clip.bottom() - grid_top) / cell_size).ceil().max(0.0) as usize).min(total_rows);
            let start_idx = (first_row * cols).min(block.tiles.len());
            let end_idx = (end_row * cols).min(block.tiles.len());
            let mut any = query.is_empty();
            for (n, tile) in block.tiles.iter().enumerate().take(end_idx).skip(start_idx) {
                let found = finds(&tile.id);
                any |= found;
                let cell = Vec2::new((n % cols) as f32, (n / cols) as f32) * cell_size;
                let cell = Rect::from_min_size(place.min + Vec2::new(-inset, label_height) + cell, Vec2::splat(cell_size));
                let is_first = first.as_deref() == Some(tile.id.as_str());
                if show_tile(ui, state, tile, color, cell, found, is_first) {
                    open = Some(tile.id.clone());
                }
            }
            let header_rect = Rect::from_min_size(place.min, Vec2::new(place.width(), label_height));
            if ui.is_rect_visible(header_rect) {
                if !any {
                    any = block.tiles.iter().any(|tile| finds(&tile.id));
                }
                let y = place.top() + label_height * 0.5 - 2.0;
                let font = ui_font(Weight::Medium, 12.0);
                let image = id.and_then(|id| state.project_icon_for_project_id(id));
                let mut header_ui = ui.new_child(UiBuilder::new());
                if !any {
                    header_ui.multiply_opacity(if p.high_contrast { crate::high_contrast::DISABLED_ALPHA } else { 0.4 });
                }
                let icon_size = icon_px(ICON);
                let at = Pos2::new(place.left() + icon_size * 0.5, y);
                paint_project_icon(&header_ui, at, ICON, image, (own, identity_initial(&block.label)));
                let left = place.left() + icon_size + 6.0;
                let label_room = (place.right() - 2.0 - left).max(0.0);
                paint_truncated_text(
                    header_ui.painter(),
                    left,
                    y,
                    label_room,
                    &block.label,
                    font.clone(),
                    p.foreground_muted,
                );
                if pointer_in(ui, header_rect) {
                    let full_w = cached_no_wrap_galley(ui.painter(), &block.label, font, p.foreground_muted)
                        .size()
                        .x;
                    if full_w > label_room + 1.0 {
                        let resp = ui.interact(
                            header_rect,
                            ui.scope_id().with(("map_project_label", block_idx)),
                            Sense::hover(),
                        );
                        tooltip(resp, &p, &block.label, None);
                    }
                }
            }
        }
        ui.allocate_space(Vec2::new(width, height));
        if entered && !query.is_empty() {
            open = open.take().or(first);
            if open.is_none()
                && let Some(id) = search_id
            {
                ui.memory_mut(|m| m.request_focus(id));
            }
        }
    });
    if let Some(id) = open {
        map.query.clear();
        state.select_workspace(id);
    }
    if state.active_view != ActiveView::Map {
        map.was_shown = false;
    }
    state.workspace_map = map;
}

/// The outline of the open workspace's tile.
fn open_edge(p: &Palette) -> Color32 {
    p.foreground_muted
}

struct Marker {
    size: f32,
    color: Color32,
    status: AgentStatus,
    found: bool,
    edge: Option<Color32>,
}

impl Marker {
    fn paint(self, ui: &Ui, p: &Palette, center: Pos2, time: f64) {
        let Self { size, color, status, found, edge } = self;
        let square = Rect::from_center_size(center, Vec2::splat(size));
        let square_corners = p.macos9 || p.win2k || p.nextstep;
        let radius = if square_corners {
            CornerRadius::ZERO
        } else {
            CornerRadius::same((size * 0.24) as u8)
        };
        let mut fill = if found { color } else { color.gamma_multiply(0.14) };
        if status == AgentStatus::Running && found {
            fill = fill.gamma_multiply(0.45 + 0.55 * pulse_phase(time));
        }
        ui.painter().rect_filled(square, radius, fill);
        if let Some(edge) = edge {
            let edge_radius = if square_corners { CornerRadius::ZERO } else { radius + 2 };
            ui.painter().rect_stroke(square.expand(2.0), edge_radius, Stroke::new(2.0, edge), StrokeKind::Outside);
        }
        if found {
            paint_mark(ui, p, square.right_top() + Vec2::new(-1.0, 1.0), status);
        }
    }
}

/// Says what the marks on the tiles mean, and which tile the Enter key opens during a search.
fn show_legend(ui: &mut Ui, p: &Palette, searching: bool, has_match: bool) {
    const OUTLINE: f32 = 14.0;
    let dot = if p.has_shaped_states() || p.high_contrast { 14.0 } else { 7.0 };
    let font = ui_font(Weight::Regular, 12.0);
    let outline_radius = if p.macos9 || p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(3)
    };
    ui.spacing_mut().item_spacing = Vec2::new(16.0, 2.0);
    ui.horizontal_wrapped(|ui| {
        let mut entry = |label: &str, mark: f32, paint: &dyn Fn(&Ui, Pos2)| {
            let text = cached_no_wrap_galley(ui.painter(), label, font.clone(), p.foreground_muted).size().x;
            let size = Vec2::new(mark + 6.0 + text.ceil(), ui_row(20.0));
            let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label));
            paint(ui, Pos2::new(rect.left() + mark * 0.5, rect.center().y));
            let at = Pos2::new(rect.left() + mark + 6.0, rect.center().y);
            paint_cached_text(ui.painter(), at, Align2::LEFT_CENTER, label, font.clone(), p.foreground_muted);
        };
        for (label, status) in [
            ("Running", AgentStatus::Running),
            ("Needs input", AgentStatus::NeedsInput),
            ("Failed", AgentStatus::Failed),
            ("Rate limited", AgentStatus::RateLimited),
            ("Unread", AgentStatus::Unread),
        ] {
            entry(label, dot, &|ui, at| paint_mark(ui, p, at, status));
        }
        let outline = |color: Color32| {
            move |ui: &Ui, at: Pos2| {
                let square = Rect::from_center_size(at, Vec2::splat(OUTLINE));
                ui.painter().rect_stroke(square, outline_radius, Stroke::new(2.0, color), StrokeKind::Inside);
            }
        };
        entry("Open", OUTLINE, &outline(open_edge(p)));
        if searching && has_match {
            entry("First match, opens with Enter", OUTLINE, &outline(p.foreground));
        }
    });
}

/// What the agents of a workspace are up to, as a dot, or as a shape where colors are faint.
/// Nothing for idle ones.
fn paint_mark(ui: &Ui, p: &Palette, at: Pos2, status: AgentStatus) {
    let color = match status {
        AgentStatus::NeedsInput => p.dot_warning,
        AgentStatus::Failed => p.dot_danger,
        AgentStatus::RateLimited => p.dot_rate_limit,
        AgentStatus::Unread => p.dot_success,
        AgentStatus::Running => p.dot_running,
        AgentStatus::Idle => return,
    };
    if p.has_shaped_states() || p.high_contrast {
        ui.painter().circle_filled(at, 7.0, p.surface0);
        paint_status_indicator(ui.painter(), at, status, p, 0.0);
    } else {
        ui.painter().circle_filled(at, 4.5, p.surface0);
        ui.painter().circle_filled(at, 3.0, color);
    }
}

fn show_tile(ui: &Ui, state: &AppState, tile: &Tile, color: Color32, cell: Rect, found: bool, is_first: bool) -> bool {
    #[cfg(test)]
    tests::TILE_VISITS.set(tests::TILE_VISITS.get() + 1);
    let p = &state.palette;
    let response = ui.interact(cell, ui.scope_id().with(("map_tile", &tile.id)), Sense::click());
    crate::render_cache::record_widget(&response);
    let Some(ws) = state.workspaces.get(&tile.id) else {
        return false;
    };
    let status = state.workspace_status(&tile.id);
    let lit = response.hovered() || response.has_focus();
    let pressed = response.is_pointer_button_down_on() && response.hovered();
    let base = if pressed {
        (tile.size - 1.0).max(8.0)
    } else if lit {
        (tile.size + 4.0).min(CELL - 2.0)
    } else {
        tile.size
    };
    let size = base * cell.width() / CELL;
    if status == AgentStatus::Running && found && crate::motion::effect(crate::motion::Effect::StatusMotion) {
        crate::ui::widgets::keep_animated();
    }
    let is_open = state.selected_workspace_id.as_deref() == Some(tile.id.as_str());
    let edge = if response.has_focus() {
        Some(p.border_focus)
    } else if is_first || response.hovered() {
        Some(p.foreground)
    } else {
        is_open.then(|| open_edge(p))
    };
    Marker { size, color, status, found, edge }.paint(ui, p, cell.center(), state.anim_time());
    let title = ws.title_across_projects();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), title));
    let clicked = response.clicked();
    if response.hovered() {
        let mut lines = vec![(title.to_owned(), false)];
        let subtitle = ws.name_beside_title();
        if !subtitle.is_empty() {
            lines.push((subtitle.to_owned(), false));
        }
        if let Some(secs) = state.workspace_touched_secs(&tile.id) {
            let ago = relative_time(secs, state.frame_now_secs);
            let visit = if ago == "now" {
                "Last visit: just now".to_owned()
            } else {
                format!("Last visit: {ago} ago")
            };
            lines.push((visit, false));
        }
        if let Some(last) = state.last_message(&tile.id, 120, false) {
            let summary: String = last.spans.iter().map(InlineSpan::text).collect();
            if !summary.is_empty() {
                lines.push((summary, false));
            }
        }
        lines_tooltip(response, p, &lines);
    }
    clicked
}

#[cfg(test)]
pub(crate) fn reset_tile_visits() {
    tests::TILE_VISITS.set(0);
}

#[cfg(test)]
pub(crate) fn tile_visits() -> usize {
    tests::TILE_VISITS.get()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::WorkspaceDescriptor;
    use crate::theme::ThemeKind;
    use std::cell::Cell;

    thread_local! {
        pub(crate) static TILE_VISITS: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn a_new_workspace_goes_to_the_end_and_moves_no_other_project() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let mut add = |project: &str, name: &str, day: u32| {
            let ws = WorkspaceDescriptor {
                id: format!("{project}/{name}"),
                project_id: Some(project.into()),
                project_display_name: Some(project.into()),
                name: name.into(),
                created_at: Some(format!("2026-01-{day:02}T00:00:00Z")),
                ..Default::default()
            };
            state.workspaces.insert(ws.id.clone(), ws);
            blocks(&state)
                .iter()
                .map(|block| (block.label.clone(), block.tiles.iter().map(|tile| tile.id.clone()).collect::<Vec<_>>().join(" ")))
                .collect::<Vec<_>>()
        };
        add("zoo", "one", 1);
        let before = add("api", "one", 2);
        assert_eq!(before[0], ("zoo".into(), "zoo/one".into()), "the older project comes first");
        assert_eq!(add("bee", "one", 3)[..2], before);
        assert_eq!(add("zoo", "two", 4)[0].1, "zoo/one zoo/two");
    }

    #[test]
    fn tiles_grow_while_all_projects_fit() {
        let project = |tiles: usize| Block {
            label: "app".into(),
            project_id: None,
            tiles: (0..tiles).map(|n| Tile { id: n.to_string(), size: 26.0 }).collect(),
        };
        let cell = |projects: usize, tiles: usize, room: Vec2| {
            let blocks: Vec<_> = (0..projects).map(|_| project(tiles)).collect();
            let cell = cell_size(&blocks, room);
            assert!(cell == CELL || shelves(&blocks, room.x, cell).1 <= room.y);
            cell
        };
        let full_hd = Vec2::new(1400.0, 780.0);
        assert_eq!(cell(4, 3, full_hd), 3.0 * CELL);
        assert_eq!(cell(20, 6, full_hd), 2.0 * CELL);
        assert_eq!(cell(24, 12, full_hd), 1.5 * CELL);
        assert_eq!(cell(100, 12, full_hd), CELL);
        assert_eq!(cell(4, 3, Vec2::new(500.0, 100.0)), CELL);
    }

    #[test]
    fn the_open_tile_outline_stands_out_in_every_theme() {
        for theme in ThemeKind::ALL {
            let p = Palette::for_theme(theme);
            assert!(contrast(open_edge(&p), p.surface0) >= 3.0, "{theme:?}");
        }
    }

    #[test]
    fn narrow_viewport_does_not_pick_cells_wider_than_room() {
        let block = Block {
            label: "app".into(),
            project_id: None,
            tiles: (0..6).map(|n| Tile { id: n.to_string(), size: 26.0 }).collect(),
        };
        let room = Vec2::new(400.0, 700.0);
        let cell = cell_size(&[block], room);
        assert_eq!(cell, 2.0 * CELL);
        assert!(6.0 * cell <= room.x);
    }

    #[test]
    fn map_cache_reuses_blocks_and_invalidates_on_selection_or_visit() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        state.frame_now_secs = 100 * DAY;
        let ws = WorkspaceDescriptor {
            id: "old".into(),
            project_id: Some("p".into()),
            project_display_name: Some("proj".into()),
            name: "old".into(),
            created_at: Some("2025-01-01T00:00:00Z".into()),
            ..Default::default()
        };
        state.workspaces.insert("old".into(), ws);
        let mut map = WorkspaceMap::default();
        map.refresh(&state);
        assert_eq!(map.rebuilds, 1);
        assert_eq!(map.blocks[0].tiles[0].size, 10.0);
        map.refresh(&state);
        assert_eq!(map.rebuilds, 1, "unchanged inputs must hit cache");
        state.selected_workspace_id = Some("old".into());
        map.refresh(&state);
        assert_eq!(map.rebuilds, 2, "changing selected workspace must invalidate cache");
        assert_eq!(map.blocks[0].tiles[0].size, 26.0);
        state.sweep_version = state.sweep_version.wrapping_add(1);
        map.refresh(&state);
        assert_eq!(map.rebuilds, 3, "visit update must invalidate cache");
    }
}
