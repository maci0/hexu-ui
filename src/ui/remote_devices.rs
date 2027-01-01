use crate::ask::Ask;
use crate::state::AppState;
use crate::theme::Palette;
use crate::time::{Duration, Instant};
use crate::ui::settings::{ConnectionTone, section_heading};
use crate::ui::widgets::{ButtonKind, TextButton, card, confirm_dialog, muted};
use egui::{ScrollArea, Ui};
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
    devices: Option<Vec<Device>>,
    confirmation: Option<usize>,
    status: Option<&'static str>,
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
        match credential_id {
            None => {
                self.devices = result.ok().and_then(|mut reply| {
                    let accounts: Vec<Account> =
                        serde_json::from_value(reply["accounts"].take()).ok()?;
                    Some(
                        accounts
                            .into_iter()
                            .flat_map(|account| {
                                account
                                    .credentials
                                    .into_iter()
                                    .filter_map(move |credential| {
                                        (credential.revoked_at.is_none()
                                            && !credential.id.is_empty())
                                        .then(|| Device {
                                            id: credential.id,
                                            label: format!(
                                                "{} ({})",
                                                credential.label, account.label
                                            ),
                                        })
                                    })
                            })
                            .collect(),
                    )
                });
                if self.devices.is_none() {
                    self.status = Some(
                        "This daemon did not provide a device list. Check your access and try again.",
                    );
                }
            }
            Some(id) => {
                if result.is_ok_and(|reply| reply["revoked"] == true && reply["credentialId"] == id)
                {
                    if let Some(devices) = &mut self.devices {
                        devices.retain(|device| device.id != id);
                    }
                    self.status = Some("Device access revoked.");
                } else {
                    self.status =
                        Some("The daemon did not confirm revocation. Refresh before trying again.");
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
                ui.label(muted(p, reason));
                return;
            }
            if let Some(deadline) = self.pending {
                if let Some(wait) = deadline.checked_duration_since(Instant::now()) {
                    crate::pane::changes_in_duration(wait);
                    ui.ctx().request_repaint_after(wait);
                    ui.label(muted(p, "Waiting for the daemon"));
                    return;
                }
                self.pending = None;
                self.devices = None;
                self.status = Some("The request timed out. Refresh to check device access.");
            }

            if let Some(status) = self.status {
                ui.label(muted(p, status));
            }
            let label = if self.devices.is_some() {
                "Refresh devices"
            } else {
                "Load devices"
            };
            if TextButton::new(ButtonKind::Secondary, label)
                .show(ui, p)
                .clicked()
            {
                action = Some(Action::List);
                self.confirmation = None;
            }
            if let Some(devices) = &self.devices {
                if devices.is_empty() {
                    ui.label(muted(p, "No paired devices."));
                } else {
                    ScrollArea::vertical()
                        .id_salt("paired_devices")
                        .max_height(220.0)
                        .show_rows(
                            ui,
                            crate::ui::widgets::CONTROL_HEIGHT,
                            devices.len(),
                            |ui, rows| {
                                for index in rows {
                                    ui.push_id(index, |ui| {
                                        ui.horizontal(|ui| {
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
                                            ui.add(
                                                egui::Label::new(devices[index].label.as_str())
                                                    .truncate(),
                                            );
                                        });
                                    });
                                }
                            },
                        );
                }
                if let Some(device) = self.confirmation.and_then(|index| devices.get(index)) {
                    let answer = confirm_dialog(
                        ui.ctx(),
                        p,
                        "revoke_remote_device",
                        420.0,
                        "Revoke device access?",
                        |ui| {
                            ui.label(muted(
                                p,
                                &format!("{} will lose access through this pairing.", device.label),
                            ));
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

impl AppState {
    pub(super) fn apply_remote_device_action(&mut self, ctx: &egui::Context, action: Action) {
        if self.features().daemon_status_rpc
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
}
