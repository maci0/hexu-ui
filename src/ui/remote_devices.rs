use crate::ask::Ask;
use crate::display::{plural, single_line_summary};
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::{Palette, ui_font, ui_row};
use crate::time::{Duration, Instant};
use crate::ui::settings::{ConnectionTone, section_heading};
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, TextButton, Tone, cached_no_wrap_galley, card, confirm_dialog,
    hairline, loading_row, muted, notice, paint_hairline, pointer_in, tooltip,
};
use egui::{Align, Layout, RichText, ScrollArea, Ui};
use fastframe_fonts::Weight;
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug)]
pub(super) enum Action {
    List,
    Revoke(String),
}

#[derive(Debug, Deserialize)]
struct Account {
    label: String,
    #[serde(default)]
    credentials: Vec<Credential>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Credential {
    id: String,
    label: String,
    revoked_at: Option<String>,
}

#[derive(Debug)]
struct Device {
    id: String,
    label: String,
}

#[derive(Default)]
pub(crate) struct RemoteDevices {
    generation: u64,
    pending: Option<Instant>,
    pending_revoke: bool,
    devices: Option<Vec<Device>>,
    confirmation: Option<usize>,
    status: Option<(Tone, &'static str)>,
}

impl RemoteDevices {
    pub(crate) fn reset(&mut self) {
        *self = Self {
            generation: self.generation,
            ..Self::default()
        };
    }

    fn begin(&mut self, action: Action, now: Instant) -> Option<Ask> {
        if self.pending.is_some() {
            return None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.pending = Some(now + Duration::from_secs(10));
        self.pending_revoke = matches!(action, Action::Revoke(_));
        self.confirmation = None;
        self.status = None;
        Some(match action {
            Action::List => Ask::ListRemoteDevices(self.generation),
            Action::Revoke(credential_id) => Ask::RevokeRemoteDevice {
                generation: self.generation,
                credential_id,
            },
        })
    }

    pub(crate) fn receive(
        &mut self,
        generation: u64,
        credential_id: Option<&str>,
        result: Result<Value, String>,
    ) -> bool {
        if generation != self.generation || self.pending.take().is_none() {
            return false;
        }
        self.pending_revoke = false;
        self.confirmation = None;
        match credential_id {
            None => {
                self.devices = result.ok().and_then(|mut reply| {
                    let accounts: Vec<Account> =
                        serde_json::from_value(reply["accounts"].take()).ok()?;
                    Some(
                        accounts
                            .into_iter()
                            .flat_map(|account| {
                                let account_label = single_line_summary(&account.label, 80);
                                account
                                    .credentials
                                    .into_iter()
                                    .filter_map(move |credential| {
                                        (credential.revoked_at.is_none()
                                            && !credential.id.is_empty())
                                        .then(|| Device {
                                            id: credential.id,
                                            label: device_display_label(
                                                &credential.label,
                                                &account_label,
                                            ),
                                        })
                                    })
                            })
                            .collect(),
                    )
                });
                if self.devices.is_none() {
                    self.status = Some((
                        Tone::Danger,
                        "This daemon did not provide a device list. Check your access and try again.",
                    ));
                }
            }
            Some(id) => {
                if result.is_ok_and(|reply| reply["revoked"] == true && reply["credentialId"] == id)
                {
                    if let Some(devices) = &mut self.devices {
                        devices.retain(|device| device.id != id);
                    }
                    self.status = Some((Tone::Success, "Device access revoked."));
                } else {
                    self.status = Some((
                        Tone::Danger,
                        "The daemon did not confirm revocation. Refresh before trying again.",
                    ));
                    self.devices = None;
                }
            }
        }
        true
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        tone: ConnectionTone,
        supported: bool,
    ) -> Option<Action> {
        section_heading(
            ui,
            p,
            "Paired devices",
            "View and revoke device access to this daemon.",
        );
        let mut action = None;
        card(ui, p, |ui| {
            if tone != ConnectionTone::Connected || !supported {
                let reason = if tone != ConnectionTone::Connected {
                    "Connect to a daemon to manage paired devices."
                } else {
                    "Device management is unavailable on this daemon."
                };
                ui.add(egui::Label::new(muted(p, reason)).wrap());
                return;
            }
            if let Some(deadline) = self.pending {
                if let Some(wait) = deadline.checked_duration_since(Instant::now()) {
                    crate::pane::changes_in_duration(wait);
                    ui.ctx().request_repaint_after(wait);
                    let text = if self.pending_revoke {
                        "Revoking device access…"
                    } else {
                        "Loading paired devices…"
                    };
                    loading_row(ui, p, text);
                    return;
                }
                self.pending = None;
                self.pending_revoke = false;
                self.devices = None;
                self.status = Some((
                    Tone::Warning,
                    "The request timed out. Refresh to check device access.",
                ));
            }

            if let Some((tone, status)) = self.status {
                let icon = match tone {
                    Tone::Success => Icon::Check,
                    Tone::Warning => Icon::TriangleAlert,
                    _ => Icon::CircleAlert,
                };
                notice(ui, p, icon, tone, status);
                ui.add_space(10.0);
            }
            let label = if self.devices.is_some() {
                "Refresh devices"
            } else {
                "Load devices"
            };
            ui.with_layout(
                Layout::left_to_right(Align::Center).with_main_wrap(true),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    ui.set_min_height(ui_row(CONTROL_HEIGHT));
                    if TextButton::new(ButtonKind::Secondary, label)
                        .icon(Icon::RefreshCw)
                        .show(ui, p)
                        .clicked()
                    {
                        action = Some(Action::List);
                        self.confirmation = None;
                    }
                    if let Some(devices) = &self.devices
                        && !devices.is_empty()
                    {
                        ui.label(muted(p, plural(devices.len(), "paired device")));
                    }
                },
            );
            if let Some(devices) = &self.devices {
                ui.add_space(10.0);
                if devices.is_empty() {
                    ui.add(egui::Label::new(muted(p, "No paired devices.")).wrap());
                } else {
                    hairline(ui, p);
                    ui.add_space(2.0);
                    let row_height = ui_row(CONTROL_HEIGHT) + 8.0;
                    let label_font = ui_font(Weight::Medium, 13.0);
                    ScrollArea::vertical()
                        .id_salt("paired_devices")
                        .max_height(ui_row(220.0))
                        .show_rows(ui, row_height, devices.len(), |ui, rows| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let first = rows.start;
                            for (offset, index) in rows.enumerate() {
                                let device_label = devices[index].label.as_str();
                                ui.push_id(devices[index].id.as_str(), |ui| {
                                    let resp = ui.allocate_ui_with_layout(
                                        egui::Vec2::new(ui.available_width(), row_height),
                                        Layout::right_to_left(Align::Center),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.x = 8.0;
                                            if TextButton::new(
                                                ButtonKind::Secondary,
                                                "Revoke access",
                                            )
                                            .show(ui, p)
                                            .clicked()
                                            {
                                                self.confirmation = Some(index);
                                                ui.ctx().request_repaint();
                                            }
                                            ui.with_layout(
                                                Layout::left_to_right(Align::Center),
                                                |ui| {
                                                    let room = ui.available_width();
                                                    let label_resp = ui.add(
                                                        egui::Label::new(
                                                            RichText::new(device_label)
                                                                .font(label_font.clone())
                                                                .color(p.foreground),
                                                        )
                                                        .truncate(),
                                                    );
                                                    if pointer_in(ui, label_resp.rect) {
                                                        let full_w = cached_no_wrap_galley(
                                                            ui.painter(),
                                                            device_label,
                                                            label_font.clone(),
                                                            p.foreground,
                                                        )
                                                        .size()
                                                        .x;
                                                        if full_w > room + 1.0 {
                                                            tooltip(
                                                                label_resp,
                                                                p,
                                                                device_label,
                                                                None,
                                                            );
                                                        }
                                                    }
                                                },
                                            );
                                        },
                                    );
                                    if first + offset > 0 {
                                        let r = resp.response.rect;
                                        paint_hairline(
                                            ui,
                                            p,
                                            egui::Rect::from_min_size(
                                                r.min,
                                                egui::Vec2::new(r.width(), 1.0),
                                            ),
                                        );
                                    }
                                });
                            }
                        });
                }
                if let Some(device) = self.confirmation.and_then(|index| devices.get(index)) {
                    let answer = confirm_dialog(
                        ui.ctx(),
                        p,
                        "revoke_remote_device",
                        ui_row(420.0),
                        "Revoke device access?",
                        |ui| {
                            ui.add(
                                egui::Label::new(muted(
                                    p,
                                    format!("{} will lose access through this pairing.", device.label),
                                ))
                                .wrap(),
                            );
                        },
                        TextButton::new(ButtonKind::Danger, "Revoke device"),
                    );
                    if answer == Some(true) {
                        action = Some(Action::Revoke(device.id.clone()));
                    }
                    if answer.is_some() {
                        self.confirmation = None;
                    }
                }
            }
        });
        action
    }
}

fn device_display_label(credential_label: &str, account_label: &str) -> String {
    let device = single_line_summary(credential_label, 120);
    let device = if device.is_empty() {
        "Unnamed device".to_owned()
    } else {
        device
    };
    if account_label.is_empty() {
        device
    } else {
        format!("{device} ({account_label})")
    }
}

impl AppState {
    pub(super) fn apply_remote_device_action(&mut self, ctx: &egui::Context, action: Action) {
        if self.features().daemon_accounts
            && let Some(ask) = self.remote_devices.begin(action, Instant::now())
        {
            self.ask(ask);
            self.changes.pane(crate::pane::Pane::Conversation);
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn list_and_revoke_require_a_matching_confirmed_response() {
        let mut panel = RemoteDevices::default();
        assert_eq!(
            panel.begin(Action::List, Instant::now()),
            Some(Ask::ListRemoteDevices(1))
        );
        assert!(panel.receive(
            1,
            None,
            Ok(json!({"accounts": [{
                "label": "Owner",
                "credentials": [
                    {"id": "current", "label": "Phone", "revokedAt": null},
                    {"id": "old", "label": "Old phone", "revokedAt": "2026-01-01"}
                ]
            }]}))
        ));
        let devices = panel.devices.as_ref().unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].label, "Phone (Owner)");

        let ask = panel
            .begin(Action::Revoke("current".into()), Instant::now())
            .unwrap();
        assert_eq!(
            ask,
            Ask::RevokeRemoteDevice {
                generation: 2,
                credential_id: "current".into()
            }
        );
        assert_eq!(panel.devices.as_ref().unwrap().len(), 1);
        assert!(panel.begin(Action::List, Instant::now()).is_none());
        assert!(!panel.receive(
            1,
            Some("current"),
            Ok(json!({"credentialId":"current", "revoked":true}))
        ));
        assert!(panel.receive(
            2,
            Some("current"),
            Ok(json!({"credentialId":"current", "revoked":true}))
        ));
        assert!(panel.devices.as_ref().unwrap().is_empty());
    }

    #[test]
    fn host_switch_discards_pending_results_and_confirmation() {
        let mut panel = RemoteDevices::default();
        panel.begin(Action::List, Instant::now()).unwrap();
        panel.confirmation = Some(0);
        panel.reset();
        assert!(panel.confirmation.is_none());
        assert_eq!(
            panel.begin(Action::List, Instant::now()),
            Some(Ask::ListRemoteDevices(2))
        );
        assert!(!panel.receive(1, None, Ok(json!({"accounts": []}))));
        assert!(panel.receive(2, None, Err("unsupported".into())));
        assert!(panel.devices.is_none());
        assert!(panel.status.is_some());
    }

    #[test]
    fn large_paired_device_list_renders_and_confirms_revocation() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut panel = RemoteDevices {
            devices: Some(
                (0..100)
                    .map(|i| Device {
                        id: format!("cred-{i}"),
                        label: format!("Device {i} (Owner)"),
                    })
                    .collect(),
            ),
            ..Default::default()
        };
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let mut time = 0.0;
        let mut controls = Vec::new();
        let mut pass = |events: Vec<egui::Event>,
                        panel: &mut RemoteDevices,
                        controls: &mut Vec<(String, egui::Pos2)>| {
            time += 0.5;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::Vec2::new(640.0, 600.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut action = None;
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_width(600.0);
                action = panel.show(ui, &p, ConnectionTone::Connected, true);
            });
            let update = output.platform_output.accesskit_update.take().unwrap();
            output.drop_without_applying_deltas();
            controls.clear();
            for (_, node) in &update.nodes {
                if let Some(bounds) = node.bounds()
                    && let Some(label) = node.label().or_else(|| node.value())
                {
                    let center = egui::Pos2::new(
                        (bounds.x0 + bounds.x1) as f32,
                        (bounds.y0 + bounds.y1) as f32,
                    ) * 0.5;
                    controls.push((label.to_owned(), center));
                }
            }
            action
        };

        pass(Vec::new(), &mut panel, &mut controls);
        assert!(controls.iter().any(|(l, _)| l == "100 paired devices"), "{controls:?}");
        // Only the visible window of rows should be laid out.
        let revoke_buttons = controls.iter().filter(|(l, _)| l == "Revoke access").count();
        assert!(revoke_buttons > 0 && revoke_buttons < 20, "expected virtualized rows, got {revoke_buttons}");

        let revoke_pos = controls.iter().find(|(l, _)| l == "Revoke access").unwrap().1;
        pass(vec![egui::Event::PointerMoved(revoke_pos)], &mut panel, &mut controls);
        for pressed in [true, false] {
            pass(
                vec![egui::Event::PointerButton {
                    pos: revoke_pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
                &mut panel,
                &mut controls,
            );
        }
        assert_eq!(panel.confirmation, Some(0));
        pass(Vec::new(), &mut panel, &mut controls);
        let confirm_pos = controls.iter().find(|(l, _)| l == "Revoke device").unwrap().1;
        pass(vec![egui::Event::PointerMoved(confirm_pos)], &mut panel, &mut controls);
        let mut action = None;
        for pressed in [true, false] {
            action = pass(
                vec![egui::Event::PointerButton {
                    pos: confirm_pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
                &mut panel,
                &mut controls,
            );
        }
        assert!(matches!(action, Some(Action::Revoke(id)) if id == "cred-0"));
    }

    #[test]
    fn device_labels_sanitize_multiline_and_missing_fields() {
        assert_eq!(device_display_label("Phone\nWork", "Owner"), "Phone Work (Owner)");
        assert_eq!(device_display_label("Laptop", ""), "Laptop");
        assert_eq!(device_display_label("   ", "Owner"), "Unnamed device (Owner)");
        assert_eq!(device_display_label("", ""), "Unnamed device");
    }
}
