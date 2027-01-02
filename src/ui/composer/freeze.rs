use super::DISC;
use crate::client::{PluginNews, UiCommand};
use crate::icons::Icon;
use crate::pane::Pane;
use crate::state::{AppState, ConnectionState};
use crate::theme::{Palette, ui_font, ui_row};
use crate::toast::Toast;
use crate::ui::widgets::{
    has_open_menu, hover_fill, paint_focus_ring, paint_hover, paint_icon, paint_spinner, tooltip,
    wrapped_galley,
};
use egui::{CornerRadius, Pos2, Rect, Sense, Ui, Vec2};
use fastframe_fonts::Weight;
use serde_json::{Value, json};

pub(crate) const PLUGIN: &str = "agent-freeze";

#[derive(Default)]
pub(crate) struct State {
    target: Option<(String, String, bool)>,
    serial: u64,
    watch: Option<u64>,
    call: Option<u64>,
    control: Option<Control>,
}

impl State {
    fn next(&mut self) -> u64 {
        self.serial += 1;
        8_000_000_000 + self.serial
    }
    pub(crate) fn pending(&self, call: u64) -> bool {
        self.call == Some(call)
    }
    pub(crate) fn watching(&self, sub: u64) -> bool {
        self.watch == Some(sub)
    }
}

#[derive(Debug, PartialEq)]
enum Control {
    Live { driver: String, disk: Option<String>, can_pause: bool },
    Resume { driver: String, kind: String, disk: bool },
}

fn control(data: &Value, agent: &str) -> Option<Control> {
    data["memory"].as_str()?;
    if let Some(r) = data["records"].as_array()?.iter().find(|r| r["agentId"] == agent) {
        let disk = match r["status"].as_str()? {
            "checkpointed" => true,
            "frozen" => false,
            _ => return None,
        };
        return Some(Control::Resume {
            driver: r["driver"].as_str()?.into(),
            kind: r["kind"].as_str()?.into(),
            disk,
        });
    }
    let a = data["active"].as_array()?.iter().find(|a| a["agentId"] == agent)?;
    let can_pause = a["canPause"].as_bool().unwrap_or(true);
    if !can_pause && !a["disk"].is_string() {
        return None;
    }
    Some(Control::Live {
        can_pause,
        driver: a["driver"].as_str()?.into(),
        disk: a["disk"].as_str().map(str::to_owned),
    })
}

pub(crate) fn sync(state: &mut AppState) {
    let wanted = match (&state.connection, &state.selected_agent_id) {
        (ConnectionState::Connected(host), Some(id))
            if host.features.plugin_subscriptions && state.has_plugin(PLUGIN)
                && state.manager.agent_id.as_ref() != Some(id) => {
            state.agents.get(id).map(|a| (&host.server_id, id, a.snapshot.is_running()))
        }
        _ => None,
    };
    if wanted == state.freeze.target.as_ref().map(|(h, a, running)| (h, a, *running)) {
        return;
    }
    let target = wanted.map(|(h, a, running)| (h.clone(), a.clone(), running));
    if let Some(sub) = state.freeze.watch.take() {
        state.send_cmd(UiCommand::PluginRpcRelease { plugin_id: PLUGIN.into(), sub });
    }
    state.freeze.control = None;
    state.freeze.call = None;
    state.freeze.target = target;
    if let Some((_, id, _)) = &state.freeze.target {
        let input = json!({ "agentId": id });
        let sub = state.freeze.next();
        state.freeze.watch = Some(sub);
        state.send_cmd(UiCommand::PluginRpcSubscribe {
            plugin_id: PLUGIN.into(), method: "agent_freeze.watch".into(), input, sub,
        });
    }
    state.changes.pane(Pane::Composer);
}

pub(crate) fn news(state: &mut AppState, news: PluginNews) {
    match news {
        PluginNews::Live => return,
        PluginNews::Event(data) => {
            state.freeze.control = state.freeze.target.as_ref().and_then(|(_, id, _)| control(&data, id));
        }
        PluginNews::Ended | PluginNews::Lost | PluginNews::Refused(_) => {
            if !matches!(news, PluginNews::Refused(_)) { state.freeze.target = None; }
            state.freeze.watch = None;
            state.freeze.control = None;
        }
    }
    state.changes.pane(Pane::Composer);
}

pub(crate) fn answered(state: &mut AppState, result: Result<Value, String>) {
    state.freeze.call = None;
    if let Err(e) = result {
        state.show_toast(Toast::failed("Agent Freeze failed").detail(e));
    }
    state.changes.pane(Pane::Composer);
}

fn disk_detail(kind: &str) -> &'static str {
    match kind {
        "criu-image" => "Save a CRIU image. It may contain secrets.",
        "microvm-snapshot" => "Save a VM snapshot. Stop external writes first.",
        "microvm-guest-criu" => "Save a guest CRIU image. It may contain secrets.",
        _ => "Save the session. Running commands end.",
    }
}

fn choice(ui: &mut Ui, p: &Palette, icon: Icon, label: &str, detail: &str, enabled: bool) -> bool {
    let width = ui.available_width();
    let inset = 58.0;
    let room = (width - inset - 12.0).max(1.0);
    let title = wrapped_galley(ui, label, ui_font(Weight::SemiBold, 14.0), egui::Color32::PLACEHOLDER, room);
    let note = wrapped_galley(ui, detail, ui_font(Weight::Regular, 12.0), egui::Color32::PLACEHOLDER, room);
    let height = title.size().y + 3.0 + note.size().y;
    let size = Vec2::new(width, height.max(36.0) + 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    if enabled {
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, format!("{label}. {detail}")));
    let hot = enabled && (resp.hovered() || resp.has_focus());
    let (row_radius, tile_radius) = if p.win2k || p.macos9 || p.nextstep {
        (CornerRadius::ZERO, CornerRadius::ZERO)
    } else if p.winxp {
        (CornerRadius::same(4), CornerRadius::same(4))
    } else {
        (CornerRadius::same(9), CornerRadius::same(10))
    };
    paint_hover(ui, p, resp.id, rect, row_radius, hot);
    paint_focus_ring(ui, p, rect, &resp);
    let p = p.in_row_on(hot, ui.stack().bg_color().blend(hover_fill(p)));
    let start = Pos2::new(rect.left() + inset, (rect.center().y - height * 0.5).round());
    let center = Pos2::new(rect.left() + 28.0, rect.center().y.round());
    let tone = if !enabled {
        p.foreground_muted
    } else {
        let name = if icon == Icon::HardDrive { "violet" } else { "sky" };
        p.profile_color(name).unwrap_or(p.accent_text())
    };
    let tile = Rect::from_center_size(center, Vec2::splat(36.0));
    let fill = if enabled { 0.14 } else { 0.08 };
    ui.painter().rect_filled(tile, tile_radius, tone.gamma_multiply(fill));
    paint_icon(ui, icon, center, 20.0, tone);
    let below = start + Vec2::new(0.0, title.size().y + 3.0);
    ui.painter().galley(start, title, if enabled { p.foreground } else { p.foreground_muted });
    ui.painter().galley(below, note, p.foreground_muted);
    let picked = enabled && resp.clicked();
    if picked {
        ui.close();
    }
    picked
}

#[derive(Debug, PartialEq)]
enum Choice<'a> {
    Memory,
    Disk(&'a str),
}

fn freeze_menu<'a>(
    ui: &mut Ui,
    p: &Palette,
    machine: bool,
    can_pause: bool,
    disk: Option<&'a str>,
) -> Option<Choice<'a>> {
    let p = &p.on_own_surface();
    let max_w = (ui.ctx().viewport_rect().width() - 24.0).max(160.0);
    ui.set_width(ui_row(336.0).min(max_w));
    ui.spacing_mut().item_spacing.y = 2.0;
    let mut picked = None;
    if can_pause {
        let label = if machine { "Pause machine" } else { "Freeze in memory" };
        if choice(ui, p, Icon::Snowflake, label, "Pause work. Connections may time out.", true) {
            picked = Some(Choice::Memory);
        }
    }
    let detail = disk.map(disk_detail).unwrap_or("This agent has no resumable session.");
    if choice(ui, p, Icon::HardDrive, "Suspend to disk", detail, disk.is_some()) {
        picked = disk.map(Choice::Disk);
    }
    picked
}

pub(super) fn show(ui: &Ui, state: &mut AppState, agent: &str, composer: egui::Id, edge: Pos2) -> f32 {
    if state.freeze.target.as_ref().is_none_or(|(_, id, _)| id != agent) {
        return 0.0;
    }
    let Some(control) = &state.freeze.control else { return 0.0 };
    let p = &state.palette;
    let (icon, label, tip) = match control {
        Control::Live { can_pause, .. } => (
            if *can_pause { Icon::Snowflake } else { Icon::HardDrive },
            "Freeze agent",
            "Freeze agent (Experimental)".to_owned(),
        ),
        Control::Resume { driver, kind, disk } => {
            let label = if *disk { "Resume from disk" } else { "Resume" };
            (if *disk { Icon::HardDrive } else { Icon::CirclePlay }, label,
                format!("{label} (Experimental) · {driver} · {kind}"))
        }
    };
    let rect = Rect::from_center_size(edge - Vec2::new(DISC / 2.0, 0.0), Vec2::splat(DISC));
    let ready = state.freeze.call.is_none();
    let mut resp = ui.interact(rect, composer.with(("freeze", agent)), if ready { Sense::click() } else { Sense::hover() });
    if ready {
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ready, label));
    let active = matches!(control, Control::Resume { .. });
    let hot = ready && (resp.hovered() || resp.has_focus() || has_open_menu(ui, &resp));
    let btn_radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(6)
    };
    if active || hot {
        let fill = if active {
            p.accent_tint(if hot { 0.28 } else { 0.2 })
        } else {
            hover_fill(p)
        };
        ui.painter().rect_filled(rect, btn_radius, fill);
    }
    if !ready {
        paint_spinner(ui.painter(), rect.center(), 6.0, p.foreground_muted, ui.input(|i| i.time));
        if crate::motion::is_on() {
            ui.ctx().request_repaint();
        }
    } else {
        paint_icon(ui, icon, rect.center(), 16.0, if active { p.accent_text() } else if hot { p.foreground } else { p.foreground_muted });
    }
    paint_focus_ring(ui, p, rect, &resp);
    let resp = tooltip(resp, p, if ready { &tip } else { "Agent Freeze pending" }, None);
    let mut request = None;
    if ready && let Control::Live { disk, driver, can_pause, .. } = control {
        egui::Popup::menu(&resp).align(egui::RectAlign::TOP_END).gap(6.0).show(|ui| {
            match freeze_menu(ui, p, driver == "microvm", *can_pause, disk.as_deref()) {
                Some(Choice::Memory) => request = Some(("agent_freeze", json!({"agentId":agent,"mode":"suspend"}))),
                Some(Choice::Disk(kind)) => {
                    request = Some(("agent_freeze", json!({"agentId":agent,"mode":"checkpoint","kind":kind})));
                }
                None => {}
            }
        });
    } else if ready && resp.clicked() {
        request = Some(("agent_resume", json!({"agentId":agent})));
    }
    if ready && let Some((method, input)) = request {
        let call = state.freeze.next();
        if state.try_send_cmd(UiCommand::PluginCall { plugin_id: PLUGIN.into(), method: method.into(), input, call }) {
            state.freeze.call = Some(call);
        } else {
            state.show_toast(Toast::failed("Agent Freeze disconnected"));
        }
    }
    DISC + 4.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_activate_only_available_freeze_choices() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        for (disk, note, expected) in [
            (None, "This agent", None),
            (None, "Pause work", Some(Choice::Memory)),
            (Some("durable-session"), "Save the session", Some(Choice::Disk("durable-session"))),
        ] {
            let ctx = egui::Context::default();
            let mut picked = None;
            let mut frame = |events| {
                let out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                    picked = freeze_menu(ui, &p, false, true, disk);
                });
                let pos = out.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text().starts_with(note) => Some(t.visual_bounding_rect().center()),
                    _ => None,
                }).unwrap();
                out.drop_without_applying_deltas();
                pos
            };
            let pos = frame(vec![]);
            let button = |pressed| egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
            };
            frame(vec![egui::Event::PointerMoved(pos), button(true)]);
            frame(vec![button(false)]);
            assert_eq!(picked, expected);
        }
    }

    #[test]
    fn freeze_controls_require_a_supported_engine_and_exact_agent() {
        let mut status = json!({"memory":"windows-win32", "records":[], "active":[
            {"agentId":"a", "driver":"windows-win32", "disk":"durable-session"}]});
        assert!(control(&status, "b").is_none());
        assert!(matches!(control(&status, "a"), Some(Control::Live { disk: Some(_), .. })));
        status["active"][0] = json!({"agentId":"a", "driver":"microvm", "canPause":false});
        assert!(control(&status, "a").is_none());
        status["active"][0]["disk"] = json!("microvm-durable-session");
        assert!(matches!(control(&status, "a"), Some(Control::Live { can_pause:false, .. })));
        status["memory"] = Value::Null;
        assert!(control(&status, "a").is_none());
    }

    #[test]
    fn freeze_controls_distinguish_memory_disk_and_stale() {
        for (status, disk) in [("frozen", false), ("checkpointed", true)] {
            let mut data = json!({"memory":"linux-cgroup", "records":[
                {"agentId":"a", "driver":"linux-criu", "kind":"criu-image", "status":status}]});
            assert!(matches!(control(&data, "a"), Some(Control::Resume { disk: d, .. }) if d == disk));
            data["records"][0]["status"] = json!("stale");
            assert!(control(&data, "a").is_none());
        }
        assert!(disk_detail("criu-image").contains("CRIU"));
        assert!(disk_detail("durable-session").contains("Running commands end"));
    }
}
