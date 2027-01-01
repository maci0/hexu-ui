use std::time::Duration;

use crate::client::steer_queue::{
    QueueAction, QueueItem, QueueItemState, QueueReply, QueueRequest,
};
use crate::client::{UiCommand, next_req_id};
use crate::state::{AppState, ConnectionState};
use crate::theme::Palette;
use egui::{RichText, Ui};

use super::widgets::{ButtonKind, TextButton, confirm_removal};

const REFRESH: f64 = 2.0;
const TIMEOUT: f64 = 10.0;

#[derive(Default)]
pub(crate) struct SteerQueue {
    agent_id: String,
    items: Vec<QueueItem>,
    pending: Option<(String, f64, bool)>,
    next_refresh: Option<f64>,
    edit: Option<(String, String)>,
    confirm_delete: Option<String>,
    error: Option<String>,
}

impl SteerQueue {
    pub(crate) fn accept(&mut self, reply: QueueReply) {
        let Some((id, _, mutation)) = &self.pending else {
            return;
        };
        if id != &reply.request_id
            || reply
                .agent_id
                .as_ref()
                .is_some_and(|agent| agent != &self.agent_id)
            || (reply.agent_id.is_none() && reply.error.is_none())
        {
            return;
        }
        let mutation = *mutation;
        self.pending = None;
        if let Some(error) = reply.error {
            self.error = Some(match error.as_str() {
                "not_found" => "The queued message is no longer available.".into(),
                "already_dispatching" => "The message is already being sent.".into(),
                "not_editable" => "This message cannot be edited.".into(),
                "invalid_edit" => "Enter a message before saving.".into(),
                _ => error,
            });
        } else if let Some(items) = reply.items {
            self.items = items;
            if self.edit.as_ref().is_some_and(|(id, _)| {
                !self
                    .items
                    .iter()
                    .any(|item| item.id == *id && item.editable)
            }) {
                self.edit = None;
            }
            if self.confirm_delete.as_ref().is_some_and(|id| {
                !self
                    .items
                    .iter()
                    .any(|item| item.id == *id && item.state == QueueItemState::Queued)
            }) {
                self.confirm_delete = None;
            }
        } else if mutation {
            self.error = None;
            self.edit = None;
            self.next_refresh = None;
        }
    }

    fn request(&mut self, action: QueueAction, now: f64) -> UiCommand {
        let request_id = next_req_id("steer_queue");
        let mutation = !matches!(action, QueueAction::List);
        self.pending = Some((request_id.clone(), now + TIMEOUT, mutation));
        self.next_refresh = Some(now + REFRESH);
        UiCommand::SteerQueue(QueueRequest {
            request_id,
            agent_id: self.agent_id.clone(),
            action,
        })
    }

    fn row_action(&mut self, ui: &mut Ui, p: &Palette, index: usize) -> Option<QueueAction> {
        let item = &self.items[index];
        let id = &item.id;
        ui.horizontal(|ui| {
            let mut action = None;
            if item.state == QueueItemState::Dispatching {
                ui.label("Sending");
            } else {
                if item.editable {
                    if TextButton::new(ButtonKind::Secondary, "Edit")
                        .show(ui, p)
                        .clicked()
                    {
                        self.edit = Some((id.clone(), item.text.clone()));
                    }
                }
                let before = index.checked_sub(1).map(|i| self.items[i].id.clone());
                if let Some(before) = before
                    && TextButton::new(ButtonKind::Secondary, "Up")
                        .show(ui, p)
                        .clicked()
                {
                    action = Some(QueueAction::Move {
                        id: id.clone(),
                        before: Some(before),
                    });
                }
                if index + 1 < self.items.len()
                    && TextButton::new(ButtonKind::Secondary, "Down")
                        .show(ui, p)
                        .clicked()
                {
                    action = Some(QueueAction::Move {
                        id: id.clone(),
                        before: self.items.get(index + 2).map(|item| item.id.clone()),
                    });
                }
                if TextButton::new(ButtonKind::Secondary, "Delete")
                    .show(ui, p)
                    .clicked()
                {
                    self.confirm_delete = Some(id.clone());
                }
                if item.held {
                    ui.label("Held");
                }
            }
            let preview = item
                .text
                .lines()
                .next()
                .filter(|line| !line.is_empty())
                .unwrap_or("Attachment");
            ui.add(egui::Label::new(preview).truncate())
                .on_hover_text(preview);
            action
        })
        .inner
    }

    fn render(&mut self, ui: &mut Ui, p: &Palette) -> Option<QueueAction> {
        if let Some(error) = &self.error {
            ui.label(error);
        }
        if self.items.is_empty() {
            return None;
        }
        ui.label(RichText::new(format!("Queued messages ({})", self.items.len())).strong());
        let mut action = None;
        let mutating = self.pending.as_ref().is_some_and(|pending| pending.2);
        ui.add_enabled_ui(!mutating, |ui| {
            let row_height = ui.spacing().interact_size.y.max(24.0);
            egui::ScrollArea::vertical()
                .id_salt("steer_queue_rows")
                .max_height(112.0)
                .show_rows(ui, row_height, self.items.len(), |ui, rows| {
                    for index in rows {
                        let id = ui.id().with(&self.items[index].id);
                        ui.push_id(id, |ui| {
                            ui.set_min_height(row_height);
                            action = self.row_action(ui, p, index).or(action.take());
                        });
                    }
                });
            if let Some(id) = self.confirm_delete.clone() {
                ui.horizontal(|ui| {
                    ui.label("Delete queued message?");
                    if let Some(delete) = confirm_removal(ui, p, "Delete") {
                        self.confirm_delete = None;
                        if delete {
                            action = Some(QueueAction::Delete { id });
                        }
                    }
                });
            } else if let Some((id, text)) = &mut self.edit {
                ui.add(
                    egui::TextEdit::multiline(text)
                        .desired_rows(2)
                        .hint_text("Queued message"),
                );
                let mut cancel = false;
                ui.horizontal(|ui| {
                    if TextButton::new(ButtonKind::Secondary, "Save")
                        .show(ui, p)
                        .clicked()
                    {
                        action = Some(QueueAction::Edit {
                            id: id.clone(),
                            text: text.clone(),
                        });
                    }
                    cancel = TextButton::new(ButtonKind::Secondary, "Cancel")
                        .show(ui, p)
                        .clicked();
                });
                if cancel {
                    self.edit = None;
                    self.error = None;
                }
            }
        });
        action
    }
}

pub(crate) fn show(ui: &mut Ui, state: &mut AppState) {
    let ConnectionState::Connected(info) = &state.connection else {
        return;
    };
    // COMPAT(steerQueueCrud): older daemons keep their existing composer behavior.
    if !info.features.steer_queue_crud {
        return;
    }
    let Some(agent_id) = &state.selected_agent_id else {
        return;
    };

    let now = ui.input(|input| input.time);
    let queue = &mut state.steer_queue;
    if queue.agent_id != *agent_id {
        *queue = SteerQueue {
            agent_id: agent_id.clone(),
            ..Default::default()
        };
    }
    if let Some((_, deadline, mutation)) = &queue.pending
        && now >= *deadline
    {
        let mutation = *mutation;
        queue.pending = None;
        if mutation {
            queue.error = Some("The daemon did not confirm the change.".into());
        }
    }
    let action = queue.render(ui, &state.palette);
    if let Some(action) = action {
        let command = queue.request(action, now);
        state.send_cmd(command);
    } else if queue.pending.is_none() && queue.next_refresh.is_none_or(|time| time <= now) {
        let command = queue.request(QueueAction::List, now);
        state.send_cmd(command);
    }
    ui.ctx()
        .request_repaint_after(Duration::from_secs_f64(REFRESH));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steer_queue_bar_requires_capability_and_shows_only_current_agent() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let agent_id = state.selected_agent_id.clone().unwrap();
        let mut info = crate::protocol::ServerInfo::default();
        let mut queue = SteerQueue {
            agent_id: agent_id.clone(),
            ..Default::default()
        };
        let UiCommand::SteerQueue(request) = queue.request(QueueAction::List, 0.0) else {
            panic!("queue list must use the daemon command channel");
        };
        queue.accept(QueueReply {
            request_id: request.request_id,
            agent_id: Some(agent_id),
            error: None,
            items: Some(vec![QueueItem {
                id: "queued-1".into(),
                text: "Review the next draft".into(),
                state: QueueItemState::Queued,
                editable: true,
                held: true,
            }]),
        });
        state.steer_queue = queue;
        let paints = |state: &mut AppState, label: &str| {
            let mut out = ctx.run_ui(Default::default(), |ui| show(ui, state));
            out.textures_delta.clear();
            out.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label)
            })
        };
        state.connection = ConnectionState::Connected(info.clone());
        assert!(!paints(&mut state, "Queued messages (1)"));
        info.features.steer_queue_crud = true;
        state.connection = ConnectionState::Connected(info);
        assert!(paints(&mut state, "Queued messages (1)"));
        assert!(paints(&mut state, "Edit"));
        state.selected_agent_id = Some("other-agent".into());
        assert!(!paints(&mut state, "Queued messages (1)"));
        assert!(state.steer_queue.items.is_empty());
    }

    #[test]
    fn steer_queue_edit_keeps_draft_until_matching_acknowledgement() {
        let mut queue = SteerQueue {
            agent_id: "agent".into(),
            edit: Some(("message".into(), "Revised".into())),
            ..Default::default()
        };
        let UiCommand::SteerQueue(request) = queue.request(
            QueueAction::Edit {
                id: "message".into(),
                text: "Revised".into(),
            },
            0.0,
        ) else {
            panic!("expected queue edit command")
        };
        queue.accept(QueueReply {
            request_id: request.request_id.clone(),
            agent_id: Some("other-agent".into()),
            error: None,
            items: None,
        });
        assert!(queue.edit.is_some());
        queue.accept(QueueReply {
            request_id: request.request_id,
            agent_id: Some("agent".into()),
            error: None,
            items: None,
        });
        assert!(queue.edit.is_none());
        assert!(queue.next_refresh.is_none());
    }
}
