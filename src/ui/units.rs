//! The tab of the process list with the systemd units that agents left behind.

use crate::clipboard::write_clipboard_text;
use crate::display::home_relative;
use crate::icons::Icon;
use crate::sidebar_tree::identity_initial;
use crate::state::{AgentEntry, AppState};
use crate::theme::{Palette, identity_color, ui_font, ui_row};
use crate::ui::plugins::list_card;
use crate::ui::processes::{Action, ROW_HEIGHT, format_cpu, format_memory, paint_name};
use crate::ui::widgets::{
    Tone, copy_icon, empty_state, hairline, mark_copied, paint_cached_text, paint_hover, paint_icon,
    paint_project_icon, paint_spinner, paint_vertical_rule, text_tooltip,
};
use crate::units::{Unit, UnitState};
use egui::{Align2, Color32, CornerRadius, Pos2, Sense, Ui, Vec2};
use fastframe_fonts::Weight;
use std::collections::BTreeMap;
use std::path::Path;

const ACTION_W: f32 = 36.0;
const FIGURE_W: f32 = 76.0;
const CPU_W: f32 = 56.0;
const STATE_W: f32 = 92.0;
const STARTUP_W: f32 = 84.0;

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

/// The name of a project folder, as the sidebar has it.
pub fn project_label(state: &AppState, folder: &str) -> String {
    let mut projects = state.projects.values().chain(&state.empty_projects);
    let known = projects.find(|project| project.project_root_path.trim_end_matches('/') == folder);
    let name = known.map(|project| project.effective_name().to_owned());
    name.unwrap_or_else(|| folder.rsplit('/').next().unwrap_or(folder).to_owned())
}

/// The units that match `query`, by project.
fn groups<'a>(state: &AppState, units: &'a [Unit], query: &str) -> Vec<(String, Vec<&'a Unit>)> {
    let mut groups: BTreeMap<(String, &str), Vec<&Unit>> = BTreeMap::new();
    for unit in units {
        let label = project_label(state, &unit.project);
        let file = unit.file.to_string_lossy();
        let texts = [&label, &unit.project, &unit.name, &unit.description, &*file];
        if texts.into_iter().any(|text| text.to_lowercase().contains(query)) {
            groups.entry((label, &unit.project)).or_default().push(unit);
        }
    }
    groups.into_iter().map(|((label, _), units)| (label, units)).collect()
}

/// The agent that was last busy in `folder`.
fn latest_agent<'a>(state: &'a AppState, folder: &str) -> Option<&'a AgentEntry> {
    let agents = state.agents.values();
    agents
        .filter(|agent| Path::new(&agent.snapshot.cwd).starts_with(folder))
        .max_by_key(|agent| (agent.updated_secs, &agent.snapshot.id))
}

fn show_project(ui: &mut Ui, state: &AppState, p: &Palette, label: &str, unit: &Unit) {
    let size = Vec2::new(ui.available_width(), ui_row(ROW_HEIGHT));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let cy = rect.center().y;
    let image = state.project_icon_for_cwd(&unit.project);
    let fallback = (identity_color(label), identity_initial(label));
    paint_project_icon(ui, Pos2::new(rect.left() + 24.0, cy), 16.0, image, fallback);
    let path = home_relative(Path::new(&unit.project));
    let names = (label, path.as_str());
    let right = rect.right() - 16.0;
    paint_name(ui, p, rect.left() + 40.0, cy, right, names, Weight::Medium);
}

fn show_unit(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    unit: &Unit,
    last: bool,
) -> Option<Action> {
    let size = Vec2::new(ui.available_width(), ui_row(ROW_HEIGHT));
    let (rect, slot) = ui.allocate_exact_size(size, Sense::hover());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let id = slot.id.with((&unit.name, unit.system));
    let agent = latest_agent(state, &unit.folder);
    let sense = if agent.is_some() { Sense::click() } else { Sense::hover() };
    let resp = ui.interact(rect, id, sense);
    let action = agent.filter(|_| resp.clicked());
    let action = action.map(|agent| Action::Open(agent.snapshot.id.clone()));
    let cy = rect.center().y;
    let mut right = rect.right() - ACTION_W;
    let hovered = resp.has_focus() || ui.rect_contains_pointer(rect);
    let bottom = if last { 7 } else { 0 };
    let radius = CornerRadius { nw: 0, ne: 0, sw: bottom, se: bottom };
    paint_hover(ui, p, resp.id, rect, radius, hovered);
    if hovered {
        let center = Pos2::new(rect.right() - ACTION_W * 0.5, cy);
        let copy = copy_icon(ui, id, "Copy the path of the unit file").small();
        if copy.show_at(ui, p, center, id.with("copy")).clicked() {
            write_clipboard_text(ui.ctx(), &unit.file.to_string_lossy());
            mark_copied(ui, id);
        }
    }
    let font = ui_font(Weight::Regular, 12.0);
    let figure = |right: f32, text: String, color: Color32| {
        let at = Pos2::new(right, cy);
        paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, text, font.clone(), color);
    };
    let tint = state_tone(unit.state).map_or(p.foreground_muted, |tone| tone.color(p));
    figure(right, unit.state.label().to_owned(), p.status_text(tint, p.surface1));
    right -= ui_row(STATE_W);
    if rect.width() >= ui_row(560.0) {
        if let Some(memory) = unit.memory.filter(|memory| *memory > 0) {
            figure(right, format_memory(memory), p.foreground_muted);
        }
        right -= ui_row(FIGURE_W);
        if let Some(cpu) = unit.cpu {
            figure(right, format_cpu(cpu), p.foreground_muted);
        }
        right -= ui_row(CPU_W);
    }
    if rect.width() >= ui_row(640.0) {
        figure(right, unit.startup.clone(), p.foreground_extra_muted);
        right -= ui_row(STARTUP_W);
    }
    let mut left = rect.left() + 44.0;
    paint_vertical_rule(ui, rect.left() + 24.0, rect.y_range(), p.tree_guide);
    ui.painter().circle_filled(Pos2::new(left, cy), 3.5, state_color(p, unit.state));
    left += 14.0;
    if unit.gone {
        let at = Pos2::new(left + 6.0, cy);
        paint_icon(ui, Icon::TriangleAlert, at, 14.0, Tone::Warning.color(p));
        left += 20.0;
    }
    let names = (unit.name.as_str(), unit.description.as_str());
    paint_name(ui, p, left, cy, right, names, Weight::Regular);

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
    lines.push(scope_label.into());
    let folder = home_relative(Path::new(&unit.folder));
    lines.push(if unit.gone { format!("{folder} no longer exists") } else { format!("Refers to {folder}") });
    if let Some(agent) = agent {
        lines.push(format!("Click to open {}", agent.snapshot.display_title()));
    }
    resp.widget_info(|| {
        let role = if agent.is_some() { egui::Role::Button } else { egui::Role::Label };
        egui::WidgetInfo::labeled(role, ui.is_enabled(), &unit.name)
    });
    text_tooltip(resp, p, &lines.join("\n"), font);
    action
}

pub fn show_units(ui: &mut Ui, state: &AppState, p: &Palette, filter: &str) -> Option<Action> {
    let Some(units) = state.units.list() else {
        ui.add_space(80.0);
        let size = Vec2::new(ui.available_width(), 20.0);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        paint_spinner(ui.painter(), rect.center(), 8.0, p.foreground_muted, state.anim_time());
        ui.ctx().request_repaint();
        return None;
    };
    let query = filter.trim().to_lowercase();
    let groups = groups(state, units, &query);
    if groups.is_empty() {
        let (title, detail) = if query.is_empty() {
            if cfg!(target_os = "macos") {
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
            }
        } else {
            ("No matching items", "Try a name, a project or a part of its path.")
        };
        empty_state(ui, p, Icon::Settings, title, detail, None);
        return None;
    }
    let mut action = None;
    list_card(ui, p, |ui| {
        let end = groups.len() - 1;
        for (i, (label, units)) in groups.iter().enumerate() {
            if i > 0 {
                hairline(ui, p);
            }
            show_project(ui, state, p, label, units[0]);
            for (at, unit) in units.iter().enumerate() {
                let last = i == end && at + 1 == units.len();
                action = show_unit(ui, state, p, unit, last).or(action.take());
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
        let state = AppState::new(url, None, ThemeKind::HexuDark, text, None, config);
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
}
