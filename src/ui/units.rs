//! The tab of the process list with the systemd units that agents left behind.

use crate::clipboard::write_clipboard_text;
use crate::display::home_relative;
use crate::icons::Icon;
use crate::sidebar_tree::identity_initial;
use crate::state::{AgentEntry, AppState};
use crate::theme::{Palette, icon_px, identity_color, ui_font, ui_row};
use crate::ui::plugins::list_card;
use crate::ui::processes::{Action, ROW_HEIGHT, format_cpu, format_memory, paint_name};
use crate::ui::widgets::{
    FxHasher, Tone, copy_icon, empty_state, mark_copied, muted, paint_cached_text,
    paint_focus_ring, paint_hairline, paint_hover, paint_icon, paint_project_icon, paint_spinner,
    paint_vertical_rule, pointer_in, text_tooltip,
};
use crate::units::{Unit, UnitState};
use egui::{Align2, Color32, CornerRadius, Id, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use fastframe_fonts::Weight;
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::hash::{Hash as _, Hasher as _};
use std::path::Path;
use std::rc::Rc;

const ACTION_W: f32 = 36.0;
const FIGURE_W: f32 = 76.0;
const CPU_W: f32 = 56.0;
const STATE_W: f32 = 92.0;
const STARTUP_W: f32 = 84.0;
const MAX_CACHED_UNIT_GROUPS: usize = 4;

fn state_tone(state: UnitState) -> Option<Tone> {
    match state {
        UnitState::Failed => Some(Tone::Danger),
        UnitState::Restarting | UnitState::Broken | UnitState::Missing => Some(Tone::Warning),
        _ => None,
    }
}

fn state_color(p: &Palette, state: UnitState) -> Color32 {
    match state_tone(state) {
        Some(Tone::Danger) => p.dot_danger,
        Some(_) => p.dot_warning,
        None if state == UnitState::Running => p.dot_success,
        None => p.dot_idle,
    }
}

/// Inner corner radius of rows inside [`list_card`], matching the card border across themes.
fn card_inner_radius(p: &Palette) -> u8 {
    if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        3
    } else {
        7
    }
}

/// Paints a unit's status dot, adding distinct shapes on E-ink, Calm, and High Contrast themes.
fn paint_unit_state_dot(painter: &egui::Painter, center: Pos2, state: UnitState, p: &Palette) {
    let color = state_color(p, state);
    let is_gray = p.has_shaped_states();
    let has_shapes = is_gray || p.high_contrast;
    let ink = if is_gray { p.foreground } else { color };
    match state {
        UnitState::Failed if has_shapes => {
            let stroke = Stroke::new(1.75, ink);
            for reach in [Vec2::splat(3.0), Vec2::new(3.0, -3.0)] {
                painter.line_segment([center - reach, center + reach], stroke);
            }
        }
        UnitState::Restarting | UnitState::Broken | UnitState::Missing if has_shapes => {
            painter.circle_filled(center, 2.5, ink);
            painter.circle_stroke(center, 4.75, Stroke::new(1.0, p.dimmed(ink, 0.75)));
        }
        UnitState::Stopped | UnitState::Template | UnitState::Unknown if has_shapes => {
            let muted_ink = if is_gray { p.foreground_muted } else { color };
            painter.circle_stroke(center, 2.75, Stroke::new(1.25, muted_ink));
        }
        _ => {
            painter.circle_filled(center, 3.5, color);
        }
    }
}

/// The name of a project folder, as the sidebar has it.
pub fn project_label(state: &AppState, folder: &str) -> String {
    let mut projects = state.projects.values().chain(&state.empty_projects);
    let known = projects.find(|project| project.project_root_path.trim_end_matches('/') == folder);
    let name = known.map(|project| project.effective_name().to_owned());
    name.unwrap_or_else(|| folder.rsplit('/').next().unwrap_or(folder).to_owned())
}

/// The units that match `query`, by project (as indices into `units`).
fn group_indices(state: &AppState, units: &[Unit], query: &str) -> Vec<(String, Vec<usize>)> {
    let mut groups: BTreeMap<(String, &str), Vec<usize>> = BTreeMap::new();
    for (idx, unit) in units.iter().enumerate() {
        let label = project_label(state, &unit.project);
        let matches = if query.is_empty() {
            true
        } else {
            let file = unit.file.to_string_lossy();
            let texts = [&label, &unit.project, &unit.name, &unit.description, &*file];
            texts.into_iter().any(|text| text.to_lowercase().contains(query))
        };
        if matches {
            groups.entry((label, &unit.project)).or_default().push(idx);
        }
    }
    groups.into_iter().map(|((label, _), ids)| (label, ids)).collect()
}

/// The units that match `query`, by project.
#[cfg(test)]
fn groups<'a>(state: &AppState, units: &'a [Unit], query: &str) -> Vec<(String, Vec<&'a Unit>)> {
    group_indices(state, units, query)
        .into_iter()
        .map(|(label, ids)| (label, ids.into_iter().map(|i| &units[i]).collect()))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UnitsCacheKey {
    query_hash: u64,
    projects_hash: u64,
    units_len: usize,
    units_hash: u64,
}

impl UnitsCacheKey {
    fn from(state: &AppState, units: &[Unit], query: &str) -> Self {
        let mut qh = FxHasher::default();
        query.hash(&mut qh);

        let mut ph = FxHasher::default();
        state.projects.len().hash(&mut ph);
        let mut proj_xor = 0_u64;
        for project in state.projects.values() {
            let mut item = FxHasher::default();
            project.project_root_path.trim_end_matches('/').hash(&mut item);
            project.effective_name().hash(&mut item);
            proj_xor ^= item.finish();
        }
        proj_xor.hash(&mut ph);
        state.empty_projects.len().hash(&mut ph);
        for project in &state.empty_projects {
            project.project_root_path.trim_end_matches('/').hash(&mut ph);
            project.effective_name().hash(&mut ph);
        }

        let mut uh = FxHasher::default();
        units.len().hash(&mut uh);
        for unit in units {
            unit.name.hash(&mut uh);
            unit.project.hash(&mut uh);
            unit.description.hash(&mut uh);
            unit.file.hash(&mut uh);
        }

        Self {
            query_hash: qh.finish(),
            projects_hash: ph.finish(),
            units_len: units.len(),
            units_hash: uh.finish(),
        }
    }
}

struct CachedUnitLayout {
    groups: Vec<(String, Vec<usize>)>,
    rows: Vec<FlatRow>,
}

thread_local! {
    static UNIT_LAYOUT_CACHE: RefCell<VecDeque<(UnitsCacheKey, Rc<CachedUnitLayout>)>> =
        const { RefCell::new(VecDeque::new()) };
    #[cfg(test)]
    static UNIT_LAYOUT_CACHE_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn cached_unit_layout(state: &AppState, units: &[Unit], query: &str) -> Rc<CachedUnitLayout> {
    let key = UnitsCacheKey::from(state, units, query);
    UNIT_LAYOUT_CACHE.with_borrow_mut(|cache| {
        if let Some((_, entry)) = cache.iter().find(|(k, _)| *k == key) {
            #[cfg(test)]
            UNIT_LAYOUT_CACHE_HITS.set(UNIT_LAYOUT_CACHE_HITS.get() + 1);
            return Rc::clone(entry);
        }
        let groups = group_indices(state, units, query);
        let total_rows: usize = groups.iter().map(|(_, u)| 1 + u.len()).sum();
        let mut rows = Vec::with_capacity(total_rows);
        if let Some(last_group) = groups.len().checked_sub(1) {
            for (g, (_, group_units)) in groups.iter().enumerate() {
                rows.push(FlatRow::Project { group: g, divider: g > 0 });
                for idx in 0..group_units.len() {
                    let last = g == last_group && idx + 1 == group_units.len();
                    rows.push(FlatRow::Unit { group: g, index: idx, last });
                }
            }
        }
        let entry = Rc::new(CachedUnitLayout { groups, rows });
        if cache.len() >= MAX_CACHED_UNIT_GROUPS {
            cache.pop_front();
        }
        cache.push_back((key, Rc::clone(&entry)));
        entry
    })
}

/// The agent that was last busy in `folder`.
fn latest_agent<'a>(state: &'a AppState, folder: &str) -> Option<&'a AgentEntry> {
    let agents = state.agents.values();
    agents
        .filter(|agent| Path::new(&agent.snapshot.cwd).starts_with(folder))
        .max_by_key(|agent| (agent.updated_secs, &agent.snapshot.id))
}

fn show_project(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    rect: Rect,
    list_id: Id,
    label: &str,
    unit: &Unit,
    divider: bool,
) {
    if divider {
        paint_hairline(ui, p, rect);
    }
    let resp = ui.interact(rect, list_id.with(("project", &unit.project)), Sense::hover());
    let cy = rect.center().y;
    let image = state.project_icon_for_cwd(&unit.project);
    let fallback = (identity_color(label), identity_initial(label));
    paint_project_icon(ui, Pos2::new(rect.left() + 24.0, cy), 16.0, image, fallback);
    let path = home_relative(Path::new(&unit.project));
    let names = (label, path.as_str());
    let right = rect.right() - 16.0;
    let left = rect.left() + 24.0 + icon_px(16.0) * 0.5 + 8.0;
    paint_name(ui, p, left, cy, right, names, Weight::Medium);
    let tip = if path.is_empty() { label.to_owned() } else { format!("{label}\n{path}") };
    text_tooltip(resp, p, &tip, ui_font(Weight::Regular, 12.0));
}

fn copy_path_tooltip() -> &'static str {
    if cfg!(target_os = "macos") {
        "Copy plist path"
    } else if cfg!(windows) {
        "Copy path"
    } else {
        "Copy unit file path"
    }
}

fn show_unit(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    rect: Rect,
    list_id: Id,
    unit: &Unit,
    last: bool,
) -> Option<Action> {
    let id = list_id.with((&unit.name, unit.system));
    let agent = latest_agent(state, &unit.folder);
    let sense = if agent.is_some() { Sense::click() } else { Sense::hover() };
    let mut resp = ui.interact(rect, id, sense);
    if agent.is_some() {
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    let mut action = agent
        .filter(|_| resp.clicked())
        .map(|agent| Action::Open(agent.snapshot.id.clone()));
    let cy = rect.center().y;
    let action_w = ui_row(ACTION_W);
    let mut right = rect.right() - action_w;
    let copy_id = id.with("copy");
    let hovered = resp.has_focus()
        || ui.ctx().memory(|m| m.has_focus(copy_id))
        || pointer_in(ui, rect);
    let recently_copied = {
        let now = ui.input(|i| i.time);
        ui.data(|d| d.get_temp::<f64>(id.with("copied_at")))
            .is_some_and(|at| now - at < 1.5)
    };
    let bottom = if last { card_inner_radius(p) } else { 0 };
    let radius = CornerRadius { nw: 0, ne: 0, sw: bottom, se: bottom };
    paint_hover(ui, p, resp.id, rect, radius, hovered);
    paint_focus_ring(ui, p, rect, &resp);
    let mut copy_hovered = false;
    if hovered || recently_copied {
        let center = Pos2::new(rect.right() - action_w * 0.5, cy);
        let copy = copy_icon(ui, id, copy_path_tooltip()).small();
        let copy_resp = copy.show_at(ui, p, center, copy_id);
        copy_hovered = copy_resp.hovered() || copy_resp.contains_pointer();
        if copy_resp.clicked() {
            write_clipboard_text(ui.ctx(), &unit.file.to_string_lossy());
            mark_copied(ui, id);
            action = None;
        }
    }
    let card_bg = if p.win2k { crate::win2k::WINDOW } else { p.surface1 };
    let font = ui_font(Weight::Regular, 12.0);
    let figure = |right: f32, text: String, color: Color32| {
        let at = Pos2::new(right, cy);
        paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, text, font.clone(), color)
    };
    let tint = state_tone(unit.state).map_or(p.foreground_muted, |tone| tone.color(p));
    let state_rect = figure(right, unit.state.label().to_owned(), p.status_text(tint, card_bg));
    right -= ui_row(STATE_W).max(state_rect.width() + 10.0);
    let show_metrics = rect.width() >= ui_row(560.0);
    let show_startup = rect.width() >= ui_row(640.0);
    if show_metrics {
        if let Some(memory) = unit.memory.filter(|memory| *memory > 0) {
            let mem_rect = figure(right, format_memory(memory), p.foreground_muted);
            right -= ui_row(FIGURE_W).max(mem_rect.width() + 10.0);
        } else {
            right -= ui_row(FIGURE_W);
        }
        if let Some(cpu) = unit.cpu {
            let cpu_rect = figure(right, format_cpu(cpu), p.foreground_muted);
            right -= ui_row(CPU_W).max(cpu_rect.width() + 10.0);
        } else {
            right -= ui_row(CPU_W);
        }
    }
    if show_startup {
        if !unit.startup.is_empty() {
            let startup_rect = figure(right, unit.startup.clone(), p.foreground_extra_muted);
            right -= ui_row(STARTUP_W).max(startup_rect.width() + 10.0);
        } else {
            right -= ui_row(STARTUP_W);
        }
    }
    let mut left = rect.left() + 44.0;
    paint_vertical_rule(ui, rect.left() + 24.0, rect.y_range(), p.tree_guide);
    paint_unit_state_dot(ui.painter(), Pos2::new(left, cy), unit.state, p);
    left += 14.0;
    if unit.gone {
        let icon_w = icon_px(14.0);
        let at = Pos2::new(left + icon_w * 0.5, cy);
        let warn = p.status_text(Tone::Warning.color(p), card_bg);
        paint_icon(ui, Icon::TriangleAlert, at, 14.0, warn);
        left += icon_w + 6.0;
    }
    let names = (unit.name.as_str(), unit.description.as_str());
    paint_name(ui, p, left, cy, right, names, Weight::Regular);

    resp.widget_info(|| {
        let role = if agent.is_some() { egui::Role::Button } else { egui::Role::Label };
        egui::WidgetInfo::labeled(role, ui.is_enabled(), &unit.name)
    });
    if !copy_hovered {
        let mut lines = vec![unit.name.clone()];
        if !unit.description.is_empty() {
            lines.push(unit.description.clone());
        }
        lines.push(home_relative(&unit.file));
        let scope_label = if cfg!(target_os = "macos") {
            if unit.system { "System launch daemon" } else { "User launch agent" }
        } else if cfg!(windows) {
            if unit.system { "Windows service" } else { "Scheduled task" }
        } else if unit.system {
            "System unit"
        } else {
            "User unit"
        };
        if !show_startup && !unit.startup.is_empty() {
            lines.push(format!("{scope_label} · {}", unit.startup));
        } else {
            lines.push(scope_label.into());
        }
        if !show_metrics {
            let mut stats = Vec::new();
            if let Some(cpu) = unit.cpu {
                stats.push(format!("CPU {}", format_cpu(cpu)));
            }
            if let Some(memory) = unit.memory.filter(|m| *m > 0) {
                stats.push(format!("Memory {}", format_memory(memory)));
            }
            if !stats.is_empty() {
                lines.push(stats.join(" · "));
            }
        }
        let folder = home_relative(Path::new(&unit.folder));
        lines.push(if unit.gone { format!("{folder} no longer exists") } else { format!("Refers to {folder}") });
        if let Some(agent) = agent {
            lines.push(format!("Click to open {}", agent.snapshot.display_title()));
        }
        text_tooltip(resp, p, &lines.join("\n"), font);
    }
    action
}

enum FlatRow {
    Project { group: usize, divider: bool },
    Unit { group: usize, index: usize, last: bool },
}

fn loading_caption() -> &'static str {
    if cfg!(target_os = "macos") {
        "Scanning launch agents…"
    } else if cfg!(windows) {
        "Scanning tasks and services…"
    } else {
        "Scanning systemd units…"
    }
}

pub fn show_units(ui: &mut Ui, state: &AppState, p: &Palette, filter: &str) -> Option<Action> {
    let Some(units) = state.units.list() else {
        ui.add_space((ui.available_height() * 0.36 - 20.0).max(48.0));
        let size = Vec2::new(ui.available_width(), ui_row(20.0));
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        paint_spinner(ui.painter(), rect.center(), 8.0, p.foreground_muted, state.anim_time());
        ui.add_space(8.0);
        ui.vertical_centered(|ui| {
            ui.label(muted(p, loading_caption()));
        });
        if crate::motion::effect(crate::motion::Effect::StatusMotion) {
            ui.ctx().request_repaint();
        }
        return None;
    };
    let query = filter.trim().to_lowercase();
    let layout = cached_unit_layout(state, units, &query);
    if layout.groups.is_empty() {
        let (icon, title, detail) = if query.is_empty() {
            let (title, detail) = if cfg!(target_os = "macos") {
                (
                    "No launch agents",
                    "Launch agents show up here when their plist names a workspace or a worktree.",
                )
            } else if cfg!(windows) {
                (
                    "No tasks or services",
                    "Scheduled tasks and services show up here when their command names a workspace or a worktree.",
                )
            } else {
                (
                    "No systemd units",
                    "Units show up here when their file names a workspace or a worktree.",
                )
            };
            (Icon::Settings, title, detail)
        } else {
            (Icon::Search, "No matching items", "Try a name, project, or part of its path.")
        };
        empty_state(ui, p, icon, title, detail, None);
        return None;
    }
    let mut action = None;
    list_card(ui, p, |ui| {
        let row_h = ui_row(ROW_HEIGHT);
        let rows = &layout.rows;
        let size = Vec2::new(ui.available_width(), row_h * rows.len() as f32);
        let (block, slot) = ui.allocate_exact_size(size, Sense::hover());
        let view = ui.clip_rect();
        let first = (((view.top() - block.top()) / row_h).floor().max(0.0) as usize).min(rows.len());
        let last = (((view.bottom() - block.top()) / row_h).ceil().max(0.0) as usize).min(rows.len());
        for i in first..last {
            let top = block.top() + row_h * i as f32;
            let rect = Rect::from_min_size(Pos2::new(block.left(), top), Vec2::new(block.width(), row_h));
            match rows[i] {
                FlatRow::Project { group, divider } => {
                    let (label, group_units) = &layout.groups[group];
                    show_project(ui, state, p, rect, slot.id, label, &units[group_units[0]], divider);
                }
                FlatRow::Unit { group, index, last } => {
                    let unit = &units[layout.groups[group].1[index]];
                    action = show_unit(ui, state, p, rect, slot.id, unit, last).or(action.take());
                }
            }
        }
    });
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::theme::ThemeKind;
    use crate::units::unit;

    #[test]
    fn units_are_grouped_by_project_and_filtered() {
        let text = fastframe_text::detect();
        let url = "ws://127.0.0.1:1/ws".to_owned();
        let config = AppConfig::default();
        let state = AppState::new(url, None, ThemeKind::PaseoDark, text, None, config);
        let units = [
            unit("a.service", "/w/web", UnitState::Running),
            unit("b.service", "/w/app", UnitState::Failed),
            unit("c.timer", "/w/web", UnitState::Waiting),
        ];
        let names = |query| -> Vec<_> {
            let groups = groups(&state, &units, query).into_iter();
            let names = |units: Vec<&Unit>| units.iter().map(|u| u.name.clone()).collect::<Vec<_>>();
            groups.map(|(label, units)| (label, names(units))).collect()
        };
        let app = ("app".to_owned(), vec!["b.service".to_owned()]);
        let web = ("web".to_owned(), vec!["a.service".to_owned(), "c.timer".to_owned()]);
        assert_eq!(names(""), [app.clone(), web.clone()]);
        assert_eq!(names("web"), [web]);
        assert_eq!(names("b.serv"), [app]);
        assert!(names("nothing").is_empty());
    }

    #[test]
    fn units_list_virtualizes_to_visible_rows_only() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let units: Vec<Unit> = (0..400)
            .map(|i| unit(&format!("svc-{i:03}.service"), "/w/web", UnitState::Running))
            .collect();
        state.units.set(units);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(860.0, 320.0));
        ctx.enable_accesskit();
        let p = state.palette;
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                ui.set_clip_rect(screen);
                show_units(ui, &state, &p, "");
            },
        );
        let tree = out.platform_output.accesskit_update.take().expect("accesskit tree");
        let unit_nodes = tree
            .nodes
            .iter()
            .filter(|(_, node)| node.label().is_some_and(|l| l.starts_with("svc-")))
            .count();
        out.drop_without_applying_deltas();
        assert!(
            (1..30).contains(&unit_nodes),
            "expected only visible rows to be built, got {unit_nodes}"
        );
    }

    #[test]
    fn unit_state_dots_use_distinct_shapes_in_high_contrast_and_eink() {
        let ctx = egui::Context::default();
        for kind in [ThemeKind::HighContrastDark, ThemeKind::HighContrastLight, ThemeKind::EInk] {
            let p = Palette::for_theme(kind);
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                paint_unit_state_dot(ui.painter(), Pos2::new(20.0, 20.0), UnitState::Failed, &p);
            });
            let lines = out
                .shapes
                .iter()
                .filter(|s| matches!(s.shape, egui::Shape::LineSegment { .. }))
                .count();
            out.textures_delta.clear();
            assert_eq!(lines, 2, "{kind:?} should draw a cross for Failed units");
        }
    }

    #[test]
    fn unit_layout_cache_hits_on_unchanged_frames_and_invalidates_on_changes() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let units = vec![
            unit("a.service", "/w/web", UnitState::Running),
            unit("b.service", "/w/app", UnitState::Failed),
        ];
        UNIT_LAYOUT_CACHE.with_borrow_mut(|c| c.clear());
        UNIT_LAYOUT_CACHE_HITS.set(0);

        let first = cached_unit_layout(&state, &units, "");
        assert_eq!(UNIT_LAYOUT_CACHE_HITS.get(), 0);

        let second = cached_unit_layout(&state, &units, "");
        assert_eq!(UNIT_LAYOUT_CACHE_HITS.get(), 1);
        assert!(Rc::ptr_eq(&first, &second));

        // Changing query misses and caches a separate entry.
        let filtered = cached_unit_layout(&state, &units, "web");
        assert_eq!(UNIT_LAYOUT_CACHE_HITS.get(), 1);
        assert_eq!(filtered.groups.len(), 1);

        // Returning to previous query hits the bounded cache.
        let again = cached_unit_layout(&state, &units, "");
        assert_eq!(UNIT_LAYOUT_CACHE_HITS.get(), 2);
        assert!(Rc::ptr_eq(&first, &again));

        // Renaming a project invalidates the cache key.
        let proj: crate::protocol::ProjectDescriptor = serde_json::from_value(serde_json::json!({
            "projectId": "p-web",
            "projectDisplayName": "Web Portal",
            "projectRootPath": "/w/web"
        }))
        .unwrap();
        state.projects.insert("p-web".into(), proj);
        let renamed = cached_unit_layout(&state, &units, "");
        assert_eq!(UNIT_LAYOUT_CACHE_HITS.get(), 2);
        assert!(renamed.groups.iter().any(|(label, _)| label == "Web Portal"));

        // Bound check: inserting more distinct queries than MAX_CACHED_UNIT_GROUPS never exceeds cap.
        for i in 0..(MAX_CACHED_UNIT_GROUPS + 4) {
            let _ = cached_unit_layout(&state, &units, &format!("q-{i}"));
        }
        UNIT_LAYOUT_CACHE.with_borrow(|c| assert!(c.len() <= MAX_CACHED_UNIT_GROUPS));
    }
}
