//! The "Access from anywhere" card: the relay of the connected host, and the link and QR code that let
//! other devices in.

use super::{
    ButtonKind, ConnectionTone, DaemonRelayStatus, Icon, Palette, TextButton, Tone, card, confirm_dialog, muted,
    notice, row_rule, section_heading, status_row, toggle_switch,
};
use crate::ask::Ask;
use crate::display::plural;
use crate::qr::Qr;
use crate::state::AppState;
use crate::theme::ui_row;
use crate::time::{Duration, Instant};
use crate::toast::Toast;
use crate::ui::widgets::{CONTROL_HEIGHT, command_box, loading_mark};
use egui::{Color32, ColorImage, Pos2, Rect, TextureHandle, TextureOptions, Ui, Vec2};
use serde_json::Value;
use std::cell::OnceCell;

pub(super) const HEADING: &str = "Access from anywhere";

const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the copy button says that it copied.
const COPIED_FOR: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Copy,
    ShowQr,
    Hide,
    SetRelay(bool),
    CheckRelay,
}

#[derive(Default)]
pub struct Pairing {
    generation: u64,
    view: View,
    copied_at: Option<Instant>,
    relay: Relay,
}

/// The requests about the relay setting of the host.
#[derive(Default)]
struct Relay {
    generation: u64,
    /// The value asked for, and when to stop waiting for it.
    pending: Option<(bool, Instant)>,
    error: Option<String>,
    checked_at: Option<Instant>,
    is_confirming_off: bool,
}

/// What the link was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Purpose {
    Copy,
    ShowQr,
}

#[derive(Default)]
enum View {
    #[default]
    Hidden,
    Waiting(Instant, Purpose),
    Failed(&'static str),
    Ready {
        link: String,
        texture: OnceCell<Option<TextureHandle>>,
        is_qr_open: bool,
        /// The link came for the clipboard, which the next frame writes to.
        is_copy_due: bool,
    },
}

const DISABLED: &str = "The relay is off. To turn it on, run this command on that computer and reconnect.";

/// What the card shows about the host.
pub(super) struct Share<'a> {
    pub tone: ConnectionTone,
    pub supported: bool,
    /// Whether the host lets a client turn its relay on and off.
    pub can_switch: bool,
    pub relay: Option<&'a DaemonRelayStatus>,
    pub standard_paseo: bool,
    /// "this computer", or the name of a remote host.
    pub computer: &'a str,
}

impl Pairing {
    pub fn hide(&mut self) {
        self.view = View::Hidden;
    }

    /// Forgets what was asked of a host that is gone.
    pub fn disconnected(&mut self) {
        self.hide();
        self.relay = Relay { generation: self.relay.generation.wrapping_add(1), ..Relay::default() };
    }

    pub fn receive(&mut self, generation: u64, result: Result<Value, String>) -> bool {
        let View::Waiting(_, purpose) = self.view else { return false };
        if self.generation != generation {
            return false;
        }
        self.view = match result {
            Err(_) => View::Failed("Could not get a pairing link. Check your access to the daemon and try again."),
            Ok(reply) if reply["relayEnabled"] == false => View::Failed(DISABLED),
            Ok(reply) => {
                let link = reply["url"].as_str().unwrap_or_default().trim();
                if url::Url::parse(link).is_ok_and(|url| matches!(url.scheme(), "https" | "http"))
                    && crate::connection::Connection::parse(link).is_ok_and(|c| c.relay.is_some())
                {
                    View::Ready {
                        link: link.to_owned(),
                        texture: OnceCell::new(),
                        is_qr_open: purpose == Purpose::ShowQr,
                        is_copy_due: purpose == Purpose::Copy,
                    }
                } else {
                    View::Failed("The daemon did not return a valid pairing link.")
                }
            }
        };
        true
    }

    /// Takes the answer to a change or a check of the relay. Returns the new status of the relay.
    pub(crate) fn receive_relay(&mut self, generation: u64, result: Result<Value, String>) -> Option<DaemonRelayStatus> {
        if self.relay.generation != generation {
            return None;
        }
        let change = self.relay.pending.take();
        match result {
            Ok(mut reply) => serde_json::from_value(reply["relay"].take()).ok(),
            Err(reason) => {
                // A failed check leaves the status as it was. The next one may work.
                if let Some((enabled, _)) = change {
                    let turn = if enabled { "on" } else { "off" };
                    self.relay.error = Some(format!("Could not turn the relay {turn}. {reason}"));
                }
                None
            }
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, p: &Palette, share: &Share<'_>) -> Option<Action> {
        let computer = share.computer;
        section_heading(
            ui,
            p,
            HEADING,
            &format!(
                "Open {computer} from your laptop or phone on any network. An encrypted relay connects them, \
                 without a VPN or an open port."
            ),
        );
        let mut action = None;
        card(ui, p, |ui| {
            let unavailable = if share.tone != ConnectionTone::Connected {
                Some("Connect to a computer to open it from other devices.")
            } else if !share.supported {
                Some("This daemon does not support pairing links. Update the daemon to pair another device.")
            } else {
                None
            };
            if let Some(reason) = unavailable {
                self.hide();
                ui.label(muted(p, reason));
                return;
            }
            if let Some(relay) = share.relay {
                action = self.show_relay(ui, p, share, relay);
            }
            if share.relay.is_some_and(|relay| !relay.enabled) {
                self.hide();
                if !share.can_switch {
                    ui.add_space(8.0);
                    show_command(ui, p, share.standard_paseo);
                }
                return;
            }
            if share.relay.is_some() {
                row_rule(ui, p);
            }
            action = self.show_link(ui, p, share).or(action);
        });
        action
    }

    /// The state of the relay with its switch.
    fn show_relay(&mut self, ui: &mut Ui, p: &Palette, share: &Share<'_>, relay: &DaemonRelayStatus) -> Option<Action> {
        let now = Instant::now();
        let mut action = None;
        if self.relay.pending.is_some_and(|(_, deadline)| deadline <= now) {
            self.relay.pending = None;
            self.relay.error = Some("The daemon did not answer. Try again.".to_owned());
        }
        let (title, detail, color) = relay_state(p, relay, self.relay.pending.map(|(enabled, _)| enabled));
        let lock = relay.locked_by.as_ref().map(|_| match &relay.locked_by_source {
            Some(source) => format!("{source} set this when the daemon started."),
            None => "This was set when the daemon started.".to_owned(),
        });
        let detail = match &lock {
            Some(lock) => format!("{detail} {lock}"),
            None => detail,
        };
        status_row(ui, p, (title, &detail, color), |ui| {
            if !share.can_switch {
                return;
            }
            let mut enabled = self.relay.pending.map_or(relay.enabled, |(enabled, _)| enabled);
            ui.add_enabled_ui(lock.is_none() && self.relay.pending.is_none(), |ui| {
                if toggle_switch(ui, p, &mut enabled, HEADING) {
                    if enabled || !disconnects_others(relay) {
                        action = Some(Action::SetRelay(enabled));
                    } else {
                        self.relay.is_confirming_off = true;
                    }
                }
            });
        });
        if let Some(error) = &self.relay.error {
            ui.add_space(8.0);
            notice(ui, p, Icon::CircleAlert, Tone::Danger, error);
        }
        if self.relay.is_confirming_off {
            let question = if relay.disconnects_current_connection == Some(true) {
                "This window is connected through the relay and loses its connection. You can turn the relay on again \
                 only on that computer."
                    .to_owned()
            } else {
                let count = relay.connected_client_count.unwrap_or_default();
                format!("{} connected through the relay will lose access until you turn it on again.", plural(count as usize, "device"))
            };
            let answer = confirm_dialog(
                ui.ctx(),
                p,
                "turn_off_relay",
                420.0,
                "Turn off the relay?",
                |ui| {
                    ui.add(egui::Label::new(muted(p, question)).wrap());
                },
                TextButton::new(ButtonKind::Danger, "Turn off"),
            );
            if let Some(answer) = answer {
                self.relay.is_confirming_off = false;
                if answer {
                    action = Some(Action::SetRelay(false));
                }
            }
        }
        // The daemon does not announce changes of the relay.
        if share.can_switch && action.is_none() && self.relay.pending.is_none() {
            let is_settled = !relay.enabled || relay.state.as_deref() == Some("connected");
            let interval = Duration::from_secs(if is_settled { 30 } else { 3 });
            let wait = self.relay.checked_at.map_or(Duration::ZERO, |at| interval.saturating_sub(now.duration_since(at)));
            if wait.is_zero() {
                action = Some(Action::CheckRelay);
            } else {
                repaint_in(ui, wait);
            }
        } else if let Some((_, deadline)) = self.relay.pending {
            repaint_in(ui, deadline.saturating_duration_since(now));
        }
        action
    }

    fn show_link(&mut self, ui: &mut Ui, p: &Palette, share: &Share<'_>) -> Option<Action> {
        let mut action = None;
        if let View::Waiting(deadline, _) = self.view {
            if let Some(wait) = deadline.checked_duration_since(Instant::now()) {
                repaint_in(ui, wait);
            } else {
                self.view = View::Failed("The pairing request timed out. Try again.");
            }
        }
        ui.label(muted(p, "On the other device, paste the link under Connect another computer, or scan the code with your phone."));
        ui.add_space(12.0);
        if let View::Failed(message) = self.view {
            notice(ui, p, Icon::CircleAlert, Tone::Danger, message);
            if message == DISABLED {
                ui.add_space(8.0);
                show_command(ui, p, share.standard_paseo);
            }
            ui.add_space(12.0);
        }
        let now = Instant::now();
        let copied_for = self.copied_at.map(|at| now.duration_since(at)).filter(|age| *age < COPIED_FOR);
        if let Some(age) = copied_for {
            repaint_in(ui, COPIED_FOR - age);
        }
        let is_qr_open = matches!(self.view, View::Ready { is_qr_open: true, .. });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            if matches!(self.view, View::Waiting(..)) {
                ui.set_min_height(ui_row(CONTROL_HEIGHT));
                loading_mark(ui, p);
                ui.label(muted(p, "Requesting pairing link"));
                if TextButton::new(ButtonKind::Secondary, "Cancel").show(ui, p).clicked() {
                    action = Some(Action::Hide);
                }
                return;
            }
            let (label, icon) =
                if copied_for.is_some() { ("Copied", Icon::Check) } else { ("Copy pairing link", Icon::Link) };
            if TextButton::new(ButtonKind::Primary, label).icon(icon).show(ui, p).clicked() {
                action = Some(Action::Copy);
            }
            let (label, next) = if is_qr_open { ("Hide QR code", Action::Hide) } else { ("Show QR code", Action::ShowQr) };
            if TextButton::new(ButtonKind::Secondary, label).icon(Icon::Smartphone).show(ui, p).clicked() {
                action = Some(next);
            }
        });
        if let View::Ready { link, texture, is_qr_open, is_copy_due } = &mut self.view {
            if std::mem::take(is_copy_due) {
                action = Some(Action::Copy);
            }
            if *is_qr_open {
                ui.add_space(12.0);
                let texture = texture.get_or_init(|| {
                    let qr = Qr::encode(link.as_bytes())?;
                    Some(ui.ctx().load_texture("pairing", image(&qr), TextureOptions::NEAREST))
                });
                if let Some(texture) = texture {
                    paint(ui, p, texture);
                } else {
                    ui.label(muted(p, "This link is too long for a QR code. Copy the pairing link instead."));
                }
            }
        }
        ui.add_space(12.0);
        let warning = format!("Anyone with this link or QR code can control {}. Keep both private.", share.computer);
        notice(ui, p, Icon::TriangleAlert, Tone::Warning, &warning);
        action
    }
}

fn repaint_in(ui: &Ui, wait: Duration) {
    crate::pane::changes_in_duration(wait);
    ui.ctx().request_repaint_after(wait);
}

fn show_command(ui: &mut Ui, p: &Palette, standard_paseo: bool) {
    command_box(ui, p, if standard_paseo { "paseo daemon pair --relay" } else { "hexu pair --relay" });
}

fn disconnects_others(relay: &DaemonRelayStatus) -> bool {
    relay.disconnects_current_connection == Some(true) || relay.connected_client_count.is_some_and(|count| count > 0)
}

/// The title, the description and the dot of the relay. `pending` is the value it is changing to.
fn relay_state(p: &Palette, relay: &DaemonRelayStatus, pending: Option<bool>) -> (&'static str, String, Color32) {
    let endpoint = relay.public_endpoint.as_deref().or(relay.endpoint.as_deref()).unwrap_or("the relay");
    let server = endpoint.trim_end_matches(":443");
    match (pending, relay.enabled, relay.state.as_deref()) {
        (Some(true), ..) => ("Turning on", format!("Connecting to {server}."), p.dot_warning),
        (Some(false), ..) => ("Turning off", String::new(), p.dot_warning),
        (None, false, _) => ("Relay off", "Only devices on the same network can connect.".to_owned(), p.dot_idle),
        (None, true, Some("connected")) => {
            let devices = match relay.connected_client_count {
                Some(count) if count > 0 => format!(" · {}", plural(count as usize, "device")),
                _ => String::new(),
            };
            ("Relay on", format!("Connected to {server}{devices}."), p.dot_success)
        }
        (None, true, Some("connecting")) => ("Connecting", format!("Connecting to {server}."), p.dot_warning),
        (None, true, Some("reconnecting")) => {
            ("Reconnecting", format!("The connection to {server} dropped. Trying again."), p.dot_warning)
        }
        (None, true, Some("error")) => {
            let reason = relay.last_error.as_deref().unwrap_or("Check the internet connection of that computer.");
            ("Cannot reach the relay", format!("{server}: {reason}"), p.dot_danger)
        }
        (None, true, _) => ("Relay on", format!("Uses {server}."), p.dot_success),
    }
}

impl AppState {
    pub(crate) fn apply_pairing_action(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Copy | Action::ShowQr if matches!(self.pairing.view, View::Ready { .. }) => {
                let View::Ready { link, is_qr_open, .. } = &mut self.pairing.view else { return };
                if action == Action::ShowQr {
                    *is_qr_open = true;
                } else {
                    crate::clipboard::write_clipboard_text(ctx, link);
                    self.pairing.copied_at = Some(Instant::now());
                    self.show_toast(Toast::done("Copied pairing link").detail("Paste it on your other computer"));
                }
            }
            Action::Copy | Action::ShowQr if self.features().daemon_status_rpc => {
                let purpose = if action == Action::Copy { Purpose::Copy } else { Purpose::ShowQr };
                self.pairing.generation = self.pairing.generation.wrapping_add(1);
                self.pairing.view = View::Waiting(Instant::now() + ANSWER_TIMEOUT, purpose);
                self.ask(Ask::PairingOffer(self.pairing.generation));
            }
            Action::Hide if !matches!(self.pairing.view, View::Hidden) => self.pairing.hide(),
            Action::SetRelay(enabled) if self.features().relay_controls => {
                let relay = &mut self.pairing.relay;
                relay.generation = relay.generation.wrapping_add(1);
                relay.pending = Some((enabled, Instant::now() + ANSWER_TIMEOUT));
                relay.error = None;
                // The state is "connecting" in the answer, so look again soon after it.
                relay.checked_at = Some(Instant::now());
                let generation = relay.generation;
                self.ask(Ask::SetRelay { generation, enabled });
            }
            Action::CheckRelay if self.features().relay_controls => {
                self.pairing.relay.checked_at = Some(Instant::now());
                self.ask(Ask::CheckRelay(self.pairing.relay.generation));
            }
            _ => return,
        }
        self.changes.pane(crate::pane::Pane::Conversation);
        ctx.request_repaint();
    }

    pub(crate) fn take_relay_status(&mut self, generation: u64, result: Result<Value, String>) {
        if let Some(relay) = self.pairing.receive_relay(generation, result)
            && let Some(status) = &mut self.daemon_status
        {
            if !relay.enabled {
                self.pairing.hide();
            }
            status.relay = Some(relay);
        }
        self.changes.pane(crate::pane::Pane::Conversation);
    }
}

// The four-module quiet zone is part of the image, independent of the theme.
fn image(qr: &Qr) -> ColorImage {
    let n = qr.size + 8;
    let mut pixels = vec![Color32::WHITE; n * n];
    for y in 0..qr.size {
        for x in 0..qr.size {
            if qr.dark(x, y) {
                pixels[(y + 4) * n + x + 4] = Color32::BLACK;
            }
        }
    }
    ColorImage::new([n, n], pixels)
}

fn paint(ui: &mut Ui, p: &Palette, texture: &TextureHandle) {
    let scale = ui.ctx().pixels_per_point();
    let n = texture.resolution()[0] as f32;
    let module = (ui.available_width().min(320.0) * scale / n)
        .floor()
        .max(1.0);
    let size = Vec2::splat(n * module / scale);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "Pairing QR code"));
    let origin = (rect.min.to_vec2() * scale).round() / scale;
    let rect = Rect::from_min_size(origin.to_pos2(), size);
    if ui.is_rect_visible(rect) {
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        let radius = if p.win2k || p.macos9 || p.nextstep {
            0.0
        } else if p.winxp {
            4.0
        } else {
            6.0
        };
        ui.painter()
            .add(egui::epaint::RectShape::filled(rect, radius, Color32::WHITE).with_texture(texture.id(), uv));
        if !p.dark {
            ui.painter().rect_stroke(rect, radius, egui::Stroke::new(1.0, p.border), egui::StrokeKind::Outside);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::UiCommand;
    use crate::state::{ActiveView, ConnectionState};
    use crate::theme::ThemeKind;
    use egui::{Event, FullOutput, Modifiers, OutputCommand};
    use serde_json::json;

    const LINK: &str = "https://app.paseo.sh/#connect=relay%3A%2F%2Frelay.paseo.sh%3A443%2Fdemo%3Fssl%3Dtrue%26key%3DAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

    fn frame(ctx: &egui::Context, state: &mut AppState, events: Vec<Event>) -> FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1150.0, 1500.0))),
            events,
            ..Default::default()
        };
        let p = Palette::for_theme(state.config.theme);
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                crate::ui::settings_view::show_settings(ui, state, &p);
            });
        });
        out.textures_delta.clear();
        out
    }

    fn label(out: &FullOutput, text: &str) -> Option<Pos2> {
        out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text().contains(text) => {
                Some(t.pos + t.galley.size() * 0.5)
            }
            _ => None,
        })
    }

    /// A text that is not part of a longer one, such as the label of a button that the help names too.
    fn exact(out: &FullOutput, text: &str) -> Option<Pos2> {
        out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == text => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        })
    }

    fn click(ctx: &egui::Context, state: &mut AppState, text: &str) -> FullOutput {
        let out = frame(ctx, state, vec![]);
        let pos = exact(&out, text).or_else(|| label(&out, text)).unwrap_or_else(|| panic!("missing {text}"));
        frame(ctx, state, vec![Event::PointerMoved(pos)]);
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(ctx, state, vec![button(true)]);
        frame(ctx, state, vec![button(false)])
    }

    fn connected() -> (
        egui::Context,
        AppState,
        tokio::sync::mpsc::UnboundedReceiver<UiCommand>,
    ) {
        let (mut state, sent) = crate::session_import::tests::connected(&[]);
        state.connection = ConnectionState::Connected(
            serde_json::from_value(json!({"features":{"daemonStatusRpc":true,"daemonAccounts":true}})).unwrap(),
        );
        state.active_view = ActiveView::Settings;
        state.config.animate_interface = false;
        super::super::open_connection_section();
        (egui::Context::default(), state, sent)
    }

    #[test]
    fn paired_devices_revocation_runs_through_settings() {
        let (ctx, mut state, mut sent) = connected();
        click(&ctx, &mut state, "Load devices");
        let UiCommand::Ask(list @ Ask::ListRemoteDevices(_)) = sent.try_recv().unwrap() else {
            panic!("expected a device list request")
        };
        state.take_answer(list, Ok(json!({"accounts": [{
            "label": "Owner",
            "credentials": [{"id": "phone", "label": "Phone", "revokedAt": null}]
        }]})));

        click(&ctx, &mut state, "Revoke access");
        assert!(sent.try_recv().is_err());
        assert!(label(&frame(&ctx, &mut state, vec![]), "Revoke device access?").is_some());
        // Find the exact button label. The dialog title starts with the same words.
        let out = frame(&ctx, &mut state, vec![]);
        let pos = out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == "Revoke device" => {
                Some(t.pos + t.galley.size() * 0.5)
            }
            _ => None,
        }).expect("missing revoke confirmation button");
        frame(&ctx, &mut state, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(&ctx, &mut state, vec![Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: Modifiers::NONE,
            }]);
        }
        let UiCommand::Ask(revoke @ Ask::RevokeRemoteDevice { .. }) = sent.try_recv().unwrap() else {
            panic!("expected a device revoke request")
        };
        assert!(matches!(&revoke, Ask::RevokeRemoteDevice { credential_id, .. } if credential_id == "phone"));
        state.take_answer(revoke, Ok(json!({"credentialId": "phone", "revoked": true})));
        assert!(label(&frame(&ctx, &mut state, vec![]), "No paired devices.").is_some());
    }

    #[test]
    fn connection_qr_reveal_reuses_texture_copies_exact_link_and_hides() {
        let (ctx, mut state, mut sent) = connected();
        let before = frame(&ctx, &mut state, vec![]);
        assert!(label(&before, HEADING).is_some());
        assert!(label(&before, "Anyone with this link").is_some());
        assert!(exact(&before, "Copy pairing link").is_some());
        assert!(sent.try_recv().is_err());
        click(&ctx, &mut state, "Show QR code");
        let UiCommand::Ask(ask @ Ask::PairingOffer(_)) = sent.try_recv().unwrap() else {
            panic!("expected an offer request")
        };
        assert_eq!(
            ask.message("r1"),
            crate::protocol::build_daemon_get_pairing_offer("r1")
        );
        assert!(label(&frame(&ctx, &mut state, vec![]), "Requesting pairing").is_some());
        state.take_answer(ask, Ok(json!({"relayEnabled":true,"url":LINK,"qr":null})));
        let texture_id = |state: &AppState| {
            let View::Ready { texture, .. } = &state.pairing.view else {
                panic!("not ready")
            };
            texture.get().unwrap().as_ref().unwrap().id()
        };
        let shown = frame(&ctx, &mut state, vec![]);
        assert!(label(&shown, LINK).is_none());
        let first = texture_id(&state);
        for theme in [
            ThemeKind::PaseoDark,
            ThemeKind::LiquidGlass,
            ThemeKind::VistaAero,
            ThemeKind::WinXp,
            ThemeKind::Windows2000,
            ThemeKind::Light,
        ] {
            state.config.theme = theme;
            let out = frame(&ctx, &mut state, vec![]);
            assert_eq!(first, texture_id(&state));
            assert!(out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.fill_texture_id() == first && r.fill == Color32::WHITE)), "{theme:?}");
        }
        let copy = click(&ctx, &mut state, "Copy pairing link");
        assert!(
            copy.platform_output
                .commands
                .iter()
                .any(|cmd| matches!(cmd, OutputCommand::CopyText(text) if text == LINK))
        );
        assert!(state.toast_text().is_some_and(|text| text.starts_with("Copied pairing link")));
        assert!(exact(&frame(&ctx, &mut state, vec![]), "Copied").is_some());
        state.config.clipboard_sync.enabled = true;
        state.config.clipboard_sync.exclude_sensitive = false;
        assert!(matches!(
            state
                .clipboard_sync
                .prepare_outbound(LINK, &state.config.clipboard_sync, true),
            crate::clipboard_sync::OutboundDecision::SkipSensitive { .. }
        ));
        click(&ctx, &mut state, "Hide QR code");
        assert!(matches!(state.pairing.view, View::Hidden));
        assert!(label(&frame(&ctx, &mut state, vec![]), "Hide QR code").is_none());
        assert!(sent.try_recv().is_err());
    }

    fn copied(out: &FullOutput, link: &str) -> bool {
        out.platform_output.commands.iter().any(|cmd| matches!(cmd, OutputCommand::CopyText(text) if text == link))
    }

    #[test]
    fn one_click_requests_and_copies_the_pairing_link() {
        let (ctx, mut state, mut sent) = connected();
        click(&ctx, &mut state, "Copy pairing link");
        let UiCommand::Ask(ask @ Ask::PairingOffer(_)) = sent.try_recv().unwrap() else {
            panic!("expected an offer request")
        };
        state.take_answer(ask, Ok(json!({"relayEnabled":true,"url":LINK})));
        assert!(copied(&frame(&ctx, &mut state, vec![]), LINK));
        let after = frame(&ctx, &mut state, vec![]);
        assert!(!copied(&after, LINK), "copies once");
        assert!(label(&after, "Hide QR code").is_none());
    }

    fn with_relay(relay: Value) -> (egui::Context, AppState, tokio::sync::mpsc::UnboundedReceiver<UiCommand>) {
        let (ctx, mut state, sent) = connected();
        let info = json!({"features":{"daemonStatusRpc":true,"relayControls":true}});
        state.connection = ConnectionState::Connected(serde_json::from_value(info).unwrap());
        state.daemon_status = Some(serde_json::from_value(json!({"relay": relay})).unwrap());
        state.pairing.relay.checked_at = Some(Instant::now());
        (ctx, state, sent)
    }

    fn flip(ctx: &egui::Context, state: &mut AppState) {
        ctx.enable_accesskit();
        let out = frame(ctx, state, vec![]);
        let nodes = out.platform_output.accesskit_update.expect("accessible names").nodes;
        let pos = nodes
            .iter()
            .find_map(|(_, node)| {
                let bounds = node.bounds().filter(|_| node.label() == Some(HEADING) && (node.toggled().is_some() || node.is_selected().is_some()))?;
                Some(Pos2::new(((bounds.x0 + bounds.x1) / 2.0) as f32, ((bounds.y0 + bounds.y1) / 2.0) as f32))
            })
            .expect("relay switch");
        for pressed in [true, false] {
            let button = egui::PointerButton::Primary;
            let press = Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
            frame(ctx, state, vec![Event::PointerMoved(pos), press]);
        }
    }

    #[test]
    fn the_relay_switch_turns_the_relay_on_and_shows_its_state() {
        let (ctx, mut state, mut sent) = with_relay(json!({"enabled": false, "state": "off"}));
        let off = frame(&ctx, &mut state, vec![]);
        assert!(label(&off, "Relay off").is_some());
        assert!(exact(&off, "Copy pairing link").is_none());
        assert!(label(&off, "pair --relay").is_none(), "the switch replaces the command");

        flip(&ctx, &mut state);
        let UiCommand::Ask(ask @ Ask::SetRelay { enabled: true, .. }) = sent.try_recv().unwrap() else {
            panic!("expected a relay change")
        };
        assert!(label(&frame(&ctx, &mut state, vec![]), "Turning on").is_some());
        state.take_answer(ask, Ok(json!({"relay": {"enabled": true, "state": "connecting"}})));
        let on = frame(&ctx, &mut state, vec![]);
        assert!(label(&on, "Connecting").is_some() && exact(&on, "Copy pairing link").is_some());

        // The state is asked for again until the relay is connected.
        state.pairing.relay.checked_at = None;
        frame(&ctx, &mut state, vec![]);
        let UiCommand::Ask(ask @ Ask::CheckRelay(_)) = sent.try_recv().unwrap() else {
            panic!("expected a relay check")
        };
        let status = json!({"relay": {
            "enabled": true, "state": "connected", "endpoint": "relay.test:443", "connectedClientCount": 2,
        }});
        state.take_answer(ask, Ok(status));
        let ready = frame(&ctx, &mut state, vec![]);
        assert!(label(&ready, "Connected to relay.test · 2 devices.").is_some());
        frame(&ctx, &mut state, vec![]);
        assert!(sent.try_recv().is_err(), "a connected relay is not asked again at once");
    }

    #[test]
    fn turning_off_a_relay_in_use_asks_first_and_failures_show() {
        let (ctx, mut state, mut sent) = with_relay(json!({"enabled": true, "state": "connected", "connectedClientCount": 1}));
        flip(&ctx, &mut state);
        assert!(sent.try_recv().is_err());
        assert!(label(&frame(&ctx, &mut state, vec![]), "1 device connected through the relay").is_some());
        state.pairing.relay.is_confirming_off = false;
        state.apply_pairing_action(&ctx, Action::SetRelay(false));
        let UiCommand::Ask(ask @ Ask::SetRelay { enabled: false, .. }) = sent.try_recv().unwrap() else {
            panic!("expected a relay change")
        };
        state.take_answer(ask, Err("Not allowed".into()));
        let out = frame(&ctx, &mut state, vec![]);
        assert!(label(&out, "Could not turn the relay off. Not allowed").is_some());
        assert!(label(&out, "Relay on").is_some());

        // A status asked for before a change does not undo it.
        let old = state.pairing.relay.generation;
        state.apply_pairing_action(&ctx, Action::SetRelay(false));
        state.take_answer(Ask::CheckRelay(old), Ok(json!({"relay": {"enabled": true}})));
        assert!(state.pairing.relay.pending.is_some());
    }

    #[test]
    fn a_relay_fixed_at_startup_says_what_set_it() {
        let relay = json!({"enabled": false, "lockedBy": "launch", "lockedBySource": "--no-relay"});
        let (ctx, mut state, mut sent) = with_relay(relay);
        assert!(label(&frame(&ctx, &mut state, vec![]), "--no-relay set this").is_some());
        flip(&ctx, &mut state);
        assert!(sent.try_recv().is_err());
    }

    #[test]
    fn connection_qr_unavailable_without_connection_feature_or_relay() {
        let (ctx, mut state, mut sent) = connected();
        state.daemon_status =
            Some(serde_json::from_value(json!({"relay":{"enabled":false}})).unwrap());
        let off = frame(&ctx, &mut state, vec![]);
        assert!(label(&off, "Relay off").is_some());
        assert!(label(&off, "pair --relay").is_some());
        state.connection = ConnectionState::Connected(serde_json::from_value(json!({})).unwrap());
        assert!(
            label(
                &frame(&ctx, &mut state, vec![]),
                "does not support pairing links"
            )
            .is_some()
        );
        state.connection = ConnectionState::Disconnected("offline".into());
        assert!(
            label(
                &frame(&ctx, &mut state, vec![]),
                "Connect to a computer to open it"
            )
            .is_some()
        );
        assert!(sent.try_recv().is_err());
    }

    #[test]
    fn connection_qr_failures_retry_and_late_replies_stay_hidden() {
        let (ctx, mut state, _sent) = connected();
        for (result, message) in [
            (Err(LINK.to_owned()), "Could not get a pairing link"),
            (
                Ok(json!({"relayEnabled":false,"url":""})),
                "The relay is off",
            ),
            (
                Ok(json!({"url":"ws://localhost:9999"})),
                "valid pairing link",
            ),
        ] {
            state.apply_pairing_action(&ctx, Action::ShowQr);
            state.take_answer(Ask::PairingOffer(state.pairing.generation), result);
            let out = frame(&ctx, &mut state, vec![]);
            assert!(label(&out, message).is_some());
            assert!(label(&out, LINK).is_none());
            assert!(label(&out, "Show QR code").is_some());
        }
        state.apply_pairing_action(&ctx, Action::ShowQr);
        let old = state.pairing.generation;
        click(&ctx, &mut state, "Cancel");
        state.apply_pairing_action(&ctx, Action::ShowQr);
        assert!(!state.pairing.receive(old, Ok(json!({"url":LINK}))));
        assert!(matches!(state.pairing.view, View::Waiting(..)));
        state.pairing.view = View::Waiting(Instant::now(), Purpose::ShowQr);
        assert!(label(&frame(&ctx, &mut state, vec![]), "timed out").is_some());
        assert!(
            !state
                .pairing
                .receive(state.pairing.generation, Ok(json!({"url":LINK})))
        );
    }

    #[test]
    fn connection_qr_oversized_link_remains_copyable_until_navigation() {
        let (ctx, mut state, _) = connected();
        let link = LINK.replace("/#", &format!("/{}#", "a".repeat(900)));
        state.apply_pairing_action(&ctx, Action::ShowQr);
        state.take_answer(
            Ask::PairingOffer(state.pairing.generation),
            Ok(json!({"url":link})),
        );
        assert!(label(&frame(&ctx, &mut state, vec![]), "too long").is_some());
        let copy = click(&ctx, &mut state, "Copy pairing link");
        assert!(
            copy.platform_output
                .commands
                .iter()
                .any(|cmd| matches!(cmd,OutputCommand::CopyText(text) if text==&link))
        );
        super::super::open_agents_section();
        frame(&ctx, &mut state, vec![]);
        assert!(matches!(state.pairing.view, View::Hidden));
    }

    #[test]
    fn qr_paint_aligns_modules_to_physical_pixels() {
        let ctx = egui::Context::default();
        let qr = Qr::encode(LINK.as_bytes()).unwrap();
        let texture = ctx.load_texture("test", image(&qr), TextureOptions::NEAREST);
        for scale in [1.0, 1.25, 1.5, 2.0] {
            ctx.set_pixels_per_point(scale);
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.add_space(3.5);
                paint(ui, &Palette::for_theme(ThemeKind::Light), &texture);
            });
            out.textures_delta.clear();
            let rect = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Rect(r) if r.fill_texture_id() == texture.id() => Some(r.rect),
                    _ => None,
                })
                .unwrap();
            let width = rect.width() * ctx.pixels_per_point();
            assert_eq!(rect.width(), rect.height());
            for v in [
                rect.left() * scale,
                rect.top() * scale,
                width / (qr.size + 8) as f32,
            ] {
                assert!((v.round() - v).abs() < 0.001, "{scale}: {rect:?}");
            }
        }
    }

    #[test]
    fn qr_image_has_four_white_modules_around_exact_black_modules() {
        let qr = Qr::encode(LINK.as_bytes()).unwrap();
        let image = image(&qr);
        let n = qr.size + 8;
        assert_eq!(image.resolution(), [n, n]);
        for y in 0..n {
            for x in 0..n {
                let dark =
                    (4..n - 4).contains(&x) && (4..n - 4).contains(&y) && qr.dark(x - 4, y - 4);
                assert_eq!(
                    image.pixels()[y * n + x],
                    if dark { Color32::BLACK } else { Color32::WHITE }
                );
            }
        }
    }
}
