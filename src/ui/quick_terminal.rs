//! A console over the page, which slides down from its upper edge and back up like the one of Quake.

use crate::motion;
use crate::protocol::{QUICK_TERMINAL_NAME, QuickTerminalTarget, TerminalInfo};
use crate::state::{AppState, ConnectionState, TerminalDock};
use std::collections::{HashMap, HashSet};

/// How long it takes all the way down or up, in seconds. Moves at one linear speed like classic
/// Quake (`scr_conspeed 300`).
const SLIDE_TIME: f64 = 0.55;
/// How much of the page it covers.
#[cfg(hexu_ui_ghostty)]
const HEIGHT: f32 = 0.55;
/// How much it hides of the page behind it.
#[cfg(hexu_ui_ghostty)]
const OPACITY: f32 = 0.96;
const ID_PREFIX: &str = "hexu-ui-quick-";

impl QuickTerminalTarget {
    pub fn new(workspace: &str) -> Self {
        // Stable FNV-1a ID so the daemon can find the same shell after a UI restart.
        let hash = workspace
            .bytes()
            .fold(0xcbf29ce484222325_u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
            });
        Self {
            workspace: workspace.to_owned(),
            id: format!("{ID_PREFIX}{hash:016x}"),
        }
    }

    pub fn allows_tab(&self, id: &str) -> bool {
        !id.starts_with(ID_PREFIX) || id == self.id
    }
}

pub fn layer_id() -> egui::LayerId {
    egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("quick_terminal"))
}

#[derive(Default)]
pub struct QuickTerminal {
    pub dock: TerminalDock,
    open: Option<QuickTerminalTarget>,
    /// The share of it that was in view when it last turned, and when that was in the time of motion.
    turned: (f32, f64),
    /// The page that it was last over.
    #[cfg(hexu_ui_ghostty)]
    page: Option<egui::Rect>,
    pending: HashSet<String>,
    /// Daemon-assigned Quick Terminal IDs per workspace/folder for daemons without `terminalCreateWithId`.
    known_ids: HashMap<String, String>,
    error: Option<String>,
    previous_focus: Option<egui::Id>,
}

impl QuickTerminal {
    pub fn open_id(&self) -> Option<&str> {
        self.open.as_ref().map(|target| target.id.as_str())
    }

    /// The share of it that is in view.
    fn part(&self) -> f32 {
        let goal = if self.open.is_some() { 1.0 } else { 0.0 };
        if !motion::is_on() {
            return goal;
        }
        let (from, since) = self.turned;
        let way = ((motion::now() - since + motion::LEAD) / SLIDE_TIME) as f32;
        (from + way * (goal * 2.0 - 1.0)).clamp(0.0, 1.0)
    }

    /// Whether some of it is in view. It still is for a while after it was closed.
    pub fn is_visible(&self) -> bool {
        self.open.is_some() || self.part() > 0.0
    }

    /// Whether this terminal shows here and not in a tab.
    pub fn owns(&self, terminal: &TerminalInfo) -> bool {
        terminal.id.starts_with(ID_PREFIX)
            || terminal.name == QUICK_TERMINAL_NAME
            || self.known_ids.values().any(|id| *id == terminal.id)
    }

    fn show(&mut self, target: QuickTerminalTarget) {
        self.turned = (self.part(), motion::now());
        self.open = Some(target);
        // It takes the focus again even if it has not gone away yet.
        self.dock.focus = None;
    }

    pub fn hide(&mut self) {
        if self.open.is_some() {
            self.turned = (self.part(), motion::now());
        }
        self.open = None;
        self.error = None;
        self.previous_focus = None;
        if self.dock.ime_preedit.take().is_some() {
            self.dock.interrupt_ime_once = true;
        }
        self.dock.find.close();
    }

    /// Hides it at once, since the page that it was over is gone.
    pub fn leave(&mut self) {
        self.hide();
        self.turned = (0.0, 0.0);
    }

    pub fn disconnect(&mut self) {
        self.leave();
        self.dock.observing = None;
        self.dock.ready = false;
        self.dock.ime_preedit = None;
        self.dock.link_hover.clear_hover();
        self.dock.reconnecting = false;
        self.dock.pending_input.clear();
        self.pending.clear();
        self.known_ids.clear();
    }

    pub fn closed(&mut self, id: &str) {
        self.known_ids.retain(|_, known| known != id);
        // The next one may have the same ID.
        if self.dock.shown.take_if(|shown| shown == id).is_some() {
            self.dock.stream_cursor = None;
            self.dock.pending_input.clear();
            self.dock.reconnecting = false;
        }
        if self.open_id() == Some(id) {
            self.hide();
        }
    }

    pub fn created(&mut self, target: &QuickTerminalTarget, result: &Result<TerminalInfo, String>) {
        self.pending.remove(&target.workspace);
        if let Ok(terminal) = result {
            self.known_ids
                .insert(target.workspace.clone(), terminal.id.clone());
            if let Some(open) = &mut self.open
                && open.workspace == target.workspace
            {
                if open.id.is_empty() {
                    open.id = terminal.id.clone();
                }
                self.error = None;
            }
        } else if let Err(error) = result
            && self.open.as_ref().is_some_and(|open| open.workspace == target.workspace)
        {
            self.error = (error != "terminal_id_in_use").then(|| error.clone());
        }
    }
}

fn current_scope(state: &AppState) -> Option<(String, String)> {
    let cwd = state
        .terminal_tabs
        .cwd
        .clone()
        .or_else(|| state.selected_directory().map(str::to_owned))?;
    let scope = state
        .selected_workspace_id
        .clone()
        .unwrap_or_else(|| cwd.clone());
    Some((scope, cwd))
}

fn is_backtick_key(key: egui::Key, physical_key: Option<egui::Key>) -> bool {
    key == egui::Key::Backtick || physical_key == Some(egui::Key::Backtick)
}

/// Whether there is a shell to show here.
pub fn is_usable(state: &AppState) -> bool {
    cfg!(hexu_ui_ghostty)
        && matches!(state.connection, ConnectionState::Connected(_))
        && state.config.builtin_plugin_uis.uses_builtin_for("quick-terminal")
        && current_scope(state).is_some()
}

pub fn handle_shortcut(ctx: &egui::Context, state: &mut AppState) {
    let usable = is_usable(state);
    let scope_cwd = current_scope(state);
    if !usable
        || state
            .quick_terminal
            .open
            .as_ref()
            .is_some_and(|target| scope_cwd.as_ref().map(|(s, _)| s) != Some(&target.workspace))
    {
        state.quick_terminal.hide();
    }
    if !usable
        || state.keybinding_recorder.is_some()
        || state.command_center.open
        || state.add_project.open
        || state.switcher.is_some()
        || state.account_dialog.is_some()
        || state.yolo_confirm_open
        || state.detach_confirm_agent.is_some()
        || state.goal_clear_confirm.is_some()
        || !state.drop_workspace_confirm.is_empty()
        || state.is_asking()
        || state.daemon_control.has_modal()
        || state.manager.resources.confirming()
        || state.lan.confirm_remove_host.is_some()
        || crate::ui::bug_reports::is_question_open(state)
        || crate::ui::browser::is_dialog_open(state)
        || crate::media::is_lightbox_open(ctx)
        || crate::mermaid::is_fullscreen_open(ctx)
        || crate::markdown::is_file_preview_open(ctx)
        || crate::plugin_aot::is_dialog_open(ctx)
        || crate::ui::stroll::is_open(ctx)
        || egui::Popup::is_any_open(ctx)
    {
        return;
    }
    let custom_binding = state
        .config
        .keybindings
        .is_overridden(crate::keybindings::ShortcutAction::QuickTerminal);
    let is_open = state.quick_terminal.open.is_some();
    // Do not hijack backtick while an IME composition is active in the Quick Terminal.
    if is_open && state.quick_terminal.dock.ime_preedit.is_some() {
        return;
    }
    // A text field and the shell of a terminal tab keep plain backtick/tilde.
    let typing = ctx.text_edit_focused()
        || (!is_open && state.terminal_has_focus(ctx));
    let pressed = ctx.input_mut(|input| {
        let mut pressed = false;
        let old = std::mem::take(&mut input.events);
        input.events.reserve(old.len());
        let mut i = 0;
        while i < old.len() {
            match &old[i] {
                egui::Event::Key {
                    key,
                    physical_key,
                    pressed: true,
                    repeat,
                    modifiers,
                } if is_backtick_key(*key, *physical_key) => {
                    let chord = !custom_binding
                        && (modifiers.command_only()
                            || (modifiers.command && modifiers.shift && !modifiers.alt));
                    // Plain ` toggles open/closed; Shift+` (~) opens when closed while staying
                    // available for paths like `cd ~` inside an open Quick Terminal.
                    let plain = !typing
                        && (modifiers.is_none() || (!is_open && modifiers.shift_only()));
                    if chord || plain {
                        pressed |= !repeat;
                        // Drop the paired Event::Text emitted immediately after this key press.
                        if matches!(old.get(i + 1), Some(egui::Event::Text(_))) {
                            i += 2;
                        } else {
                            i += 1;
                        }
                        continue;
                    }
                }
                egui::Event::Text(text)
                    if !typing && (text == "`" || (!is_open && text == "~")) =>
                {
                    pressed = true;
                    i += 1;
                    continue;
                }
                _ => {}
            }
            input.events.push(old[i].clone());
            i += 1;
        }
        pressed
    });
    if pressed {
        toggle(ctx, state);
    }
}

/// Shows the shell of the workspace, or puts it away and the keys back where they went before.
pub fn toggle(ctx: &egui::Context, state: &mut AppState) {
    let Some((scope, cwd)) = current_scope(state) else {
        return;
    };
    if state.quick_terminal.open.is_some() {
        let focus = state.quick_terminal.previous_focus;
        let find_input = state.quick_terminal.dock.find.input_id;
        state.quick_terminal.hide();
        ctx.memory_mut(|memory| {
            if let Some(id) = state.quick_terminal.dock.focus {
                memory.surrender_focus(id);
            }
            if let Some(id) = find_input {
                memory.surrender_focus(id);
            }
            if let Some(id) = focus {
                memory.request_focus(id);
            }
        });
        return;
    }

    let target = if state.features().terminal_create_with_id {
        QuickTerminalTarget::new(&scope)
    } else {
        let existing_id = state
            .quick_terminal
            .known_ids
            .get(&scope)
            .filter(|id| state.terminal_tabs.entries.iter().any(|t| &t.id == *id))
            .cloned()
            .or_else(|| {
                state
                    .terminal_tabs
                    .entries
                    .iter()
                    .find(|t| t.name == QUICK_TERMINAL_NAME)
                    .map(|t| t.id.clone())
            })
            .unwrap_or_default();
        QuickTerminalTarget {
            workspace: scope.clone(),
            id: existing_id,
        }
    };
    state.quick_terminal.previous_focus = ctx.memory(|memory| memory.focused());
    state.quick_terminal.show(target.clone());
    let exists = !target.id.is_empty()
        && state
            .terminal_tabs
            .entries
            .iter()
            .any(|terminal| terminal.id == target.id);
    if !exists && state.quick_terminal.pending.insert(target.workspace.clone()) {
        request_create(ctx, state, cwd, target);
    }
}

fn request_create(
    ctx: &egui::Context,
    state: &mut AppState,
    cwd: String,
    target: QuickTerminalTarget,
) {
    let colors = crate::protocol::TerminalColors::from(&state.terminal_palette());
    // The shell starts in its final size: one that is resized under its first prompt draws it twice.
    let (rows, cols) = first_size(ctx, state).unwrap_or((24, 80));
    let workspace = state
        .selected_workspace_id
        .clone()
        .filter(|id| state.workspaces.contains_key(id));
    state.send_cmd(crate::client::UiCommand::CreateTerminal {
        cwd,
        workspace,
        rows,
        cols,
        colors,
        quick: Some(target),
        install: None,
    });
}

/// Where it is on `page` once it is all the way down. Its lower edge is on a pixel, like the text.
#[cfg(hexu_ui_ghostty)]
fn place(ctx: &egui::Context, page: egui::Rect) -> egui::Rect {
    use egui::emath::GuiRounding as _;
    let bottom = (page.top() + page.height() * HEIGHT).round_to_pixels(ctx.pixels_per_point());
    egui::Rect::from_x_y_ranges(page.x_range(), page.top()..=bottom)
}

#[cfg(hexu_ui_ghostty)]
fn first_size(ctx: &egui::Context, state: &AppState) -> Option<(u16, u16)> {
    let metrics = super::terminal::CodeMetrics::new(ctx, state.config.terminal_font_size);
    Some(metrics.size_in(super::terminal::cell_area(ctx, place(ctx, state.quick_terminal.page?))))
}

#[cfg(not(hexu_ui_ghostty))]
fn first_size(_: &egui::Context, _: &AppState) -> Option<(u16, u16)> {
    None
}

/// Paints it over `page`, as far as that is `shown` while the panels beside it move.
#[cfg(hexu_ui_ghostty)]
pub fn show(ctx: &egui::Context, state: &mut AppState, page: egui::Rect, shown: egui::Rect) {
    use super::terminal::{self, CodeMetrics, Look};

    state.quick_terminal.page = Some(page);
    let part = state.quick_terminal.part();
    let down = place(ctx, page);
    if part == 0.0 || down.width() < 20.0 || down.height() < 20.0 {
        return;
    }
    let target = state.quick_terminal.open.clone();
    if part < 1.0 {
        motion::keep_moving();
    }
    // By whole pixels, else each glyph is rounded on its own and the text shakes.
    let scale = ctx.pixels_per_point();
    let up = ((1.0 - part) * down.height() * scale).round() / scale;
    let pane = down.translate(egui::vec2(0.0, -up));
    let view = pane.intersect(shown);
    let p = state.palette;
    let radius = if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        4
    } else {
        super::CARD_RADIUS as u8
    };
    let term = state.terminal_palette();
    let look = Look {
        terminal: term,
        opacity: if p.classic_controls() || p.high_contrast || p.eink {
            1.0
        } else {
            OPACITY
        },
        corners: egui::CornerRadius { nw: radius, ne: radius, sw: 0, se: 0 },
    };
    let layer = layer_id();
    let mut retry_target: Option<QuickTerminalTarget> = None;
    egui::Area::new(layer.id)
        .order(layer.order)
        .fixed_pos(view.min)
        .constrain(false)
        .fade_in(false)
        .show(ctx, |ui| {
            ui.allocate_rect(view, egui::Sense::click());
            if !p.win2k {
                let shadow = p.shadow(ui.visuals().popup_shadow);
                if shadow != egui::Shadow::NONE {
                    let below = egui::Rect::from_x_y_ranges(view.x_range(), view.bottom()..=shown.bottom());
                    ui.painter().with_clip_rect(below).add(shadow.as_shape(view, 0.0));
                }
            }

            let mut ui = ui.new_child(egui::UiBuilder::new().id_salt("console").max_rect(pane));
            ui.set_clip_rect(view);
            let exists = |id: &str| state.terminal_tabs.entries.iter().any(|terminal| terminal.id == id);
            match target {
                Some(target) if exists(&target.id) => {
                    terminal::show_session(&mut ui, state, true, target.id, look);
                }
                Some(target) => {
                    look.fill(ui.painter(), pane, term.background);
                    // At the place of the prompt, which slides in last.
                    let area = terminal::cell_area(ctx, pane);
                    let font = CodeMetrics::new(ctx, state.config.terminal_font_size).font;
                    match state.quick_terminal.error.clone() {
                        Some(error) => {
                            use egui::emath::GuiRounding as _;
                            let color = p.status_text(p.status_danger, term.background);
                            let icon_size = crate::theme::icon_px(14.0);
                            let text_x = area.left() + icon_size + 6.0;
                            let wrap_w = (area.right() - text_x).max(40.0);
                            let galley = ui.painter().layout(error.clone(), font, color, wrap_w);
                            let text_h = galley.size().y;
                            let first_line_h = galley
                                .rows
                                .first()
                                .map_or(text_h, |row| row.height());
                            let icon_center = egui::Pos2::new(
                                area.left() + icon_size * 0.5,
                                area.top() + first_line_h * 0.5,
                            )
                            .round_to_pixels(scale);
                            crate::ui::widgets::paint_icon(
                                &ui,
                                crate::icons::Icon::CircleAlert,
                                icon_center,
                                icon_size,
                                color,
                            );
                            let text_pos = egui::Pos2::new(text_x, area.top()).round_to_pixels(scale);
                            let status_rect = egui::Rect::from_min_size(
                                area.min,
                                egui::Vec2::new(area.width(), text_h.max(icon_size)),
                            );
                            let status_resp = ui.interact(
                                status_rect,
                                ui.scope_id().with("quick_terminal_error"),
                                egui::Sense::hover(),
                            );
                            status_resp.widget_info(move || {
                                egui::WidgetInfo::labeled(egui::Role::Label, true, error.clone())
                            });
                            ui.painter().galley(text_pos, galley, color);
                            let btn_top = (area.top() + text_h + 10.0).min(area.bottom());
                            let btn_h = crate::theme::ui_row(crate::ui::widgets::CONTROL_HEIGHT);
                            if btn_top + btn_h <= area.bottom() {
                                let btn_rect = egui::Rect::from_min_max(
                                    egui::Pos2::new(area.left(), btn_top),
                                    area.max,
                                );
                                let mut btn_ui = ui.new_child(
                                    egui::UiBuilder::new().id_salt("quick_retry").max_rect(btn_rect),
                                );
                                let retry = crate::ui::widgets::TextButton::new(
                                    crate::ui::widgets::ButtonKind::Secondary,
                                    "Retry",
                                )
                                .icon(crate::icons::Icon::RefreshCw)
                                .show(&mut btn_ui, &p);
                                if retry.clicked() {
                                    retry_target = Some(target);
                                }
                            }
                        }
                        None => {
                            use egui::emath::GuiRounding as _;
                            let color = term.muted_foreground();
                            let galley = ui.painter().layout(
                                "Starting a shell".to_owned(),
                                font,
                                color,
                                (area.width() - 20.0).max(40.0),
                            );
                            let first_line_h = galley
                                .rows
                                .first()
                                .map_or(galley.size().y, |row| row.height());
                            let center = egui::Pos2::new(
                                area.left() + 6.0,
                                area.top() + first_line_h * 0.5,
                            )
                            .round_to_pixels(scale);
                            crate::ui::widgets::paint_spinner(
                                ui.painter(),
                                center,
                                5.0,
                                color,
                                state.anim_time(),
                            );
                            if motion::effect(motion::Effect::StatusMotion) {
                                ui.ctx().request_repaint();
                            }
                            let text_pos = egui::Pos2::new(area.left() + 18.0, area.top())
                                .round_to_pixels(scale);
                            let status_rect = egui::Rect::from_min_size(
                                area.min,
                                egui::Vec2::new(area.width(), galley.size().y.max(14.0)),
                            );
                            let status_resp = ui.interact(
                                status_rect,
                                ui.scope_id().with("quick_terminal_starting"),
                                egui::Sense::hover(),
                            );
                            status_resp.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::Role::Label,
                                    true,
                                    "Starting a shell",
                                )
                            });
                            ui.painter().galley(text_pos, galley, color);
                        }
                    }
                }
                None => {
                    if state.quick_terminal.dock.ime_preedit.take().is_some() {
                        state.quick_terminal.dock.interrupt_ime_once = true;
                    }
                    terminal::show_leaving(&ui, state, pane, look);
                }
            }
            if p.win2k {
                crate::win2k::paint_bevel(ui.painter(), view, egui::Color32::TRANSPARENT, crate::win2k::Edge::Window);
            } else if p.winxp {
                let edge = egui::Stroke::new(1.0, crate::winxp::BORDER);
                ui.painter().hline(view.x_range(), view.bottom() - 0.5, edge);
            } else if p.macos9 || p.nextstep {
                let edge = egui::Stroke::new(1.0, p.border_accent);
                ui.painter().hline(view.x_range(), view.bottom() - 0.5, edge);
            } else if p.high_contrast {
                let edge = egui::Stroke::new(2.0, p.border_focus);
                ui.painter().hline(view.x_range(), view.bottom() - 1.0, edge);
            } else {
                if let Some(g) = p.glass {
                    let rim = egui::Stroke::new(1.0, g.rim_bottom);
                    ui.painter().hline(view.x_range(), view.bottom() - 1.5, rim);
                }
                let edge = egui::Stroke::new(1.0, p.border_focus);
                ui.painter().hline(view.x_range(), view.bottom() - 0.5, edge);
            }
        });
    if let Some(target) = retry_target
        && let Some((_, cwd)) = current_scope(state)
    {
        state.quick_terminal.error = None;
        if state.quick_terminal.pending.insert(target.workspace.clone()) {
            request_create(ctx, state, cwd, target);
        }
    }
}

#[cfg(not(hexu_ui_ghostty))]
pub fn show(_: &egui::Context, _: &mut AppState, _: egui::Rect, _: egui::Rect) {}

#[cfg(all(test, hexu_ui_ghostty))]
mod tests {
    use super::*;
    use crate::client::{DaemonClientHandle, DaemonEvent, UiCommand};
    use crate::protocol::{ServerFeatures, ServerInfo, TerminalFrame};
    use crate::state::{ActiveView, ConnectionState, TerminalTabs};
    use crate::theme::{Palette, ThemeKind};

    /// A window on a daemon that runs the shell of the console and one with a tab.
    struct Window {
        ctx: egui::Context,
        state: AppState,
        commands: tokio::sync::mpsc::UnboundedReceiver<UiCommand>,
        now: f64,
    }

    impl Window {
        fn new() -> Self {
            let (ctx, mut state) = super::super::tests::test_ctx_and_state();
            let (cmd_tx, commands) = tokio::sync::mpsc::unbounded_channel();
            let (_, event_rx) = crossbeam_channel::unbounded();
            state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
            let features = ServerFeatures { terminal_create_with_id: true, ..Default::default() };
            state.connection = ConnectionState::Connected(ServerInfo { features, ..Default::default() });
            let mut window = Self { ctx, state, commands, now: 1.0 };
            window.frame(Vec::new());
            let scope = current_scope(&window.state).expect("a folder").0;
            let quick = QuickTerminalTarget::new(&scope).id;
            window.state.terminal_tabs.entries = [quick, "tab".into()]
                .map(|id| TerminalInfo { name: id.clone(), id, ..Default::default() })
                .into();
            window.state.terminal_tabs.selected = Some("tab".into());
            window
        }

        /// Paints a frame. Returns the part of the console in view and its fill.
        fn frame(&mut self, events: Vec<egui::Event>) -> Option<(egui::Rect, egui::Color32)> {
            self.now += 1.0 / 60.0;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 820.0))),
                time: Some(self.now),
                events,
                ..Default::default()
            };
            let mut out = self.ctx.run_ui(input, |ui| super::super::render_app(ui, &mut self.state));
            out.textures_delta.clear();
            let radius = super::super::CARD_RADIUS as u8;
            out.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Rect(r) if (r.corner_radius.nw, r.corner_radius.sw) == (radius, 0) => {
                    assert_eq!(shape.transform_after_tessellation, egui::emath::TSTransform::IDENTITY);
                    Some((r.rect, r.fill))
                }
                _ => None,
            })
        }

        fn toggle(&mut self) -> Option<(egui::Rect, egui::Color32)> {
            let key = |pressed| egui::Event::Key {
                key: egui::Key::Backtick,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            };
            // A key that is still down only repeats.
            self.frame(vec![key(false), key(true)])
        }

        fn rest(&mut self) {
            for _ in 0..45 {
                self.frame(Vec::new());
            }
        }

        fn text(&mut self) -> String {
            let grid = self.state.quick_terminal.dock.grid.as_mut().expect("a screen");
            grid.render().cells.into_iter().map(|cell| cell.text).collect()
        }

        fn receive(&mut self, frames: impl IntoIterator<Item = TerminalFrame>) {
            let (events, event_rx) = crossbeam_channel::unbounded();
            let generation = self.state.quick_terminal.dock.generation;
            for frame in frames {
                events.send(DaemonEvent::TerminalFrame { generation, frame }).unwrap();
            }
            self.state.client.as_mut().expect("a client").event_rx = event_rx;
            self.state.drain_daemon_events(&self.ctx);
        }
    }

    #[test]
    fn it_slides_down_and_up_at_one_speed() {
        let mut window = Window::new();
        window.state.palette = Palette::for_theme(ThemeKind::Light);
        let first = window.toggle();
        let down: Vec<_> = first.into_iter().chain((0..45).filter_map(|_| window.frame(Vec::new()))).collect();
        let (all, fill) = *down.last().expect("it is open");
        assert!(fill.a() < 255 && fill.r() < 60, "{fill:?} stands out from a white page, which shows through");
        let heights: Vec<f32> = down.iter().map(|(rect, _)| rect.height()).collect();
        let moving = heights.iter().filter(|height| **height < all.height()).count();
        assert!((31..=35).contains(&moving), "{heights:?}");
        let step = all.height() / (SLIDE_TIME * 60.0) as f32;
        for pair in heights[..moving].windows(2) {
            assert!((pair[1] - pair[0] - step).abs() <= 1.0, "{heights:?}");
            assert_eq!(pair[1], pair[1].round());
        }

        let first = window.toggle().expect("it is on its way up").0;
        assert!((all.height() - first.height() - step).abs() <= 1.0);
        let next = window.frame(Vec::new()).expect("it is on its way up").0;
        assert!((first.height() - next.height() - step).abs() <= 1.0);
        // Turned on its way, it goes on from where it is.
        let back = window.toggle().expect("it is on its way down").0;
        assert!((back.height() - next.height()).abs() <= 2.0 * step + 1.0);
        window.toggle();
        window.rest();
        assert_eq!(window.frame(Vec::new()), None);
        assert!(!window.state.quick_terminal.is_visible());

        window.state.config.animate_interface = false;
        assert_eq!(window.toggle().map(|(rect, _)| rect), Some(all));
        assert_eq!(window.toggle(), None);
    }

    #[test]
    fn it_covers_the_page_in_the_windows_2000_theme() {
        let mut window = Window::new();
        window.state.palette = Palette::for_theme(ThemeKind::Windows2000);
        let place = |window: &Window| window.ctx.memory(|m| m.layer_id_at(egui::pos2(700.0, 200.0)));
        window.rest();
        assert_ne!(place(&window), Some(layer_id()));
        window.toggle();
        window.rest();
        assert_eq!(place(&window), Some(layer_id()));
        window.toggle();
        window.rest();
        assert_ne!(place(&window), Some(layer_id()));
    }

    #[test]
    fn the_tabs_and_the_terminal_page_stay_as_they_are_under_it() {
        let mut window = Window::new();
        window.state.active_view = ActiveView::Terminal;
        window.rest();
        let tabs = |state: &AppState| state.tab_terminals().map(|t| t.id.clone()).collect::<Vec<_>>();
        let page = window.state.terminal_dock.generation;
        assert_eq!(window.state.terminal_dock.observing.as_deref(), Some("tab"));
        assert_eq!(tabs(&window.state), ["tab"]);
        for _ in 0..2 {
            window.toggle();
            window.rest();
            assert_eq!(tabs(&window.state), ["tab"]);
            assert_eq!(window.state.terminal_tabs.selected.as_deref(), Some("tab"));
            assert_eq!(window.state.terminal_dock.generation, page);
        }
        // Without the console its shell can still be reached.
        window.state.config.builtin_plugin_uis.quick_terminal = false;
        assert_eq!(tabs(&window.state).len(), 2);
    }

    #[test]
    fn it_comes_back_with_what_it_showed() {
        let mut window = Window::new();
        window.toggle();
        window.receive([
            TerminalFrame::ReplayBegin {
                rows: 5,
                cols: 20,
                stream_epoch: None,
                stream_offset: None,
                preamble_bytes: 0,
            },
            TerminalFrame::ReplayData(b"hello".to_vec()),
            TerminalFrame::ReplayEnd,
        ]);
        assert_eq!(window.text(), "hello");
        window.rest();
        window.toggle();
        window.rest();
        assert_eq!(window.state.quick_terminal.dock.observing, None, "a hidden shell sends nothing");

        window.toggle();
        assert!(window.state.quick_terminal.dock.observing.is_some());
        assert!(window.state.terminal_has_focus(&window.ctx));
        assert_eq!(window.text(), "hello");
        window.receive([TerminalFrame::ReplayBegin {
            rows: 5,
            cols: 20,
            stream_epoch: None,
            stream_offset: None,
            preamble_bytes: 0,
        }]);
        assert_eq!(window.text(), "hello", "until all of the new screen is here");
        window.receive([TerminalFrame::ReplayData(b"hello you".to_vec()), TerminalFrame::ReplayEnd]);
        assert_eq!(window.text(), "hello you");

        // A new shell has the ID of the one that ended.
        let id = window.state.quick_terminal.open_id().expect("it is open").to_owned();
        let (events, event_rx) = crossbeam_channel::unbounded();
        window.state.client.as_mut().expect("a client").event_rx = event_rx;
        events.send(DaemonEvent::TerminalClosed { terminal_id: id.clone(), success: true }).unwrap();
        window.state.drain_daemon_events(&window.ctx);
        window.rest();
        window.state.observe_terminal(true, Some(id), 5, 20);
        assert_eq!(window.text(), "");
    }

    #[test]
    fn its_shell_starts_in_the_size_of_the_console() {
        let mut window = Window::new();
        window.state.terminal_tabs.entries.clear();
        window.toggle();
        let mut created = None;
        while let Ok(command) = window.commands.try_recv() {
            if let UiCommand::CreateTerminal { rows, cols, .. } = command {
                created = Some((rows, cols));
            }
        }
        window.state.terminal_tabs.entries = vec![TerminalInfo {
            id: window.state.quick_terminal.open_id().expect("it is open").into(),
            ..Default::default()
        }];
        window.frame(Vec::new());
        assert!(created.is_some_and(|(_, cols)| cols > 100));
        assert_eq!(window.state.quick_terminal.dock.size, created);
    }

    #[test]
    fn quick_terminal_docks_and_reopens_the_same_workspace_shell() {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        let (cmd_tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
        let (events, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
        state.connection = ConnectionState::Connected(ServerInfo {
            features: ServerFeatures {
                terminal_create_with_id: true,
                ..Default::default()
            },
            ..Default::default()
        });
        let select = |state: &mut AppState, workspace: &str| {
            state.selected_workspace_id = Some(workspace.into());
            state.terminal_tabs = TerminalTabs {
                workspace: Some(workspace.into()),
                cwd: Some("/tmp/repo".into()),
                ..Default::default()
            };
        };
        let press = |state: &mut AppState| {
            let raw = egui::RawInput {
                events: vec![
                    egui::Event::Key {
                        key: egui::Key::Backtick,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                    egui::Event::Text("`".into()),
                ],
                ..Default::default()
            };
            ctx.run_pass(raw, |ctx| {
                handle_shortcut(ctx, state);
                assert!(ctx.input(|input| input.events.is_empty()));
            })
            .textures_delta
            .clear();
            ctx.run_pass(
                egui::RawInput {
                    events: vec![egui::Event::Key {
                        key: egui::Key::Backtick,
                        physical_key: None,
                        pressed: false,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    ..Default::default()
                },
                |_| {},
            )
            .textures_delta
            .clear();
        };
        select(&mut state, "first");
        press(&mut state);
        let UiCommand::CreateTerminal {
            cwd,
            quick: Some(target),
            ..
        } = commands.try_recv().unwrap()
        else {
            panic!("expected a Quick Terminal creation request");
        };
        assert_eq!(cwd, "/tmp/repo");
        assert_eq!(target.workspace, "first");

        // Dock while the daemon is still starting the PTY.
        press(&mut state);
        assert_eq!(state.quick_terminal.open_id(), None);
        events
            .send(DaemonEvent::TerminalCreated {
                cwd,
                quick: Some(target.clone()),
                installer: None,
                result: Ok(TerminalInfo {
                    id: target.id.clone(),
                    ..Default::default()
                }),
            })
            .unwrap();
        state.drain_daemon_events(&ctx);
        assert_eq!(state.terminal_tabs.entries[0].id, target.id);
        press(&mut state);
        assert_eq!(state.quick_terminal.open_id(), Some(target.id.as_str()));
        assert!(commands.try_recv().is_err());

        select(&mut state, "second");
        press(&mut state);
        let UiCommand::CreateTerminal {
            quick: Some(second),
            ..
        } = commands.try_recv().unwrap()
        else {
            panic!("expected a separate workspace terminal");
        };
        assert_eq!(second.workspace, "second");
        assert_ne!(second.id, target.id);
    }

    #[test]
    fn tilde_opens_quick_terminal_without_workspace_or_create_with_id_and_stays_usable_inside() {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        let (cmd_tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
        let (events, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
        state.connection = ConnectionState::Connected(ServerInfo {
            features: ServerFeatures {
                terminal_create_with_id: false,
                ..Default::default()
            },
            ..Default::default()
        });
        state.selected_workspace_id = None;
        state.terminal_tabs = TerminalTabs {
            workspace: None,
            cwd: Some("/tmp/standalone".into()),
            ..Default::default()
        };

        // Shift+Backtick (~) opens the Quake terminal when no textbox is focused.
        let tilde = egui::RawInput {
            events: vec![
                egui::Event::Key {
                    key: egui::Key::Backtick,
                    physical_key: Some(egui::Key::Backtick),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::SHIFT,
                },
                egui::Event::Text("~".into()),
            ],
            ..Default::default()
        };
        ctx.run_pass(tilde.clone(), |ctx| {
            handle_shortcut(ctx, &mut state);
            assert!(ctx.input(|input| input.events.is_empty()));
        })
        .textures_delta
        .clear();
        let UiCommand::CreateTerminal {
            cwd,
            workspace,
            quick: Some(target),
            ..
        } = commands.try_recv().unwrap()
        else {
            panic!("expected CreateTerminal for quick terminal");
        };
        assert_eq!(cwd, "/tmp/standalone");
        assert_eq!(workspace, None);
        assert!(target.id.is_empty());

        events
            .send(DaemonEvent::TerminalCreated {
                cwd,
                quick: Some(target),
                installer: None,
                result: Ok(TerminalInfo {
                    id: "term_daemon_1".into(),
                    name: "Quick Terminal".into(),
                    ..Default::default()
                }),
            })
            .unwrap();
        state.drain_daemon_events(&ctx);
        assert_eq!(state.quick_terminal.open_id(), Some("term_daemon_1"));

        // While open, Shift+Backtick (~) is passed through so the user can type `cd ~`.
        ctx.run_pass(tilde, |ctx| {
            handle_shortcut(ctx, &mut state);
            assert_eq!(ctx.input(|input| input.events.len()), 2);
        })
        .textures_delta
        .clear();
        assert_eq!(state.quick_terminal.open_id(), Some("term_daemon_1"));
    }

    #[test]
    fn quick_terminal_follows_independent_terminal_theme_setting() {
        use crate::config::TerminalTheme;
        let mut window = Window::new();
        window.state.config.animate_interface = false;

        // Default White on Black stays dark on Light app theme.
        window.state.palette = Palette::for_theme(ThemeKind::Light);
        let (_, dark_fill) = window
            .toggle()
            .or_else(|| window.frame(Vec::new()))
            .expect("quick terminal opens");
        assert!(dark_fill.r() < 40 && dark_fill.g() < 40 && dark_fill.b() < 40, "{dark_fill:?}");

        // Switching to Light terminal theme renders a light canvas even on a dark app theme.
        window.state.palette = Palette::for_theme(ThemeKind::PaseoDark);
        window.state.config.terminal_theme = TerminalTheme::Light;
        let (_, light_fill) = window.frame(Vec::new()).expect("quick terminal visible");
        assert!(light_fill.r() > 200 && light_fill.g() > 200 && light_fill.b() > 200, "{light_fill:?}");

        // MatchApp follows the active app palette.
        window.state.config.terminal_theme = TerminalTheme::MatchApp;
        let (_, matched_dark) = window.frame(Vec::new()).expect("quick terminal visible");
        assert!(matched_dark.r() < 60, "{matched_dark:?}");
        window.state.palette = Palette::for_theme(ThemeKind::Light);
        let (_, matched_light) = window.frame(Vec::new()).expect("quick terminal visible");
        assert!(matched_light.r() > 200, "{matched_light:?}");
    }

    #[test]
    fn quick_terminal_handles_ime_preedit_and_clears_on_screen_clear_and_hide() {
        let mut window = Window::new();
        window.state.config.animate_interface = false;
        window.toggle();
        window.receive([
            TerminalFrame::ReplayBegin {
                rows: 5,
                cols: 20,
                stream_epoch: None,
                stream_offset: None,
                preamble_bytes: 0,
            },
            TerminalFrame::ReplayData(b"$ ".to_vec()),
            TerminalFrame::ReplayEnd,
        ]);
        window.frame(Vec::new());

        // Start IME preedit composition while Quick Terminal has focus.
        window.frame(vec![egui::Event::Ime(egui::ImeEvent::Preedit {
            text: "かな".into(),
            active_range_chars: Some(0..2),
        })]);
        assert_eq!(
            window
                .state
                .quick_terminal
                .dock
                .ime_preedit
                .as_ref()
                .map(|p| p.text.as_str()),
            Some("かな")
        );

        // Screen clear from PTY clears stale preedit.
        window.receive([TerminalFrame::Output(b"\x1b[2J".to_vec())]);
        assert!(window.state.quick_terminal.dock.ime_preedit.is_none());

        // Start preedit again, then hide Quick Terminal -> preedit clears cleanly.
        window.frame(vec![egui::Event::Ime(egui::ImeEvent::Preedit {
            text: "漢字".into(),
            active_range_chars: Some(0..2),
        })]);
        assert!(window.state.quick_terminal.dock.ime_preedit.is_some());
        window.state.quick_terminal.hide();
        assert!(window.state.quick_terminal.dock.ime_preedit.is_none());
    }

    #[test]
    fn quick_terminal_error_state_shows_error_and_retry_control() {
        let mut window = Window::new();
        window.state.config.animate_interface = false;
        window.state.terminal_tabs.entries.clear();
        window.toggle();
        let target = window.state.quick_terminal.open.clone().expect("open target");
        // Drain the initial CreateTerminal request.
        while window.commands.try_recv().is_ok() {}
        window.state.quick_terminal.created(&target, &Err("shell failed to start".into()));

        window.now += 1.0 / 60.0;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 820.0))),
            time: Some(window.now),
            ..Default::default()
        };
        let mut out = window
            .ctx
            .run_ui(input, |ui| super::super::render_app(ui, &mut window.state));
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t.contains("shell failed to start")), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Retry"), "{texts:?}");
    }

    #[test]
    fn shortcut_ignores_backtick_while_modal_is_open_and_toggle_restores_focus_from_find() {
        let mut window = Window::new();
        window.state.config.animate_interface = false;

        // Backtick is suppressed when a confirmation modal is open.
        window.state.lan.confirm_remove_host = Some(("host-1".into(), "Dev Box".into()));
        let backtick = egui::RawInput {
            events: vec![
                egui::Event::Key {
                    key: egui::Key::Backtick,
                    physical_key: Some(egui::Key::Backtick),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Text("`".into()),
            ],
            ..Default::default()
        };
        window
            .ctx
            .run_pass(backtick, |ctx| {
                handle_shortcut(ctx, &mut window.state);
            })
            .textures_delta
            .clear();
        assert_eq!(window.state.quick_terminal.open_id(), None);
        window.state.lan.confirm_remove_host = None;

        // Closing Quick Terminal while its find input is focused surrenders find focus
        // and restores previous focus.
        let prev_focus = egui::Id::unique("prev_focus_target");
        window.ctx.memory_mut(|m| m.request_focus(prev_focus));
        toggle(&window.ctx, &mut window.state);
        let find_id = egui::Id::unique("quick_find_input");
        window.state.quick_terminal.dock.find.open();
        window.state.quick_terminal.dock.find.input_id = Some(find_id);
        window.ctx.memory_mut(|m| m.request_focus(find_id));
        assert!(window.ctx.memory(|m| m.has_focus(find_id)));

        toggle(&window.ctx, &mut window.state);
        assert_eq!(window.state.quick_terminal.open_id(), None);
        assert!(!window.ctx.memory(|m| m.has_focus(find_id)));
        assert!(window.ctx.memory(|m| m.has_focus(prev_focus)));
    }
}
