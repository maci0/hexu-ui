use std::time::Duration;

use crate::client::steer_queue::{
    QueueAction, QueueItem, QueueItemState, QueueReply, QueueRequest,
};
use crate::client::{UiCommand, next_req_id};
use crate::icons::Icon;
use crate::state::{AppState, ConnectionState};
use crate::theme::{Palette, ui_font, ui_row};
use egui::{Align, CornerRadius, Key, Layout, Margin, Modifiers, Pos2, Rect, RichText, Sense, Stroke, Ui, UiBuilder, Vec2};
use fastframe_fonts::Weight;

use super::composer::composer_column;
use super::widgets::{
    ButtonKind, IconButton, TextButton, Tone, badge, confirm_removal, field_fill, hairline,
    key_hints, loading_mark, muted, notice, paint_hairline, paint_selection, paint_spinner,
    paint_truncated_text, selected_fill, text_tooltip, tooltip,
};

const REFRESH: f64 = 2.0;
const TIMEOUT: f64 = 10.0;

fn card_radius(p: &Palette) -> CornerRadius {
    if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(12)
    }
}

fn control_radius(p: &Palette) -> CornerRadius {
    if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(3)
    } else {
        CornerRadius::same(6)
    }
}

#[derive(Default)]
pub(crate) struct SteerQueue {
    agent_id: String,
    items: Vec<QueueItem>,
    /// Whether the daemon has listed the queue of `agent_id`.
    loaded: bool,
    pending: Option<(String, f64, bool)>,
    next_refresh: Option<f64>,
    edit: Option<(String, String)>,
    focus_edit: bool,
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
            self.loaded = true;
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

    /// The queue of `agent_id`, or `None` while it loads.
    pub(crate) fn manager_items(&self, agent_id: &str) -> Option<serde_json::Value> {
        (self.loaded && self.agent_id == agent_id).then(|| {
            self.items.iter().take(50).map(|item| serde_json::json!({
                "id": item.id, "text": crate::display::single_line_summary(&item.text, 300),
                "held": item.held, "editable": item.editable,
            })).collect()
        })
    }

    pub(crate) fn has_item(&self, agent_id: &str, id: &str) -> bool {
        self.agent_id == agent_id && self.items.iter().any(|item| item.id == id)
    }

    /// Checks a change that the Manager asks for as the buttons of the row do.
    pub(crate) fn manager_change(&mut self, agent_id: &str, action: QueueAction, now: f64) -> Result<UiCommand, &'static str> {
        let (id, before) = match &action {
            QueueAction::List => return Ok(self.request(action, now)),
            QueueAction::Edit { id, .. } | QueueAction::Delete { id } => (id, None),
            QueueAction::Move { id, before } => (id, before.as_ref()),
        };
        let item = self.items.iter().find(|item| item.id == *id).filter(|_| self.agent_id == agent_id);
        let item = item.ok_or("List this agent's queue first.")?;
        if item.state != QueueItemState::Queued || self.pending.as_ref().is_some_and(|pending| pending.2) {
            return Err("The message or its queue is busy.");
        }
        if matches!(action, QueueAction::Edit { .. }) && !item.editable {
            return Err("This message cannot be edited.");
        }
        if before.is_some_and(|before| before == id || !self.items.iter().any(|item| item.id == *before)) {
            return Err("Unknown message in before.");
        }
        Ok(self.request(action, now))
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

    fn row_action(&mut self, ui: &mut Ui, p: &Palette, index: usize, row_height: f32) -> Option<QueueAction> {
        let id = self.items[index].id.clone();
        let text = self.items[index].text.clone();
        let editable = self.items[index].editable;
        let held = self.items[index].held;
        let state = self.items[index].state;
        let prev_id = index.checked_sub(1).map(|i| self.items[i].id.clone());
        let has_next = index + 1 < self.items.len();
        let next_before = self.items.get(index + 2).map(|item| item.id.clone());

        let is_editing = self.edit.as_ref().is_some_and(|(edit_id, _)| edit_id == &id);
        let is_confirming = self.confirm_delete.as_deref() == Some(id.as_str());
        let is_selected = is_editing || is_confirming;
        let row_p = &p.when_selected(is_selected);

        let width = ui.available_width();
        let (row_rect, _) = ui.allocate_exact_size(Vec2::new(width, row_height), Sense::hover());
        if index > 0 {
            paint_hairline(ui, p, row_rect.with_max_y(row_rect.top() + 1.0));
        }
        if is_selected {
            paint_selection(
                ui.painter(),
                p,
                row_rect.shrink2(Vec2::new(0.0, 2.0)),
                control_radius(p).nw,
                selected_fill(p),
            );
        }

        let mut action = None;
        let controls_area = row_rect.shrink2(Vec2::new(4.0, 0.0));
        let mut controls = ui.new_child(
            UiBuilder::new()
                .max_rect(controls_area)
                .layout(Layout::right_to_left(Align::Center)),
        );
        controls.set_clip_rect(controls.clip_rect().intersect(controls_area));
        controls.spacing_mut().item_spacing.x = 4.0;
        let can_reorder = self.items.len() > 1;
        if state == QueueItemState::Dispatching {
            badge(&mut controls, p, Tone::Info, "Sending");
            let (spin_rect, _) = controls.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
            paint_spinner(
                controls.painter(),
                spin_rect.center(),
                5.0,
                p.status_text(p.dot_running, p.surface1),
                controls.input(|i| i.time),
            );
        } else {
            if IconButton::new(Icon::Trash, "Delete queued message")
                .small()
                .danger()
                .tooltip_palette(p)
                .show(&mut controls, row_p)
                .clicked()
            {
                self.confirm_delete = Some(id.clone());
                self.edit = None;
                self.focus_edit = false;
                self.error = None;
            }
            if can_reorder {
                let down_clicked = controls
                    .add_enabled_ui(has_next, |ui| {
                        IconButton::new(Icon::ArrowDown, "Move down")
                            .small()
                            .tooltip_palette(p)
                            .show(ui, row_p)
                            .clicked()
                    })
                    .inner;
                if has_next && down_clicked {
                    self.error = None;
                    action = Some(QueueAction::Move {
                        id: id.clone(),
                        before: next_before,
                    });
                }
                let up_clicked = controls
                    .add_enabled_ui(prev_id.is_some(), |ui| {
                        IconButton::new(Icon::ArrowUp, "Move up")
                            .small()
                            .tooltip_palette(p)
                            .show(ui, row_p)
                            .clicked()
                    })
                    .inner;
                if let Some(before) = prev_id
                    && up_clicked
                {
                    self.error = None;
                    action = Some(QueueAction::Move {
                        id: id.clone(),
                        before: Some(before),
                    });
                }
            }
            if editable {
                let edit_tip = if is_editing {
                    "Focus edit field"
                } else {
                    "Edit queued message"
                };
                let edit_resp = tooltip(
                    TextButton::new(ButtonKind::Secondary, "Edit").show(&mut controls, p),
                    p,
                    edit_tip,
                    None,
                );
                if edit_resp.clicked() {
                    if !is_editing {
                        self.edit = Some((id.clone(), text.clone()));
                    }
                    self.focus_edit = true;
                    self.confirm_delete = None;
                    self.error = None;
                }
            }
            if held && row_rect.width() >= ui_row(220.0) {
                badge(&mut controls, p, Tone::Warning, "Held");
            }
        }

        let controls_left = controls.min_rect().left();
        let preview_left = row_rect.left() + 4.0;
        let preview_right = (controls_left - 8.0).max(preview_left);
        let preview_rect = Rect::from_min_max(
            Pos2::new(preview_left, row_rect.top()),
            Pos2::new(preview_right, row_rect.bottom()),
        );
        let preview = text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("Attachment");
        if preview_rect.width() >= 16.0 {
            let text_color = if text.trim().is_empty() {
                row_p.foreground_muted
            } else {
                row_p.foreground
            };
            paint_truncated_text(
                ui.painter(),
                preview_rect.left(),
                row_rect.center().y,
                preview_rect.width(),
                preview,
                ui_font(Weight::Regular, 13.0),
                text_color,
            );
            let tip_resp = ui.interact(preview_rect, ui.scope_id().with("preview"), Sense::hover());
            let full_tip = if text.trim().is_empty() {
                preview
            } else {
                text.trim()
            };
            text_tooltip(tip_resp, p, full_tip, ui_font(Weight::Regular, 12.0));
        }
        action
    }

    fn has_visible_content(&self) -> bool {
        self.error.is_some() || !self.items.is_empty()
    }

    fn render(&mut self, ui: &mut Ui, p: &Palette) -> Option<QueueAction> {
        if !self.has_visible_content() {
            return None;
        }
        let mut action = None;
        egui::Frame::new()
            .fill(p.surface1)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(card_radius(p))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 6.0;
                if let Some(error) = self.error.clone() {
                    let mut dismiss = false;
                    let notice_w = (ui.available_width() - 24.0).max(0.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if notice_w >= 24.0 {
                            ui.allocate_ui_with_layout(
                                Vec2::new(notice_w, 0.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    notice(ui, p, Icon::CircleAlert, Tone::Danger, &error);
                                },
                            );
                        }
                        if IconButton::new(Icon::X, "Dismiss error")
                            .tiny()
                            .show(ui, p)
                            .clicked()
                        {
                            dismiss = true;
                        }
                    });
                    if dismiss {
                        self.error = None;
                    }
                }
                if self.items.is_empty() {
                    return;
                }
                let mutating = self.pending.as_ref().is_some_and(|pending| pending.2);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(
                        RichText::new(format!("Queued messages ({})", self.items.len()))
                            .font(ui_font(Weight::SemiBold, 13.0))
                            .color(p.foreground),
                    );
                    if mutating {
                        loading_mark(ui, p);
                    }
                });
                ui.add_enabled_ui(!mutating, |ui| {
                    let row_height = ui.spacing().interact_size.y.max(ui_row(30.0));
                    egui::ScrollArea::vertical()
                        .id_salt(("steer_queue_rows", &self.agent_id))
                        .max_height(ui_row(128.0))
                        .show_rows(ui, row_height, self.items.len(), |ui, rows| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for index in rows {
                                let id = ui.scope_id().with(&self.items[index].id);
                                ui.push_id(id, |ui| {
                                    action = self
                                        .row_action(ui, p, index, row_height)
                                        .or(action.take());
                                });
                            }
                        });
                    if let Some(id) = self.confirm_delete.clone() {
                        hairline(ui, p);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::splat(6.0);
                            ui.label(muted(p, "Delete queued message?"));
                            if let Some(delete) = confirm_removal(ui, p, "Delete") {
                                self.confirm_delete = None;
                                if delete {
                                    action = Some(QueueAction::Delete { id });
                                }
                            }
                        });
                    } else if let Some((id, text)) = &mut self.edit {
                        hairline(ui, p);
                        let edit_id = ui.make_persistent_id(("steer_queue_edit", &id));
                        let frame_id = ui.make_persistent_id(("steer_queue_edit_frame", &id));
                        let focused = ui.memory(|m| m.has_focus(edit_id));
                        let prev_rect = ui.data(|d| d.get_temp::<Rect>(frame_id));
                        let hovered = prev_rect.is_some_and(|r| ui.rect_contains_pointer(r));
                        let stroke = Stroke::new(
                            1.0,
                            if focused {
                                p.border_focus
                            } else if hovered {
                                p.border_accent
                            } else {
                                p.border
                            },
                        );
                        let frame_resp = egui::Frame::new()
                            .fill(field_fill(p))
                            .stroke(stroke)
                            .corner_radius(control_radius(p))
                            .inner_margin(Margin::symmetric(8, 6))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                egui::ScrollArea::vertical()
                                    .id_salt(("steer_queue_edit_scroll", &id))
                                    .max_height(ui_row(120.0))
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::TextEdit::multiline(text)
                                                .id(edit_id)
                                                .frame(egui::Frame::NONE)
                                                .font(ui_font(Weight::Regular, 13.0))
                                                .text_color(p.foreground)
                                                .desired_width(f32::INFINITY)
                                                .desired_rows(2)
                                                .hint_text(
                                                    RichText::new("Edit queued message…")
                                                        .color(p.foreground_extra_muted),
                                                ),
                                        )
                                    })
                                    .inner
                            });
                        ui.data_mut(|d| d.insert_temp(frame_id, frame_resp.response.rect));
                        let resp = frame_resp.inner;
                        if self.focus_edit {
                            resp.request_focus();
                            self.focus_edit = false;
                        }
                        let filled = !text.trim().is_empty();
                        let mut cancel = resp.has_focus()
                            && !egui::Popup::is_any_open(ui.ctx())
                            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
                        let save_hotkey = filled
                            && resp.has_focus()
                            && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
                        let mut save = save_hotkey;
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::splat(6.0);
                            save |= TextButton::new(ButtonKind::Primary, "Save")
                                .enabled(filled)
                                .show(ui, p)
                                .clicked();
                            cancel |= TextButton::new(ButtonKind::Secondary, "Cancel")
                                .show(ui, p)
                                .clicked();
                            ui.add_space(4.0);
                            let save_key = if cfg!(target_os = "macos") {
                                "⌘Enter"
                            } else {
                                "Ctrl+Enter"
                            };
                            key_hints(ui, p, &[(save_key, "save"), ("Esc", "cancel")]);
                        });
                        if save {
                            action = Some(QueueAction::Edit {
                                id: id.clone(),
                                text: text.clone(),
                            });
                        } else if cancel {
                            self.edit = None;
                            self.focus_edit = false;
                            self.error = None;
                        }
                    }
                });
            });
        ui.add_space(4.0);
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
    let action = if state.steer_queue.has_visible_content() {
        let column = composer_column(ui, state);
        let p = state.palette;
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(column)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_width(column.width());
                state.steer_queue.render(ui, &p)
            },
        )
        .inner
    } else {
        None
    };
    let queue = &mut state.steer_queue;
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
    fn manager_changes_only_listed_waiting_messages_of_the_agent() {
        let item = |id: &str, editable, state| QueueItem { id: id.into(), text: "text".into(), held: false, editable, state };
        let mut queue = SteerQueue {
            agent_id: "a".into(),
            items: vec![
                item("one", true, QueueItemState::Queued),
                item("two", false, QueueItemState::Queued),
                item("sending", true, QueueItemState::Dispatching),
            ],
            ..Default::default()
        };
        assert!(queue.manager_items("a").is_none());
        queue.loaded = true;
        assert_eq!(queue.manager_items("a").unwrap().as_array().unwrap().len(), 3);
        assert!(queue.manager_items("b").is_none());
        let edit = |id: &str| QueueAction::Edit { id: id.into(), text: "new".into() };
        let before = |id: &str, before: &str| QueueAction::Move { id: id.into(), before: Some(before.into()) };
        for (agent, action) in [
            ("b", edit("one")), ("a", edit("two")), ("a", edit("sending")), ("a", edit("gone")),
            ("a", before("one", "one")), ("a", before("one", "gone")),
        ] {
            assert!(queue.manager_change(agent, action, 0.0).is_err());
        }
        assert!(matches!(queue.manager_change("a", before("two", "one"), 0.0), Ok(UiCommand::SteerQueue(_))));
        assert!(queue.manager_change("a", edit("one"), 0.0).is_err(), "one change at a time");
    }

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

    #[test]
    fn steer_queue_skips_leading_blank_lines_and_virtualizes_long_lists() {
        let ctx = egui::Context::default();
        let palette = Palette::for_theme(crate::theme::ThemeKind::Light);
        let mut items = vec![QueueItem {
            id: "leading-blank".into(),
            text: "\n\nFirst real line\nSecond line".into(),
            state: QueueItemState::Queued,
            editable: true,
            held: false,
        }];
        for i in 1..200 {
            items.push(QueueItem {
                id: format!("item-{i}"),
                text: format!("Queued message {i}"),
                state: QueueItemState::Queued,
                editable: true,
                held: false,
            });
        }
        let mut queue = SteerQueue {
            agent_id: "agent".into(),
            items,
            loaded: true,
            ..Default::default()
        };
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 320.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let _ = queue.render(ui, &palette);
            },
        );
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t.contains("First real line")));
        assert!(!texts.iter().any(|t| t == "Attachment"));
        assert!(!texts.iter().any(|t| t.contains("Queued message 199")));
    }

    #[test]
    fn selected_row_preview_has_readable_contrast_in_classic_themes() {
        for kind in [
            crate::theme::ThemeKind::Windows2000,
            crate::theme::ThemeKind::WinXp,
            crate::theme::ThemeKind::MacOs9,
        ] {
            let p = Palette::for_theme(kind);
            let mut queue = SteerQueue {
                agent_id: "agent".into(),
                items: vec![QueueItem {
                    id: "m1".into(),
                    text: "Follow up on tests".into(),
                    state: QueueItemState::Queued,
                    editable: true,
                    held: false,
                }],
                loaded: true,
                confirm_delete: Some("m1".into()),
                ..Default::default()
            };
            let ctx = egui::Context::default();
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 240.0));
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let _ = queue.render(ui, &p);
                },
            );
            out.textures_delta.clear();
            let bg = p.surface1.blend(selected_fill(&p));
            let preview_color = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == "Follow up on tests" => {
                        t.galley.job.sections.first().map(|sec| sec.format.color)
                    }
                    _ => None,
                })
                .expect("preview text should render");
            let ratio = crate::theme::contrast(preview_color, bg);
            assert!(ratio >= 4.5, "{kind:?}: contrast {ratio:.1} too low");
        }
    }
}
