use super::{
    ButtonKind, ConnectionTone, DaemonRelayStatus, Icon, Palette, TextButton, Tone, card, muted,
    notice, section_heading,
};
use crate::ask::Ask;
use crate::qr::Qr;
use crate::state::AppState;
use crate::toast::Toast;
use crate::ui::widgets::{CONTROL_HEIGHT, command_box, loading_mark};
use egui::{Color32, ColorImage, Pos2, Rect, TextureHandle, TextureOptions, Ui, Vec2};
use serde_json::Value;
use std::cell::OnceCell;
use crate::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub enum Action {
    Request,
    Hide,
    Copy,
}

#[derive(Default)]
pub struct Pairing {
    generation: u64,
    view: View,
}

#[derive(Default)]
enum View {
    #[default]
    Hidden,
    Waiting(Instant),
    Failed(&'static str),
    Ready {
        link: String,
        texture: OnceCell<Option<TextureHandle>>,
    },
}

const DISABLED: &str = "Relay pairing is off. To enable it, run this command on the daemon host and reconnect.";

impl Pairing {
    pub fn hide(&mut self) {
        self.view = View::Hidden;
    }

    pub fn receive(&mut self, generation: u64, result: Result<Value, String>) -> bool {
        if self.generation != generation || !matches!(self.view, View::Waiting(_)) {
            return false;
        }
        self.view = match result {
            Err(_) => View::Failed(
                "Could not get a pairing link. Check your access to the daemon and try again.",
            ),
            Ok(reply) if reply["relayEnabled"] == false => View::Failed(DISABLED),
            Ok(reply) => {
                let link = reply["url"].as_str().unwrap_or_default().trim();
                if url::Url::parse(link).is_ok_and(|url| matches!(url.scheme(), "https" | "http"))
                    && crate::connection::Connection::parse(link).is_ok_and(|c| c.relay.is_some())
                {
                    View::Ready {
                        link: link.to_owned(),
                        texture: OnceCell::new(),
                    }
                } else {
                    View::Failed("The daemon did not return a valid pairing link.")
                }
            }
        };
        true
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        tone: ConnectionTone,
        supported: bool,
        relay: Option<&DaemonRelayStatus>,
        standard_paseo: bool,
    ) -> Option<Action> {
        let enable = if standard_paseo { "paseo daemon pair --relay" } else { "hexu pair --relay" };
        section_heading(
            ui,
            p,
            "Pair another device",
            "Scan the code in Paseo or copy the pairing link to your other device.",
        );
        let mut action = None;
        card(ui, p, |ui| {
            let unavailable = if tone != ConnectionTone::Connected {
                Some("Connect to a daemon to pair another device.")
            } else if !supported {
                Some(
                    "This daemon does not support pairing links. Update the daemon to pair another device.",
                )
            } else if relay.is_some_and(|r| !r.enabled) {
                Some(DISABLED)
            } else {
                None
            };
            if let Some(reason) = unavailable {
                self.hide();
                ui.label(muted(p, reason));
                if reason == DISABLED {
                    ui.add_space(8.0);
                    command_box(ui, p, enable);
                }
                return;
            }
            notice(
                ui,
                p,
                Icon::TriangleAlert,
                Tone::Warning,
                "Anyone with this QR code or pairing link can access the daemon. Keep both private.",
            );
            ui.add_space(12.0);
            if let View::Waiting(deadline) = self.view {
                if let Some(wait) = deadline.checked_duration_since(Instant::now()) {
                    crate::pane::changes_in_duration(wait);
                    ui.ctx().request_repaint_after(wait);
                } else {
                    self.view = View::Failed("The pairing request timed out. Try again.");
                }
            }
            match &self.view {
                View::Hidden | View::Failed(_) => {
                    if let View::Failed(message) = self.view {
                        notice(ui, p, Icon::CircleAlert, Tone::Danger, message);
                        if message == DISABLED {
                            ui.add_space(8.0);
                            command_box(ui, p, enable);
                        }
                        ui.add_space(12.0);
                    }
                    if TextButton::new(ButtonKind::Secondary, "Show pairing QR code")
                        .show(ui, p)
                        .clicked()
                    {
                        action = Some(Action::Request);
                    }
                }
                View::Waiting(_) => {
                    ui.horizontal(|ui| {
                        ui.set_min_height(CONTROL_HEIGHT);
                        ui.spacing_mut().item_spacing.x = 8.0;
                        loading_mark(ui, p);
                        ui.label(muted(p, "Requesting pairing link"));
                        if TextButton::new(ButtonKind::Secondary, "Cancel")
                            .show(ui, p)
                            .clicked()
                        {
                            action = Some(Action::Hide);
                        }
                    });
                }
                View::Ready { link, texture } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                        if TextButton::new(ButtonKind::Secondary, "Hide pairing QR code")
                            .show(ui, p)
                            .clicked()
                        {
                            action = Some(Action::Hide);
                        }
                        if TextButton::new(ButtonKind::Secondary, "Copy pairing link")
                            .icon(Icon::Link)
                            .show(ui, p)
                            .clicked()
                        {
                            action = Some(Action::Copy);
                        }
                    });
                    ui.add_space(12.0);
                    let texture = texture.get_or_init(|| {
                        let qr = Qr::encode(link.as_bytes())?;
                        Some(
                            ui.ctx()
                                .load_texture("pairing", image(&qr), TextureOptions::NEAREST),
                        )
                    });
                    if let Some(texture) = texture {
                        paint(ui, p, texture);
                    } else {
                        ui.label(muted(
                            p,
                            "This link is too long for a QR code. Copy the pairing link instead.",
                        ));
                    }
                }
            }
        });
        action
    }
}

impl AppState {
    pub(crate) fn apply_pairing_action(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Request if self.features().daemon_status_rpc => {
                self.pairing.generation = self.pairing.generation.wrapping_add(1);
                self.pairing.view = View::Waiting(Instant::now() + Duration::from_secs(10));
                self.ask(Ask::PairingOffer(self.pairing.generation));
            }
            Action::Hide if !matches!(self.pairing.view, View::Hidden) => self.pairing.hide(),
            Action::Copy => {
                let View::Ready { link, .. } = &self.pairing.view else {
                    return;
                };
                crate::clipboard::write_clipboard_text(ctx, link);
                self.show_toast(Toast::done("Copied pairing link"));
            }
            _ => return,
        }
        self.changes.pane(crate::pane::Pane::Conversation);
        ctx.request_repaint();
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
        let radius = if p.win2k { 0.0 } else { 6.0 };
        ui.painter()
            .add(egui::epaint::RectShape::filled(rect, radius, Color32::WHITE).with_texture(texture.id(), uv));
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

    fn click(ctx: &egui::Context, state: &mut AppState, text: &str) -> FullOutput {
        let pos =
            label(&frame(ctx, state, vec![]), text).unwrap_or_else(|| panic!("missing {text}"));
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
        assert!(label(&before, "Pair another device").is_some());
        assert!(label(&before, "Anyone with this QR").is_some());
        assert!(label(&before, "Copy pairing link").is_none());
        assert!(sent.try_recv().is_err());
        click(&ctx, &mut state, "Show pairing QR code");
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
        assert_eq!(state.toast_text().as_deref(), Some("Copied pairing link"));
        state.config.clipboard_sync.enabled = true;
        state.config.clipboard_sync.exclude_sensitive = false;
        assert!(matches!(
            state
                .clipboard_sync
                .prepare_outbound(LINK, &state.config.clipboard_sync, true),
            crate::clipboard_sync::OutboundDecision::SkipSensitive { .. }
        ));
        click(&ctx, &mut state, "Hide pairing QR code");
        assert!(matches!(state.pairing.view, View::Hidden));
        assert!(label(&frame(&ctx, &mut state, vec![]), "Copy pairing link").is_none());
        assert!(sent.try_recv().is_err());
    }

    #[test]
    fn connection_qr_unavailable_without_connection_feature_or_relay() {
        let (ctx, mut state, mut sent) = connected();
        state.daemon_status =
            Some(serde_json::from_value(json!({"relay":{"enabled":false}})).unwrap());
        let off = frame(&ctx, &mut state, vec![]);
        assert!(label(&off, "Relay pairing is off").is_some());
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
                "Connect to a daemon to pair"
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
                "Relay pairing is off",
            ),
            (
                Ok(json!({"url":"ws://localhost:9999"})),
                "valid pairing link",
            ),
        ] {
            state.apply_pairing_action(&ctx, Action::Request);
            state.take_answer(Ask::PairingOffer(state.pairing.generation), result);
            let out = frame(&ctx, &mut state, vec![]);
            assert!(label(&out, message).is_some());
            assert!(label(&out, LINK).is_none());
            assert!(label(&out, "Show pairing QR code").is_some());
        }
        state.apply_pairing_action(&ctx, Action::Request);
        let old = state.pairing.generation;
        click(&ctx, &mut state, "Cancel");
        state.apply_pairing_action(&ctx, Action::Request);
        assert!(!state.pairing.receive(old, Ok(json!({"url":LINK}))));
        assert!(matches!(state.pairing.view, View::Waiting(_)));
        state.pairing.view = View::Waiting(Instant::now());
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
        state.apply_pairing_action(&ctx, Action::Request);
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
