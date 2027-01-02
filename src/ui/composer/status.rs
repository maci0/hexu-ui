use super::heartbeats::show_heartbeat_pill;
use super::{show_background_work, show_foreground_wait_pill};
use crate::config::AgentStepsLevel;
use crate::display::format_compact_count;
use crate::icons::Icon;
use crate::keybindings::ShortcutAction;
use crate::protocol::{BackgroundWorkItem, TodoItem};
use crate::state::AppState;
use crate::tabs_layout::{PaneContent, SplitAxis};
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::subagents::{Mark, draggable_pill, pill, pill_frame};
use crate::ui::timeline::show_todo_items;
use crate::ui::widgets::{
    CONTROL_HEIGHT, MenuRow, cached_no_wrap_galley, context_menu, menu_row, menu_separator,
    paint_icon, paint_truncated_text, row_galley_top, tooltip,
};
use crate::ui::{pull_request, tab_drag};
use egui::{Align, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;

/// Where the pills above the composer lead.
pub(super) enum PillAction {
    Budgets,
    Resources,
    Steps(AgentStepsLevel),
    Changes,
    Sortie,
    Cua,
    OpenCuaTab,
    SplitCua(SplitAxis),
    MoveCuaToPane(u64),
    ShowOnlyCua,
    CloseCuaPane(u64),
    ListBackgroundWork,
    StopBackgroundWork(BackgroundWorkItem),
    JumpToForegroundTool(u64),
    OpenForegroundProcesses,
    RefreshSchedules,
    PauseHeartbeat(String),
    ResumeHeartbeat(String),
    RunHeartbeatNow(String),
    DeleteHeartbeat(String),
    OpenSchedules(String),
}

/// The newest task list of an agent.
pub fn latest_todos<'a>(state: &'a AppState, agent_id: &str) -> Option<&'a [TodoItem]> {
    state.timelines.get(agent_id)?.latest_todos()
}

/// The lines added and removed in the selected workspace.
pub fn changed_lines(state: &AppState) -> (usize, usize) {
    let listed = || {
        // Panel retains files from last-shown workspace.
        let here = state.selected_directory() == Some(state.explorer.current_cwd.as_str());
        let files = if here { state.explorer.diff_files.as_slice() } else { &[] };
        let added = files.iter().map(|f| f.additions as usize).sum();
        (added, files.iter().map(|f| f.deletions as usize).sum())
    };
    state
        .selected_workspace_id
        .as_ref()
        .and_then(|id| state.workspaces.get(id)?.diff_stat)
        .map_or_else(listed, |d| (d.additions, d.deletions))
}

/// Where the pills go: rows below each other from the top of `area`.
pub(super) fn pill_rows(ui: &mut Ui, area: Rect) -> Ui {
    // A first row as tall as `area` would take in the pills below it.
    let row = Rect::from_min_size(area.min, Vec2::new(area.width(), ui_row(CONTROL_HEIGHT)));
    let layout = egui::Layout::left_to_right(Align::Center).with_main_wrap(true);
    let mut pills = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(layout));
    pills.spacing_mut().item_spacing = Vec2::splat(6.0);
    pills
}

/// The agent's tasks, how much of its work shows, the workspace's changed lines and its pull
/// request. The tasks and the changes are left to the overview card when that is on screen.
pub(super) fn show_status_pills(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    agent_id: &str,
    in_overview: bool,
) -> Option<PillAction> {
    let mut action = None;
    if let Some(name) = state.agents.get(agent_id)
        .and_then(|entry| entry.snapshot.metadata.get(crate::protocol::LAUNCH_PROFILE_KEY))
        .and_then(serde_json::Value::as_str)
    {
        let text = crate::display::single_line_summary(name, 28);
        let response = crate::ui::widgets::badge(ui, p, crate::ui::widgets::Tone::Neutral, &text);
        let tip = format!("Started with profile {name}");
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, false, &tip));
        tooltip(response, p, &tip, None);
    }
    if let Some(progress) = state
        .agents
        .get(agent_id)
        .and_then(|a| a.snapshot.progress())
        .filter(|progress| !in_overview && (progress.percent < 100 || progress.status.is_some()))
    {
        let label = match progress.status.as_deref() {
            Some(status) => {
                let compact: String = status.chars().take(28).collect();
                if status.chars().count() > 28 {
                    format!("{}% · {}…", progress.percent, compact.trim_end())
                } else {
                    format!("{}% · {compact}", progress.percent)
                }
            }
            None => format!("{}%", progress.percent),
        };
        let tip = match progress.status.as_deref() {
            Some(status) => format!("{status}: {}%", progress.percent),
            None => format!("Progress: {}%", progress.percent),
        };
        let (icon, icon_tint) = if progress.percent >= 100 {
            (Icon::CircleCheck, p.status_text(p.status_success, p.surface1))
        } else {
            (Icon::Gauge, p.foreground_muted)
        };
        let font = ui_font(Weight::Regular, 12.0);
        let galley = cached_no_wrap_galley(ui.painter(), &label, font.clone(), p.foreground_muted);
        let max_w = ui.available_width().max(40.0);
        let max_text_w = (max_w - 40.0).max(0.0);
        let size = Vec2::new(
            (20.0 + 14.0 + 6.0 + galley.size().x.min(max_text_w)).ceil(),
            ui_row(CONTROL_HEIGHT),
        );
        let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
        let radius = if p.win2k || p.macos9 || p.nextstep {
            CornerRadius::ZERO
        } else if p.winxp {
            CornerRadius::same(4)
        } else {
            CornerRadius::same((rect.height() * 0.5).round() as u8)
        };
        ui.painter().rect(
            rect,
            radius,
            p.surface1,
            Stroke::new(1.0, p.border_accent),
            StrokeKind::Inside,
        );
        let cy = rect.center().y;
        paint_icon(ui, icon, Pos2::new(rect.left() + 17.0, cy), 14.0, icon_tint);
        if galley.size().x <= max_text_w {
            ui.painter().galley(
                Pos2::new(rect.left() + 30.0, row_galley_top(ui.painter(), cy, &galley)),
                galley,
                p.foreground_muted,
            );
        } else if max_text_w > 0.0 {
            paint_truncated_text(
                ui.painter(),
                rect.left() + 30.0,
                cy,
                max_text_w,
                &label,
                font,
                p.foreground_muted,
            );
        }
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, false, &tip));
        tooltip(resp, p, &tip, None);
    }

    if let Some(items) = latest_todos(state, agent_id).filter(|items| !in_overview && items.iter().any(|item| !item.is_done())) {
        let label = format!("{}/{} tasks", items.iter().filter(|t| t.is_done()).count(), items.len());
        let popup_id = ui.make_persistent_id("composer_tasks");
        let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
        let resp = pill(ui, state, p, &[(Mark::Icon(Icon::ListChecks), label.clone())], open);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, &label));
        egui::Popup::menu(&resp)
            .id(popup_id)
            .gap(4.0)
            .align(egui::RectAlign::TOP_START)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                let max_w = (ui.ctx().viewport_rect().width() - 24.0).max(180.0);
                let max_h = (ui.ctx().viewport_rect().height() - 140.0).clamp(120.0, 320.0);
                ui.set_width(ui_row(320.0).min(max_w));
                ui.spacing_mut().item_spacing.y = 0.0;
                egui::ScrollArea::vertical()
                    .id_salt("composer_tasks_scroll")
                    .max_height(max_h)
                    .show(ui, |ui| {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(8, 3))
                        .show(ui, |ui| show_todo_items(ui, p, items, 14.0));
                });
            });
        if !open {
            let now = items.iter().find(|t| t.is_active());
            tooltip(resp, p, now.map_or("Tasks", |t| t.text.as_str()), None);
        }
    }

    // Before the long pill of a command, so that a narrow column needs two rows and not three.
    let changed = changed_lines(state);
    if changed != (0, 0) && !in_overview {
        let parts: Vec<_> = [('+', changed.0, p.diff_add_text), ('−', changed.1, p.diff_del_text)]
            .into_iter()
            .filter(|(_, count, _)| *count > 0)
            .map(|(sign, count, color)| {
                let text = format!("{sign}{}", format_compact_count(count));
                cached_no_wrap_galley(ui.painter(), &text, ui_font(Weight::Medium, 12.0), color)
            })
            .collect();
        let gap = 6.0;
        let width = parts.iter().map(|g| g.size().x + gap).sum::<f32>() - gap;
        let (rect, resp, _) = pill_frame(ui, p, width, false);
        let mut x = rect.left();
        for galley in parts {
            let at = Pos2::new(x, row_galley_top(ui.painter(), rect.center().y, &galley));
            x += galley.size().x + gap;
            ui.painter().galley(at, galley, p.foreground);
        }
        let name = "Changes in this workspace";
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
        let keys = state.config.keybindings.display_for(ShortcutAction::ToggleExplorer);
        if tooltip(resp, p, name, Some(&keys)).clicked() {
            action = Some(PillAction::Changes);
        }
    }

    if let Some(fg_action) = show_foreground_wait_pill(ui, state, p, agent_id) {
        action = Some(fg_action);
    }

    let background = state.agents.get(agent_id).map_or(0, |a| a.snapshot.background_tasks());
    if background > 0 {
        if let Some(bg_action) = show_background_work(ui, state, p, agent_id, background) {
            action = Some(bg_action);
        }
    }

    if let Some(heartbeat_action) = show_heartbeat_pill(ui, state, p, agent_id) {
        action = Some(heartbeat_action);
    }

    if let Some(current) = state.config.timeline_tasks.use_agent_steps() {
        let popup_id = ui.make_persistent_id("composer_steps");
        let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
        // In a narrow conversation the name would push the last pill to a line of its own.
        let label = if ui.max_rect().width() < 600.0 { "" } else { current.label() };
        let part = (Mark::Icon(Icon::Summary), label.to_owned());
        let resp = pill(ui, state, p, &[part], open);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, current.label()));
        egui::Popup::menu(&resp)
            .id(popup_id)
            .gap(4.0)
            .align(egui::RectAlign::TOP_START)
            .show(|ui| {
                let max_w = (ui.ctx().viewport_rect().width() - 24.0).max(120.0);
                ui.set_width(ui_row(140.0).min(max_w));
                ui.spacing_mut().item_spacing.y = 0.0;
                for choice in AgentStepsLevel::ALL {
                    let row = MenuRow {
                        label: choice.label(),
                        selected: current == choice,
                        ..Default::default()
                    };
                    if menu_row(ui, p, row).clicked() {
                        action = Some(PillAction::Steps(choice));
                    }
                }
            });
        if !open {
            tooltip(resp, p, &format!("Agent steps: {}", current.description()), None);
        }
    }

    let budgets = state.config.budgets;
    if budgets.enabled()
        && let Some(label) = state.agents.get(agent_id)
            .and_then(|agent| budgets.reached(&agent.snapshot).label())
    {
        let warn = p.status_text(p.status_warning, p.surface1);
        let resp = pill(ui, state, p, &[(Mark::Tinted(Icon::CircleAlert, warn), label.to_owned())], false);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        if tooltip(resp, p, "Open budget settings", None).clicked() {
            action = Some(PillAction::Budgets);
        }
    }
    if state.show_sortie_composer_pill() {
        let open = state.sortie_explorer_open();
        let running = state.sortie_running().filter(|n| *n > 0);
        let text = running.map_or_else(|| "Sortie".to_owned(), |n| format!("Sortie · {n} running"));
        let resp = pill(ui, state, p, &[(Mark::Icon(Icon::Server), text)], open);
        let label = running.map_or_else(
            || "Open Sortie sessions for this workspace".to_owned(),
            |n| format!("Open Sortie sessions for this workspace. {n} running at last refresh."),
        );
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, &label));
        if tooltip(resp, p, &label, None).clicked() {
            action = Some(PillAction::Sortie);
        }
    }
    if state.show_cua_composer_pill() {
        let cua_pane = state.cua_split_pane().filter(|_| state.is_split_visible());
        let open = state.cua_explorer_open() || cua_pane.is_some();
        let text = crate::ui::cua::cua_pane_title(state);
        let resp = draggable_pill(ui, state, p, &[(Mark::Icon(Icon::Monitor), text)], open);
        let label = "Computer Use. Drag or right-click it to split the view.";
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, label));
        if resp.is_pointer_button_down_on()
            && ui.input(|i| i.pointer.primary_pressed())
            && let Some(pos) =
                ui.input(|i| i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()))
        {
            let content = PaneContent::cua(state.selected_workspace_id.clone());
            tab_drag::begin_content_press(ui.ctx(), state, content, pos, pos - resp.rect.min);
        } else if resp.drag_started_by(egui::PointerButton::Primary)
            && !tab_drag::is_tracking(ui.ctx())
            && let Some(origin) = ui.input(|i| {
                i.pointer
                    .press_origin()
                    .or_else(|| i.pointer.interact_pos())
            })
        {
            let content = PaneContent::cua(state.selected_workspace_id.clone());
            tab_drag::begin_content_press(ui.ctx(), state, content, origin, origin - resp.rect.min);
        }
        context_menu(&resp, |ui| {
            let row = |ui: &mut Ui, icon: Icon, label: &str| {
                menu_row(
                    ui,
                    p,
                    MenuRow {
                        icon: Some(icon),
                        label,
                        ..Default::default()
                    },
                )
                .clicked()
            };
            if row(ui, Icon::ExternalLink, "Open in desktop tab") {
                action = Some(PillAction::OpenCuaTab);
            }
            if row(ui, Icon::Columns2, "Split right") {
                action = Some(PillAction::SplitCua(SplitAxis::Horizontal));
            }
            if row(ui, Icon::Rows2, "Split down") {
                action = Some(PillAction::SplitCua(SplitAxis::Vertical));
            }
            if let Some(pane_id) = crate::ui::split::replace_rows(ui, state, p, cua_pane) {
                action = Some(PillAction::MoveCuaToPane(pane_id));
            }
            if let Some(pane_id) = cua_pane {
                menu_separator(ui, p);
                if row(ui, Icon::SquareMinus, "Show only this pane") {
                    action = Some(PillAction::ShowOnlyCua);
                }
                if row(ui, Icon::X, "Close pane") {
                    action = Some(PillAction::CloseCuaPane(pane_id));
                }
            }
        });
        if tooltip(resp, p, label, None).clicked() && !tab_drag::is_active(ui.ctx()) {
            action = Some(PillAction::Cua);
        }
    }
    pull_request::show_pill(ui, state, p);
    action
}

pub(super) fn show_cpu_pill(ui: &mut Ui, state: &AppState, p: &Palette, agent_id: &str) -> Option<PillAction> {
    if let Some(cpu) = state.busy_agents.get(agent_id).filter(|cpu| **cpu >= 100.0)
        && state.sees_processes()
        && state.config.builtin_plugin_uis.use_resources()
    {
        let label = format!("{cpu:.0}% CPU");
        let resp = pill(ui, state, p, &[(Mark::Icon(Icon::Cpu), label)], false);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Inspect running processes"));
        if tooltip(resp, p, "Inspect running processes", None).clicked() {
            return Some(PillAction::Resources);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ExplorerTab;
    use egui::Sense;

    #[test]
    fn a_pill_after_a_wrapped_one_stands_beside_it() {
        let ctx = egui::Context::default();
        let mut rects = Vec::new();
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let area = Rect::from_min_size(Pos2::new(20.0, 100.0), Vec2::new(560.0, 400.0));
            let mut pills = pill_rows(ui, area);
            // The second one ends to the right of the first, in the row below.
            rects = [280.0, 348.0, 190.0, 34.0]
                .map(|width| pills.allocate_exact_size(Vec2::new(width, ui_row(CONTROL_HEIGHT)), Sense::hover()).0)
                .to_vec();
        });
        output.drop_without_applying_deltas();
        let below = rects[0].bottom() + 6.0;
        assert_eq!(rects[1].min, Pos2::new(20.0, below));
        assert_eq!(rects[2].min, Pos2::new(rects[1].right() + 6.0, below));
        assert_eq!(rects[3].min, Pos2::new(20.0, rects[1].bottom() + 6.0));
    }

    #[test]
    fn sortie_and_cua_pills_hide_when_idle_and_show_when_actively_used() {
        use crate::cua::{CuaStatus, EffectiveTarget, PrivateDesktopState};
        use crate::plugins::PluginListItem;
        use crate::state::ConnectionState;

        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.connection = ConnectionState::Connected(Default::default());
        state.config.experimental_aot_plugins = true;
        state.selected_workspace_id = Some("ws-1".into());
        state.selected_agent_id = Some("agent-0".into());
        state.show_right_explorer = false;
        state.focus_mode = false;
        state.explorer.active_tab = ExplorerTab::Files;
        state.plugins.push(PluginListItem {
            id: "sortie".into(),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
        state.plugins.push(PluginListItem {
            id: crate::cua::PLUGIN.into(),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });

        let render_pills = |state: &AppState| -> Vec<String> {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 200.0));
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                ui.horizontal(|ui| {
                    show_status_pills(ui, state, &state.palette, "agent-0", false);
                });
            });
            out.textures_delta.clear();
            out.shapes
                .into_iter()
                .filter_map(|item| match item.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect()
        };

        // Both plugins are installed and accessible in Explorer, but idle: both pills stay hidden.
        assert!(state.sortie_available());
        assert!(state.cua_available());
        assert!(!state.show_sortie_composer_pill());
        assert!(!state.show_cua_composer_pill());
        let idle_texts = render_pills(&state);
        assert!(!idle_texts.iter().any(|t| t.starts_with("Sortie")), "{idle_texts:?}");
        assert!(!idle_texts.iter().any(|t| t.starts_with("Computer Use")), "{idle_texts:?}");

        // Sortie with 0 running or running in another workspace stays hidden.
        state.set_sortie_running(Some(("ws-1".into(), 0)));
        assert!(!state.show_sortie_composer_pill());
        state.set_sortie_running(Some(("ws-other".into(), 3)));
        assert!(!state.show_sortie_composer_pill());

        // Sortie with running sessions in this workspace shows the pill.
        state.set_sortie_running(Some(("ws-1".into(), 2)));
        assert!(state.show_sortie_composer_pill());
        assert!(render_pills(&state).iter().any(|t| t == "Sortie · 2 running"));

        // Sortie with 0 running shows while its Explorer tab is open, and hides in focus mode.
        state.set_sortie_running(None);
        state.show_right_explorer = true;
        state.explorer.active_tab = ExplorerTab::Sortie;
        assert!(state.show_sortie_composer_pill());
        assert!(render_pills(&state).iter().any(|t| t == "Sortie"));
        state.focus_mode = true;
        assert!(!state.show_sortie_composer_pill());
        state.focus_mode = false;
        state.show_right_explorer = false;
        state.explorer.active_tab = ExplorerTab::Files;

        // Computer Use with idle/off status stays hidden even if local driver binary is available.
        let mut status = CuaStatus::default();
        status.workspace_id = Some("ws-1".into());
        status.agent_id = Some("agent-0".into());
        status.local.available = true;
        status.resolution.effective = EffectiveTarget::Off;
        status.private_desktop.state = PrivateDesktopState::Stopped;
        state.cua.status = Some(status.clone());
        assert!(!state.show_cua_composer_pill());
        assert!(!render_pills(&state).iter().any(|t| t.starts_with("Computer Use")));

        // Active status for a different workspace or agent stays hidden.
        let mut other_ws = status.clone();
        other_ws.workspace_id = Some("ws-other".into());
        other_ws.resolution.effective = EffectiveTarget::ThisComputer;
        state.cua.status = Some(other_ws);
        assert!(!state.show_cua_composer_pill());

        let mut other_agent = status.clone();
        other_agent.agent_id = Some("agent-other".into());
        other_agent.resolution.effective = EffectiveTarget::ThisComputer;
        state.cua.status = Some(other_agent);
        assert!(!state.show_cua_composer_pill());

        // Active via effective target (Local / Desktop), takeover pause, running driver/desktop,
        // pending call, open Explorer tab, or open split pane all show the pill.
        let mut local_active = status.clone();
        local_active.resolution.effective = EffectiveTarget::ThisComputer;
        state.cua.status = Some(local_active);
        assert!(state.show_cua_composer_pill());
        assert!(render_pills(&state).iter().any(|t| t == "Computer Use · Local"));

        let mut desktop_active = status.clone();
        desktop_active.resolution.effective = EffectiveTarget::PrivateDesktop;
        state.cua.status = Some(desktop_active);
        assert!(state.show_cua_composer_pill());
        assert!(render_pills(&state).iter().any(|t| t == "Computer Use · Desktop"));

        let mut paused = status.clone();
        paused.takeover.paused = true;
        state.cua.status = Some(paused);
        assert!(state.show_cua_composer_pill());
        assert!(render_pills(&state).iter().any(|t| t == "Computer Use · Paused"));

        let mut local_running = status.clone();
        local_running.local.running = true;
        state.cua.status = Some(local_running);
        assert!(state.show_cua_composer_pill());
        assert!(render_pills(&state).iter().any(|t| t == "Computer Use"));

        let mut desktop_running = status.clone();
        desktop_running.private_desktop.state = PrivateDesktopState::Running;
        state.cua.status = Some(desktop_running);
        assert!(state.show_cua_composer_pill());

        state.cua.status = Some(status.clone());
        state.cua.pending_call = Some(1);
        assert!(state.show_cua_composer_pill());
        state.cua.pending_call = None;

        // Idle Computer Use shows while its Explorer tab is open (unless in focus mode).
        state.show_right_explorer = true;
        state.explorer.active_tab = ExplorerTab::Cua;
        assert!(state.show_cua_composer_pill());
        assert!(render_pills(&state).iter().any(|t| t == "Computer Use"));
        state.focus_mode = true;
        assert!(!state.show_cua_composer_pill());
        state.focus_mode = false;
        state.show_right_explorer = false;
        state.explorer.active_tab = ExplorerTab::Files;
        assert!(!state.show_cua_composer_pill());

        // Idle Computer Use shows while its split pane is open.
        state.open_content_in_split(PaneContent::cua(Some("ws-1".into())), SplitAxis::Horizontal);
        assert!(state.show_cua_composer_pill());
        assert!(render_pills(&state).iter().any(|t| t == "Computer Use"));
    }
}
