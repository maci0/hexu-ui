//! The MicroVM control beside the model: a switch on the New workspace page, and in a chat the
//! machine of its workspace.

use super::Pill;
use crate::icons::Icon;
use crate::microvm::smol::{Action, Machine, Status};
use crate::pane::Pane;
use crate::state::{ActiveView, AppState, ConnectionState};
use crate::theme::{Palette, ui_row};
use crate::toast::Toast;
use crate::ui::microvm::Blocked;
use crate::ui::widgets::{MenuRow, menu_row, menu_separator, toggle_pill};
use egui::{Popup, PopupCloseBehavior, RectAlign, Response, Ui};

const LABEL: &str = "MicroVM";

/// Looks up the machine of a workspace on this computer.
pub(super) fn update(ui: &Ui, state: &mut AppState, workspace_id: Option<&str>) {
    let local = state.is_local_host() && matches!(state.connection, ConnectionState::Connected(_));
    let target = workspace_id.and_then(|id| {
        let folder = state.workspaces.get(id)?.directory();
        (local && !folder.is_empty()).then_some((state.daemon_url.as_str(), id, folder))
    });
    let inspect = !state.microvm.busy() && !state.manager_microvm_busy();
    if let Some(error) = state.composer_microvm.update(ui.ctx(), target, inspect) {
        state.show_toast(Toast::failed(error));
    }
}

fn pill(tooltip: String) -> Pill<'static> {
    Pill { icon: Icon::Server, brand: None, text: LABEL.into(), tooltip, tint: None, gauge: None }
}

/// The control of a toolbar, lit when `on`.
pub(super) struct Chip {
    pub(super) on: bool,
    clickable: bool,
    tooltip: String,
}

impl Chip {
    pub(in crate::ui) fn pill(&self) -> Pill<'static> {
        pill(self.tooltip.clone())
    }

    pub(in crate::ui) fn show(&self, ui: &mut Ui, p: &Palette, pill: &Pill<'_>, width: f32) -> Response {
        let text = if width > 0.0 { pill.text.as_ref() } else { "" };
        toggle_pill(ui, p, pill.icon, text, width, self.on, self.clickable, &self.tooltip)
    }
}

/// The switch of the New workspace page.
pub(in crate::ui) struct Draft {
    chip: Chip,
    needs_setup: bool,
}

impl Draft {
    pub(in crate::ui) fn pill(&self) -> Pill<'static> {
        self.chip.pill()
    }

    pub(in crate::ui) fn show(&self, ui: &mut Ui, p: &Palette, pill: &Pill<'_>, width: f32) -> Response {
        self.chip.show(ui, p, pill, width)
    }

    /// Switches it, or leads to the settings while smolvm is not ready.
    pub(in crate::ui) fn click(&self, state: &mut AppState) {
        if !self.chip.on && self.needs_setup {
            open_settings(state);
        } else {
            state.new_workspace.microvm = !self.chip.on;
            state.changes.pane(Pane::Composer);
        }
    }
}

/// `None` while microVMs are not enabled in the settings.
pub(in crate::ui) fn draft(ui: &Ui, state: &mut AppState) -> Option<Draft> {
    if !state.config.microvm.enabled {
        return None;
    }
    let on = state.new_workspace.microvm;
    let persistent = state.config.microvm.persistent;
    if persistent {
        let workspace = state.new_workspace.workspace_id.clone();
        update(ui, state, workspace.as_deref());
    }
    let blocked = crate::ui::microvm::draft_blocked(ui.ctx(), state);
    let mut tooltip = format!("Run in MicroVM ({})", if on { "on" } else { "off" });
    if let Some((_, machine)) = state.composer_microvm.current().filter(|_| persistent) {
        tooltip = format!("Run in MicroVM: {} ({})", machine.name(), status_word(&machine.status));
    }
    if on {
        let cfg = &state.config.microvm;
        let argv = serde_json::from_str::<Vec<String>>(&cfg.harness);
        let command = argv.map_or_else(|_| cfg.harness.clone(), |argv| argv.join(" "));
        let mode = if persistent { "Persistent" } else { "One-shot" };
        tooltip.push_str(&format!("\n{mode} job running `{command}`\nThe provider and model do not apply"));
    }
    if let Some(blocked) = &blocked {
        tooltip.push('\n');
        tooltip.push_str(blocked.reason());
    }
    let needs_setup = matches!(blocked, Some(Blocked::Setup(_)));
    if needs_setup && !on {
        tooltip.push_str("\nClick for MicroVM settings");
    }
    let clickable = on || blocked.is_none() || needs_setup;
    Some(Draft { chip: Chip { on, clickable, tooltip }, needs_setup })
}

/// The chat itself runs on the host, so a chat only has a control once its workspace has a machine.
pub(super) fn chip(state: &AppState) -> Option<Chip> {
    let (_, machine) = state.composer_microvm.current()?;
    if machine.status == Status::Stopped && !state.config.microvm.enabled {
        return None;
    }
    let error = state.composer_microvm.inspection_error();
    let tooltip = hover_text(machine, error);
    Some(Chip { on: machine.status == Status::Running, clickable: true, tooltip })
}

/// What was picked in the menu.
#[derive(Default)]
struct Pick {
    action: Option<Action>,
    open_page: bool,
    destroy: bool,
    settings: bool,
}

/// The menu that the control of a chat opens.
pub(super) fn menu(ui: &mut Ui, state: &mut AppState, response: Option<Response>) {
    let Some(response) = response else {
        return;
    };
    let p = state.palette;
    let Some((runtime, machine)) = state.composer_microvm.current() else {
        return;
    };
    let ram = runtime.smol.ram;
    let available = !state.microvm.busy() && !state.composer_microvm.busy() && !state.manager_microvm_busy();
    let target = state.composer_microvm.target();
    let has_page = available
        && target.is_some()
        && (state.microvm.target.is_none() || state.microvm.target.as_ref() == target);
    let id = response.id.with("menu");
    let starts_typing = id.with("from_keys");
    // A click without a pointer button comes from the keyboard.
    if response.clicked() && !response.clicked_by(egui::PointerButton::Primary) {
        ui.data_mut(|d| d.insert_temp(starts_typing, true));
    }
    let mut pick = Pick::default();
    Popup::menu(&response)
        .id(id)
        .align(RectAlign::TOP_START)
        .gap(if p.win2k { 0.0 } else { 4.0 })
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let max_w = (ui.ctx().viewport_rect().width() - 24.0).max(160.0);
            ui.set_width(ui_row(236.0).min(max_w) - egui::Frame::menu(ui.style()).total_margin().sum().x);
            ui.spacing_mut().item_spacing.y = 0.0;
            let (label, icon, supported, action) = lifecycle(&machine.status, ram, machine.branchable);
            let first = ui.add_enabled_ui(available && supported, |ui| item(ui, &p, icon, label)).inner;
            if first.clicked() {
                pick.action = Some(action);
            }
            let page = ui.add_enabled_ui(has_page, |ui| item(ui, &p, Icon::Server, "Open MicroVM page")).inner;
            pick.open_page = page.clicked();
            menu_separator(ui, &p);
            let settings = item(ui, &p, Icon::Settings, "MicroVM settings");
            pick.settings = settings.clicked();
            let destroy =
                MenuRow { label: "Destroy machine", icon: Some(Icon::Trash), danger: true, ..Default::default() };
            pick.destroy = ui.add_enabled_ui(available, |ui| menu_row(ui, &p, destroy)).inner.clicked();
            if ui.data_mut(|d| d.remove_temp::<bool>(starts_typing)).is_some() {
                let enabled = [first, page].into_iter().find(Response::enabled);
                enabled.unwrap_or(settings).request_focus();
            }
        });

    let name = machine.name().to_owned();
    let Pick { mut action, open_page, destroy, settings } = pick;
    if open_page || destroy || settings || action.is_some() {
        Popup::close_id(ui.ctx(), id);
        response.request_focus();
    }
    if destroy {
        state.composer_microvm.confirm_destroy = Some(name.clone());
    }
    if open_page {
        open_machine_page(state);
    }
    if settings {
        open_settings(state);
    }
    if state.composer_microvm.confirm_destroy.is_some()
        && crate::ui::microvm::confirm_destroy(ui.ctx(), &p, &mut state.composer_microvm.confirm_destroy, &name)
    {
        action = Some(Action::Destroy);
    }
    if available && let Some(action) = action {
        state.composer_microvm.submit(ui.ctx().clone(), &state.config.microvm, action);
        state.changes.pane(Pane::Composer);
    }
}

fn open_settings(state: &mut AppState) {
    crate::ui::settings::open_section_for_target("settings.microvm", &mut state.config.settings_level);
    state.config.save();
    state.open_view(ActiveView::Settings);
}

fn item(ui: &mut Ui, p: &Palette, icon: Icon, label: &str) -> Response {
    menu_row(ui, p, MenuRow { icon: Some(icon), label, ..Default::default() })
}

fn lifecycle(status: &Status, ram: bool, branchable: bool) -> (&'static str, Icon, bool, Action) {
    match status {
        Status::Running => ("Suspend machine", Icon::Pause, ram && branchable, Action::Suspend),
        Status::Suspended => ("Resume machine", Icon::Play, ram, Action::Resume),
        Status::Stopped => ("Start machine", Icon::Play, true, Action::Start),
    }
}

fn status_word(status: &Status) -> &'static str {
    match status {
        Status::Running => "running",
        Status::Suspended => "suspended",
        Status::Stopped => "stopped",
    }
}

fn hover_text(machine: &Machine, error: Option<&str>) -> String {
    let mut text = format!(
        "MicroVM {} ({})\nThe chat runs on the host\nWorkspace access · {}\nNetwork · {}\n{}",
        machine.name(),
        status_word(&machine.status),
        if machine.writable() { "Read-write" } else { "Protect host" },
        if machine.offline() { "Offline" } else { "Allow" },
        machine.limits,
    );
    if let Some(error) = error {
        text.push('\n');
        text.push_str(error);
    }
    text
}

fn open_machine_page(state: &mut AppState) {
    let Some(target) = state.composer_microvm.target().cloned() else {
        return;
    };
    state.open_new_agent_in_workspace(Some(target.1.clone()));
    if state.microvm.target.is_none() {
        state.microvm.starts_typing = true;
        state.microvm.target = Some(target);
        state.microvm.persistent = true;
    }
    state.microvm.return_to_chat = true;
    state.composer_microvm.refresh();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{DaemonClientHandle, UiCommand};
    use crate::microvm::Runtime;
    use crate::theme::ThemeKind;
    use egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Vec2};

    #[derive(Clone, Copy)]
    enum Page {
        New,
        Chat,
        Switch,
    }

    struct Harness {
        ctx: Context,
        state: AppState,
        sent: tokio::sync::mpsc::UnboundedReceiver<UiCommand>,
        page: Page,
        time: f64,
        labels: Vec<(String, Pos2)>,
    }

    impl Harness {
        fn new(page: Page, status: Option<Status>) -> Self {
            let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
            let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
            let (_, event_rx) = crossbeam_channel::unbounded();
            state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
            state.connection = ConnectionState::Connected(Default::default());
            state.config.microvm.enabled = true;
            let workspace = serde_json::json!({"id": "work", "name": "Work", "workspaceDirectory": "/repo"});
            state.workspaces.insert("work".into(), serde_json::from_value(workspace).unwrap());
            let provider = serde_json::json!({"provider": "claude", "enabled": true,
                "models": [{"id": "opus", "label": "Opus", "isDefault": true}]});
            state.providers = vec![serde_json::from_value(provider).unwrap()];
            state.agents.get_mut("agent-0").unwrap().snapshot.workspace_id = Some("work".into());
            state.new_workspace.workspace_id = Some("work".into());
            state.new_workspace.provider = "claude".into();
            if let Some(status) = status {
                state.composer_microvm.fixture((state.daemon_url.clone(), "work".into(), "/repo".into()), status);
            }
            Self { ctx, state, sent, page, time: 0.0, labels: Vec::new() }
        }

        fn ready(self) -> Self {
            crate::ui::microvm::set_inventory(&self.ctx, Ok(Runtime::fixture()));
            self
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.time += 0.12;
            let input = RawInput {
                time: Some(self.time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 700.0))),
                events,
                ..Default::default()
            };
            let (state, page) = (&mut self.state, self.page);
            let mut output = self.ctx.run_ui(input, |ui| match page {
                Page::New => {
                    crate::ui::new_workspace::show_new_workspace(ui, state);
                }
                Page::Chat => {
                    ui.add_space(300.0);
                    super::super::show_composer(ui, state);
                }
                Page::Switch => {
                    let p = state.palette;
                    if let Some(switch) = draft(ui, state)
                        && switch.show(ui, &p, &switch.pill(), 100.0).clicked()
                    {
                        switch.click(state);
                    }
                }
            });
            output.textures_delta.clear();
            self.labels = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Text(text) => Some((text.galley.text().to_owned(), text.visual_bounding_rect().center())),
                    _ => None,
                })
                .collect();
        }

        fn find(&self, label: &str) -> Option<Pos2> {
            self.labels.iter().find(|(text, _)| text == label).map(|(_, at)| *at)
        }

        fn position(&self, label: &str) -> Pos2 {
            self.find(label).unwrap_or_else(|| panic!("Missing {label:?} in {:?}", self.labels))
        }

        fn click(&mut self, label: &str) {
            // The panels of a page take their height from the frame before.
            self.frame(vec![]);
            let pos = self.position(label);
            self.frame(vec![Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                let button = PointerButton::Primary;
                self.frame(vec![Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE }]);
            }
            // A menu is measured in its first frame.
            self.frame(vec![]);
            self.frame(vec![]);
        }

        fn key(&mut self, key: Key) {
            self.frame(crate::ui::tests::key_press(key));
            self.frame(vec![]);
        }

        /// A submitted action fails in tests, and the composer reports it under the action's name.
        fn take_action(&mut self) -> Option<String> {
            self.state.toast.take().map(|toast| toast.title)
        }

        fn creates_an_agent(&mut self) -> bool {
            std::iter::from_fn(|| self.sent.try_recv().ok()).any(|c| matches!(c, UiCommand::CreateAgent(_)))
        }

        fn send(&mut self) {
            self.state.new_workspace.prompt = "Fix the build".into();
            self.state.creating = false;
            self.state.create_new_agent(&self.ctx.clone());
        }
    }

    #[test]
    fn switch_sits_beside_the_model_and_replaces_the_entrance_button() {
        let mut page = Harness::new(Page::New, None).ready();
        page.frame(vec![]);
        page.frame(vec![]);
        let (model, switch) = (page.position("Opus"), page.position("MicroVM"));
        let [provider, _] = crate::ui::new_workspace::agent_pills(&page.state.providers, "claude", None);
        let provider = page.position(&provider.text);
        assert!(provider.x < model.x && model.x < switch.x);
        assert!((model.y - switch.y).abs() < 2.0);
        assert!(page.find("New microVM agent").is_none());

        page.state.config.microvm.enabled = false;
        page.frame(vec![]);
        assert!(page.find("MicroVM").is_none());
    }

    #[test]
    fn switch_turns_on_and_off_by_mouse_and_keyboard() {
        let mut page = Harness::new(Page::New, None).ready();
        page.frame(vec![]);
        assert!(!page.state.new_workspace.microvm);
        page.click("MicroVM");
        assert!(page.state.runs_in_microvm());
        page.click("MicroVM");
        assert!(!page.state.runs_in_microvm());

        let mut switch = Harness::new(Page::Switch, None).ready();
        switch.frame(vec![]);
        switch.key(Key::Tab);
        switch.key(Key::Space);
        assert!(switch.state.new_workspace.microvm);
        switch.key(Key::Enter);
        assert!(!switch.state.new_workspace.microvm);
    }

    #[test]
    fn switch_leads_to_the_settings_while_smolvm_is_not_ready() {
        // Probes are disabled in tests, so nothing is ready.
        let mut page = Harness::new(Page::New, None);
        page.frame(vec![]);
        page.click("MicroVM");
        assert!(!page.state.new_workspace.microvm);
        assert!(page.state.active_view == ActiveView::Settings);
    }

    #[test]
    fn sending_follows_the_switch_and_never_falls_back_to_the_host() {
        let mut page = Harness::new(Page::New, None).ready();
        page.send();
        assert!(page.creates_an_agent(), "off by default");

        page.state.new_workspace.microvm = true;
        page.send();
        assert!(!page.creates_an_agent());
        assert!(page.state.microvm.result.is_some() && !page.state.microvm.persistent);
        assert_eq!(page.state.microvm.prompt, "Fix the build");
        assert!(page.state.new_workspace.prompt.is_empty());

        page.state.microvm = Default::default();
        page.state.config.microvm.persistent = true;
        page.send();
        assert!(page.state.microvm.run_when_ready && page.state.microvm.persistent);
        assert!(page.state.microvm.result.is_none());

        // A machine that cannot run keeps the message.
        page.state.microvm = Default::default();
        crate::ui::microvm::set_inventory(&page.ctx, Err("smolvm is missing".into()));
        page.send();
        assert!(!page.creates_an_agent());
        assert!(page.state.microvm.target.is_none());
        assert_eq!(page.state.new_workspace.prompt, "Fix the build");

        page.state.config.microvm.enabled = false;
        page.send();
        assert!(page.creates_an_agent(), "the switch does not count while disabled");
    }

    #[test]
    fn switch_and_chat_control_draw_in_every_theme() {
        for kind in ThemeKind::ALL {
            let mut page = Harness::new(Page::New, None).ready();
            page.state.palette = Palette::for_theme(kind);
            for on in [false, true] {
                page.state.new_workspace.microvm = on;
                page.frame(vec![]);
                page.position("MicroVM");
            }
            let mut chat = Harness::new(Page::Chat, Some(Status::Running));
            chat.state.palette = Palette::for_theme(kind);
            chat.frame(vec![]);
            chat.position("MicroVM");
        }
    }

    #[test]
    fn chat_has_a_control_only_for_a_workspace_with_a_machine() {
        let mut chat = Harness::new(Page::Chat, None);
        chat.frame(vec![]);
        assert!(chat.find("MicroVM").is_none() && chat.find("Host").is_none());

        for (status, on) in [(Status::Running, true), (Status::Suspended, false), (Status::Stopped, false)] {
            let stopped = status == Status::Stopped;
            let mut chat = Harness::new(Page::Chat, Some(status));
            chat.frame(vec![]);
            chat.position("MicroVM");
            let control = super::chip(&chat.state).unwrap();
            assert_eq!(control.on, on);
            assert!(control.tooltip.contains("hexu-test") && control.tooltip.contains("runs on the host"));
            chat.state.config.microvm.enabled = false;
            chat.frame(vec![]);
            assert_eq!(chat.find("MicroVM").is_none(), stopped);
        }
    }

    #[test]
    fn chat_menu_suspends_resumes_and_starts() {
        for (status, row, action) in [
            (Status::Running, "Suspend machine", "Suspend"),
            (Status::Suspended, "Resume machine", "Resume"),
            (Status::Stopped, "Start machine", "Start"),
        ] {
            let mut chat = Harness::new(Page::Chat, Some(status));
            chat.frame(vec![]);
            chat.click("MicroVM");
            chat.click(row);
            assert_eq!(chat.take_action().as_deref(), Some(action));
        }
    }

    #[test]
    fn chat_menu_destroys_only_after_confirmation() {
        let mut chat = Harness::new(Page::Chat, Some(Status::Running));
        chat.frame(vec![]);
        chat.click("MicroVM");
        chat.click("Destroy machine");
        assert!(chat.take_action().is_none());
        assert_eq!(chat.state.composer_microvm.confirm_destroy.as_deref(), Some("hexu-test"));
        chat.key(Key::Escape);
        assert!(chat.state.composer_microvm.confirm_destroy.is_none());
        assert!(chat.take_action().is_none());
        chat.click("MicroVM");
        chat.click("Destroy machine");
        chat.time += 1.0;
        chat.click("Destroy machine");
        assert_eq!(chat.take_action().as_deref(), Some("Destroy"));
    }
}
