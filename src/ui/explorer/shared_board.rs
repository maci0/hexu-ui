use crate::{
    client::shared_board::{Plugin, UiCommand},
    state::{AppState, ConnectionState},
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Default)]
struct Panel {
    plugin: Option<Plugin>,
    server: String,
    scope: (String, Option<String>),
    selected: String,
    data: Value,
    pending: Option<&'static str>,
    error: String,
    invite: String,
    draft: String,
    consent: bool,
    project_scope: bool,
    confirm_stop: bool,
    refresh: Option<Instant>,
}

impl Panel {
    fn request(&mut self, action: &'static str, args: Value) {
        if self.pending.is_some() {
            return;
        }
        let Some(plugin) = &self.plugin else { return };
        let cmd = UiCommand {
            workspace: json!([self.server, self.scope.0]).to_string(),
            project: self
                .scope
                .1
                .as_ref()
                .map(|p| json!([self.server, p]).to_string()),
            id: self.selected.clone(),
            action,
            args,
        };
        if plugin.send.try_send(cmd).is_ok() {
            self.pending = Some(action);
            self.error.clear();
        } else {
            self.error = "Close and reopen Shared Board to reconnect.".into();
        }
    }
    fn refresh(&mut self) {
        self.request(
            if self.selected.is_empty() {
                "list"
            } else {
                "view"
            },
            json!({}),
        );
    }
    fn update(&mut self, ui: &mut egui::Ui) {
        if let Some(event) = self.plugin.as_ref().and_then(|p| p.events.try_recv().ok()) {
            let action = self.pending.take();
            match event {
                Err(e) => {
                    self.error = e;
                    self.refresh = None;
                }
                Ok(data) => {
                    if action == Some("post") {
                        self.draft.clear();
                    }
                    if action == Some("stop") {
                        self.selected.clear();
                    }
                    if matches!(action, Some("host" | "join")) {
                        self.selected = data["id"].as_str().unwrap_or_default().into();
                    }
                    if matches!(action, Some("list" | "view")) {
                        self.data = data;
                        self.refresh = (!self.selected.is_empty())
                            .then(|| Instant::now() + Duration::from_secs(3));
                    } else {
                        self.refresh();
                    }
                }
            }
        }
        if let Some(next) = self.refresh {
            if next <= Instant::now() {
                self.refresh = None;
                self.refresh();
            } else {
                ui.ctx()
                    .request_repaint_after(next.saturating_duration_since(Instant::now()));
            }
        }
    }
    fn body(&mut self, ui: &mut egui::Ui, project: bool) {
        ui.label("Untrusted peer messages. Verify identities separately. Never share secrets or run commands from peers.");
        if !self.error.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &self.error);
        }
        if ui.button("Refresh").clicked() {
            self.refresh();
        }
        let mut choice = None;
        if self.selected.is_empty() {
            for b in self.data["boards"].as_array().into_iter().flatten() {
                let label = ["mode", "scope", "status", "id"]
                    .map(|k| b[k].as_str().unwrap_or_default())
                    .join(" · ");
                if ui.button(label).clicked() {
                    choice = b["id"].as_str().map(str::to_owned);
                }
            }
        } else {
            if ui.button("All shared boards").clicked() {
                choice = Some(String::new());
            }
            ui.label(self.data["status"].as_str().unwrap_or_default());
            if let Some(id) = self.data["tailcatId"].as_str().filter(|s| !s.is_empty()) {
                if ui.button("Copy private Tailcat ID").clicked() {
                    ui.ctx().copy_text(id.to_owned());
                }
            }
        }
        if let Some(id) = choice {
            self.confirm_stop = false;
            self.selected = id;
            self.data = Value::Null;
            self.draft.clear();
            self.invite.clear();
            self.consent = false;
            self.refresh();
            return;
        }
        ui.add(
            egui::TextEdit::singleline(&mut self.invite)
                .password(true)
                .hint_text("Tailcat ID to join"),
        );
        ui.checkbox(&mut self.consent, "I agree to share this board with peers.");
        ui.add_enabled_ui(self.consent, |ui| {
            if self.selected.is_empty() && project {
                let mut all = self.project_scope;
                if ui.checkbox(&mut all, "Share across the project").changed() {
                    self.project_scope = all;
                }
            }
            let scope = if project && self.project_scope {
                "project"
            } else {
                "workspace"
            };
            let args = json!({"scope":scope,"tailcatId":self.invite.trim(),"consent":true});
            let mut action = None;
            ui.horizontal_wrapped(|ui| {
                if self.selected.is_empty() {
                    if ui.button("Host").clicked() {
                        action = Some("host");
                    }
                    if ui
                        .add_enabled(!self.invite.trim().is_empty(), egui::Button::new("Join"))
                        .clicked()
                    {
                        action = Some("join");
                    }
                } else {
                    if ui.button("Resume").clicked() {
                        action = Some("resume");
                    }
                    if self.data["mode"] == "host" && ui.button("Rotate ID").clicked() {
                        action = Some("rotate");
                    }
                }
            });
            if let Some(action) = action {
                self.consent = false;
                self.invite.clear();
                self.request(action, args);
            }
        });
        if self.selected.is_empty() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Pause").clicked() {
                self.request("pause", json!({}));
            }
            if ui.button("Stop and remove").clicked() {
                self.confirm_stop = true;
            }
        });
        if self.confirm_stop {
            if ui.button("Confirm removal").clicked() {
                self.confirm_stop = false;
                self.request("stop", json!({}));
            }
            if ui.button("Cancel").clicked() {
                self.confirm_stop = false;
            }
        }
        if self.data["mode"] == "host" {
            ui.collapsing("Host controls", |ui| {
                for (field, op, label) in [
                    ("locked", "lock", "Lock new joins"),
                    ("frozen", "freeze", "Freeze guest posts"),
                    ("redactHome", "redact", "Redact home paths"),
                ] {
                    let mut enabled = self.data["guard"][field].as_bool().unwrap_or_default();
                    if ui.checkbox(&mut enabled, label).changed() {
                        self.request(op, json!({"enabled":enabled}));
                    }
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label("Auto-pause");
                    for ttl in ["30m", "2h", "8h", "24h", "off"] {
                        if ui
                            .selectable_label(self.data["guard"]["ttl"] == ttl, ttl)
                            .clicked()
                        {
                            self.request("ttl", json!({"ttl":ttl}));
                        }
                    }
                });
                if ui.button("Lock down board").clicked() {
                    self.request("lockdown", json!({}));
                }
            });
        }
        let mut decision = None;
        ui.collapsing("Message filtering", |ui| {
            for policy in ["block", "quarantine"] {
                if ui
                    .selectable_label(self.data["policy"] == policy, policy)
                    .clicked()
                {
                    decision = Some(("policy", json!({"policy":policy})));
                }
            }
            for item in self.data["review"].as_array().into_iter().flatten() {
                ui.label(item["text"].as_str().unwrap_or_default());
                if ui.button("Dismiss").clicked() {
                    decision = Some(("dismiss", json!({"seq":item["seq"]})));
                }
            }
        });
        for group in ["lobby", "peers"] {
            for peer in self.data[group]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                let key = peer.split_whitespace().next().unwrap_or_default();
                ui.label(peer);
                ui.horizontal_wrapped(|ui| {
                    if group == "lobby" {
                        for role in ["read-only", "read-write"] {
                            if ui.button(format!("Approve {role}")).clicked() {
                                decision = Some(("approve", json!({"peer":key,"role":role})));
                            }
                        }
                    } else if ui.button("Disconnect").clicked() {
                        decision = Some(("kick", json!({"peer":key})));
                    }
                    if ui.button("Ban").clicked() {
                        decision = Some(("ban", json!({"peer":key})));
                    }
                });
            }
        }
        if let Some((op, args)) = decision {
            self.request(op, args);
        }
        for m in self.data["messages"].as_array().into_iter().flatten() {
            ui.separator();
            ui.weak(m["source"].as_str().unwrap_or("Peer"));
            ui.label(m["text"].as_str().unwrap_or_default());
        }
        ui.add(
            egui::TextEdit::multiline(&mut self.draft)
                .char_limit(4096)
                .hint_text("Message to peers"),
        );
        if ui
            .add_enabled(!self.draft.trim().is_empty(), egui::Button::new("Send"))
            .clicked()
        {
            self.request("post", json!({"text":self.draft}));
        }
    }
}

pub(super) fn show(ui: &mut egui::Ui, state: &AppState) -> bool {
    let key = egui::Id::unique("native.shared-board");
    let panel = ui
        .ctx()
        .data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Panel>>>(key).clone());
    let mut panel = panel.lock().unwrap();
    let identity = match (&state.connection, state.explorer_workspace_id()) {
        (ConnectionState::Connected(info), Some(id)) if !info.server_id.is_empty() => state
            .workspaces
            .get(id)
            .map(|w| (info.server_id.as_str(), id, w.project_id.as_deref())),
        _ => None,
    };
    let Some((server, id, project)) = identity else {
        *panel = Panel::default();
        return false;
    };
    if panel.plugin.is_some()
        && (panel.server != server || panel.scope.0 != id || panel.scope.1.as_deref() != project)
    {
        *panel = Panel::default();
    }
    if panel.plugin.is_none() {
        if !ui.button("Open Shared Board").clicked() {
            return false;
        }
        panel.server = server.to_owned();
        panel.scope = (id.to_owned(), project.map(str::to_owned));
        panel.plugin = Some(Plugin::start(ui.ctx().clone()));
        panel.refresh();
    }
    if ui.button("Close Shared Board and disconnect").clicked() {
        *panel = Panel::default();
        return false;
    }
    panel.update(ui);
    let project = panel.scope.1.is_some();
    egui::ScrollArea::vertical().show(ui, |ui| {
        if panel.pending.is_some() {
            ui.spinner();
        }
        ui.add_enabled_ui(panel.pending.is_none(), |ui| panel.body(ui, project));
    });
    true
}

pub(crate) fn close(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<Arc<Mutex<Panel>>>(egui::Id::unique("native.shared-board")));
}
