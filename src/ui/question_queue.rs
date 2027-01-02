use std::collections::HashMap;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::ask::Ask;
use crate::display::single_line_summary;
use crate::icons::Icon;
use crate::state::{AppState, ConnectionState};
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::composer::composer_column;
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, IconButton, TextButton, Tone, badge, badge_width, busy_button,
    field_fill, fold_icon, hairline, key_hints, notice, paint_cached_text, paint_focus_ring,
    paint_hover, paint_icon, paint_truncated_text, tooltip,
};
use egui::{
    Align, Align2, CornerRadius, Key, Layout, Margin, Modifiers, Pos2, Rect, RichText, Role,
    Sense, Stroke, UiBuilder, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;

const REFRESH_SECONDS: f64 = 3.0;
const REQUEST_TIMEOUT: f64 = 15.0;
const MAX_ANSWER_LENGTH: usize = 4000;

fn card_radius(p: &Palette) -> CornerRadius {
    if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(8)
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

#[derive(Deserialize)]
struct Question {
    id: String,
    question: String,
    answer: Option<String>,
}

#[derive(Default)]
pub(crate) struct QuestionQueue {
    agent: Option<String>,
    generation: u64,
    refresh_at: f64,
    items: Vec<Question>,
    /// Whether the daemon has listed the questions of `agent`.
    loaded: bool,
    pending_index: usize,
    history_index: usize,
    drafts: HashMap<String, String>,
    sending: HashMap<String, f64>,
    errors: HashMap<String, String>,
}

impl QuestionQueue {
    pub(crate) fn reset(&mut self) {
        *self = Self {
            generation: self.generation.wrapping_add(1),
            ..Self::default()
        };
    }

    pub(crate) fn listed(&mut self, generation: u64, output: Result<Value, String>) {
        if generation != self.generation {
            return;
        }
        self.refresh_at -= REQUEST_TIMEOUT - REFRESH_SECONDS;
        if let Ok(reply) = output {
            self.items = crate::answers::list(&reply, "items");
            self.loaded = true;
            self.drafts
                .retain(|id, _| self.items.iter().any(|q| q.id == *id && q.answer.is_none()));
            self.sending
                .retain(|id, _| self.items.iter().any(|q| q.id == *id && q.answer.is_none()));
            self.errors
                .retain(|id, _| self.items.iter().any(|q| q.id == *id && q.answer.is_none()));
        }
    }

    pub(crate) fn answered(
        &mut self,
        agent_id: &str,
        question_id: &str,
        answer: String,
        output: Result<Value, String>,
    ) {
        if self.agent.as_deref() != Some(agent_id) || self.sending.remove(question_id).is_none() {
            return;
        }
        match output {
            Ok(_) => {
                if let Some(item) = self.items.iter_mut().find(|q| q.id == question_id) {
                    item.answer = Some(answer);
                }
                self.drafts.remove(question_id);
                // Discard an in-flight list that may predate this answer.
                self.generation = self.generation.wrapping_add(1);
                self.refresh_at = 0.0;
            }
            Err(error) => {
                self.errors.insert(question_id.to_owned(), error);
            }
        }
    }

    /// The unanswered questions of `agent_id`, or `None` while they load.
    pub(crate) fn manager_list(&self, agent_id: &str) -> Option<Value> {
        (self.loaded && self.agent.as_deref() == Some(agent_id)).then(|| {
            let pending = self.items.iter().filter(|item| item.answer.is_none());
            pending.take(50).map(|item| json!({"id": item.id, "question": item.question})).collect()
        })
    }

    pub(crate) fn manager_answer(
        &mut self,
        agent_id: &str,
        question_id: &str,
        answer: &str,
        now: f64,
    ) -> Result<Ask, &'static str> {
        if self.agent.as_deref() != Some(agent_id)
            || !self.items.iter().any(|item| item.id == question_id && item.answer.is_none())
        {
            return Err("List this agent's questions first.");
        }
        if self.sending.get(question_id).is_some_and(|sent| now - sent < REQUEST_TIMEOUT) {
            return Err("An answer is being sent.");
        }
        let answer = answer.trim();
        if answer.is_empty() || answer.chars().count() > MAX_ANSWER_LENGTH {
            return Err("Specify an answer of up to 4000 characters.");
        }
        self.sending.insert(question_id.to_owned(), now);
        self.errors.remove(question_id);
        Ok(Ask::AnswerQuestion {
            agent_id: agent_id.to_owned(),
            question_id: question_id.to_owned(),
            answer: answer.to_owned(),
        })
    }

    fn refresh(&mut self, now: f64) -> Option<Ask> {
        if now < self.refresh_at {
            return None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.refresh_at = now + REQUEST_TIMEOUT;
        Some(Ask::ListQuestions {
            agent_id: self.agent.clone()?,
            generation: self.generation,
        })
    }

    fn expire_sending(&mut self, now: f64) {
        let mut expired = Vec::new();
        self.sending.retain(|id, sent| {
            if now - *sent >= REQUEST_TIMEOUT {
                expired.push(id.clone());
                false
            } else {
                true
            }
        });
        for id in expired {
            if self.items.iter().any(|item| item.id == id && item.answer.is_none()) {
                self.errors
                    .entry(id)
                    .or_insert_with(|| "The daemon did not confirm the answer.".to_owned());
            }
        }
    }

    fn render(&mut self, ui: &mut egui::Ui, p: &Palette, now: f64) -> Option<Ask> {
        self.expire_sending(now);
        let agent_id = self.agent.as_ref()?.clone();
        if self.items.is_empty() {
            return None;
        }

        let mut submitted = None;
        let pending = self
            .items
            .iter()
            .filter(|item| item.answer.is_none())
            .count();
        let answered = self.items.len() - pending;
        let border = if pending > 0 { p.border_accent } else { p.border };

        ui.push_id(("async_questions", &agent_id), |ui| {
            egui::Frame::new()
                .fill(p.surface1)
                .stroke(Stroke::new(1.0, border))
                .corner_radius(card_radius(p))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let header_id = ui.make_persistent_id(("async_questions_open", &agent_id));
                    let mut open = ui.data(|d| d.get_temp::<bool>(header_id)).unwrap_or(true);

                    let badge_text = if pending > 0 {
                        format!("{pending} pending")
                    } else {
                        format!("{answered} answered")
                    };
                    let badge_tone = if pending > 0 { Tone::Warning } else { Tone::Neutral };
                    let badge_w = badge_width(ui, &badge_text);
                    let header_h = ui_row(26.0);
                    let (head_rect, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), header_h),
                        Sense::hover(),
                    );
                    let toggle_resp = ui
                        .interact(head_rect, header_id, Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if toggle_resp.clicked() {
                        open = !open;
                        ui.data_mut(|d| d.insert_temp(header_id, open));
                    }
                    let toggle_hot = toggle_resp.hovered() || toggle_resp.has_focus();
                    let hover_rect = head_rect.expand2(Vec2::new(4.0, 2.0));
                    paint_hover(
                        ui,
                        p,
                        toggle_resp.id,
                        hover_rect,
                        control_radius(p),
                        toggle_hot,
                    );
                    paint_focus_ring(ui, p, hover_rect, &toggle_resp);
                    let toggle_label = if open {
                        "Collapse questions"
                    } else {
                        "Expand questions"
                    };
                    toggle_resp.widget_info(|| {
                        WidgetInfo::labeled(
                            Role::Button,
                            true,
                            format!("{toggle_label}. {badge_text}"),
                        )
                    });
                    tooltip(toggle_resp, p, toggle_label, None);

                    let cy = head_rect.center().y;
                    let chevron = if open { Icon::ChevronDown } else { Icon::ChevronRight };
                    paint_icon(
                        ui,
                        chevron,
                        Pos2::new(head_rect.left() + 8.0, cy),
                        14.0,
                        if toggle_hot { p.foreground } else { p.foreground_muted },
                    );
                    paint_icon(
                        ui,
                        Icon::MessageCircleQuestionMark,
                        Pos2::new(head_rect.left() + 26.0, cy),
                        16.0,
                        if pending > 0 {
                            p.status_text(p.status_warning, p.surface1)
                        } else {
                            p.foreground_muted
                        },
                    );
                    let title_x = head_rect.left() + 40.0;
                    let show_badge = head_rect.right() - title_x >= badge_w + ui_row(56.0);
                    let badge_left = if show_badge {
                        (head_rect.right() - badge_w).max(title_x)
                    } else {
                        head_rect.right()
                    };
                    let title_avail = if show_badge {
                        (badge_left - 8.0 - title_x).max(0.0)
                    } else {
                        (head_rect.right() - title_x).max(0.0)
                    };
                    let title_used = paint_truncated_text(
                        ui.painter(),
                        title_x,
                        cy,
                        title_avail,
                        "Questions",
                        ui_font(Weight::SemiBold, 13.5),
                        p.foreground,
                    );
                    if !open && pending > 0 {
                        let preview_room = title_avail - title_used - 20.0;
                        if preview_room >= ui_row(70.0)
                            && let Some(first) = self
                                .items
                                .iter()
                                .filter(|item| item.answer.is_none())
                                .nth(self.pending_index.min(pending - 1))
                        {
                            let preview = single_line_summary(&first.question, 120);
                            if !preview.is_empty() {
                                ui.painter().circle_filled(
                                    Pos2::new(title_x + title_used + 10.0, cy),
                                    1.5,
                                    p.foreground_muted,
                                );
                                paint_truncated_text(
                                    ui.painter(),
                                    title_x + title_used + 20.0,
                                    cy,
                                    preview_room,
                                    &preview,
                                    ui_font(Weight::Regular, 12.0),
                                    p.foreground_muted,
                                );
                            }
                        }
                    }
                    if show_badge {
                        let badge_rect = Rect::from_min_max(
                            Pos2::new(badge_left, head_rect.top()),
                            Pos2::new(head_rect.right(), head_rect.bottom()),
                        );
                        let mut badge_ui = ui.new_child(
                            UiBuilder::new()
                                .max_rect(badge_rect)
                                .layout(Layout::right_to_left(Align::Center)),
                        );
                        badge(&mut badge_ui, p, badge_tone, &badge_text);
                    }

                    if !open {
                        return;
                    }

                    if pending > 0 {
                        ui.add_space(8.0);
                        self.pending_index = self.pending_index.min(pending - 1);
                        if pending > 1 && !ui.ctx().egui_wants_keyboard_input() {
                            ui.input_mut(|i| {
                                if self.pending_index + 1 < pending
                                    && i.consume_key(Modifiers::ALT, Key::ArrowRight)
                                {
                                    self.pending_index += 1;
                                } else if self.pending_index > 0
                                    && i.consume_key(Modifiers::ALT, Key::ArrowLeft)
                                {
                                    self.pending_index -= 1;
                                }
                            });
                        }
                        browse(ui, p, &mut self.pending_index, pending);
                        let item = self
                            .items
                            .iter()
                            .filter(|item| item.answer.is_none())
                            .nth(self.pending_index)
                            .expect("pending question index is in range");
                        ui.push_id(&item.id, |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt(("async_q_text", &item.id))
                                .max_height(ui_row(110.0))
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&item.question)
                                                .font(ui_font(Weight::Medium, 13.5))
                                                .color(p.foreground),
                                        )
                                        .selectable(true),
                                    );
                                });
                            ui.add_space(6.0);
                            let draft = self.drafts.entry(item.id.clone()).or_default();
                            let busy = self.sending.contains_key(&item.id);
                            let field_id = ui.make_persistent_id(("async_q_input", &item.id));
                            let frame_id = ui.make_persistent_id(("async_q_input_frame", &item.id));
                            let focused = ui.memory(|m| m.has_focus(field_id));
                            let prev_rect = ui.data(|d| d.get_temp::<Rect>(frame_id));
                            let hovered =
                                !busy && prev_rect.is_some_and(|r| ui.rect_contains_pointer(r));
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
                                        .id_salt(("async_q_input_scroll", &item.id))
                                        .max_height(ui_row(120.0))
                                        .show(ui, |ui| {
                                            ui.add_enabled(
                                                !busy,
                                                egui::TextEdit::multiline(draft)
                                                    .id(field_id)
                                                    .frame(egui::Frame::NONE)
                                                    .font(ui_font(Weight::Regular, 13.0))
                                                    .text_color(if busy {
                                                        p.foreground_muted
                                                    } else {
                                                        p.foreground
                                                    })
                                                    .desired_width(f32::INFINITY)
                                                    .desired_rows(2)
                                                    .char_limit(MAX_ANSWER_LENGTH)
                                                    .hint_text(
                                                        RichText::new("Type your answer…")
                                                            .color(p.foreground_extra_muted),
                                                    ),
                                            )
                                            .changed()
                                        })
                                        .inner
                                });
                            ui.data_mut(|d| d.insert_temp(frame_id, frame_resp.response.rect));
                            if frame_resp.inner {
                                self.errors.remove(&item.id);
                            }

                            let char_count = draft.chars().count();
                            let can_send = !busy
                                && !draft.trim().is_empty()
                                && char_count <= MAX_ANSWER_LENGTH;
                            let quick_send = can_send
                                && focused
                                && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));

                            ui.add_space(8.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::splat(8.0);
                                let label = if busy { "Sending…" } else { "Send answer" };
                                let btn = busy_button(
                                    TextButton::new(ButtonKind::Primary, label),
                                    busy,
                                )
                                .enabled(can_send)
                                .show(ui, p);
                                if can_send && (btn.clicked() || quick_send) {
                                    self.sending.insert(item.id.clone(), now);
                                    self.errors.remove(&item.id);
                                    submitted = Some(Ask::AnswerQuestion {
                                        agent_id: agent_id.clone(),
                                        question_id: item.id.clone(),
                                        answer: draft.trim().to_owned(),
                                    });
                                }
                                let send_key = if cfg!(target_os = "macos") {
                                    "⌘Enter"
                                } else {
                                    "Ctrl+Enter"
                                };
                                if pending > 1 {
                                    key_hints(ui, p, &[("Alt+←/→", "switch"), (send_key, "send")]);
                                } else {
                                    key_hints(ui, p, &[(send_key, "send")]);
                                }
                                if char_count >= 3200 {
                                    let raw_color = if char_count >= MAX_ANSWER_LENGTH {
                                        p.status_danger
                                    } else {
                                        p.status_warning
                                    };
                                    let count_color = p.status_text(raw_color, p.surface1);
                                    ui.label(
                                        RichText::new(format!(
                                            "{char_count}/{MAX_ANSWER_LENGTH}"
                                        ))
                                        .font(ui_mono(11.0))
                                        .color(count_color),
                                    );
                                }
                            });

                            if let Some(error) = self.errors.get(&item.id).cloned() {
                                ui.add_space(6.0);
                                let mut dismiss = false;
                                let notice_w = (ui.available_width() - 24.0).max(0.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if notice_w >= 24.0 {
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(notice_w, 0.0),
                                            Layout::top_down(Align::Min),
                                            |ui| {
                                                notice(
                                                    ui,
                                                    p,
                                                    Icon::CircleAlert,
                                                    Tone::Danger,
                                                    &error,
                                                );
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
                                    self.errors.remove(&item.id);
                                }
                            }
                        });
                    }

                    if answered > 0 {
                        ui.add_space(8.0);
                        let history_title = format!("Answer history ({answered})");
                        egui::CollapsingHeader::new(
                            RichText::new(history_title)
                                .font(ui_font(Weight::Medium, 12.5))
                                .color(p.foreground_muted),
                        )
                        .id_salt(("async_questions_history", &agent_id))
                        .default_open(pending == 0)
                        .icon(fold_icon(p))
                        .show(ui, |ui| {
                            ui.add_space(4.0);
                            browse(ui, p, &mut self.history_index, answered);
                            let item = self
                                .items
                                .iter()
                                .rev()
                                .filter(|item| item.answer.is_some())
                                .nth(self.history_index)
                                .expect("answered question index is in range");
                            egui::Frame::new()
                                .fill(p.surface0)
                                .stroke(Stroke::new(1.0, p.border))
                                .corner_radius(control_radius(p))
                                .inner_margin(Margin::same(8))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    egui::ScrollArea::vertical()
                                        .id_salt(&item.id)
                                        .max_height(ui_row(150.0))
                                        .show(ui, |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&item.question)
                                                        .font(ui_font(Weight::Regular, 12.5))
                                                        .color(p.foreground_muted),
                                                )
                                                .selectable(true),
                                            );
                                            ui.add_space(4.0);
                                            hairline(ui, p);
                                            ui.add_space(4.0);
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(
                                                        item.answer.as_deref().unwrap_or_default(),
                                                    )
                                                    .font(ui_font(Weight::Regular, 13.0))
                                                    .color(p.foreground),
                                                )
                                                .selectable(true),
                                            );
                                        });
                                });
                        });
                    }
                });
        });
        submitted
    }
}

fn browse(ui: &mut egui::Ui, p: &Palette, index: &mut usize, count: usize) {
    *index = (*index).min(count - 1);
    if count < 2 {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(6.0);
        if TextButton::new(ButtonKind::Ghost, "Previous")
            .icon(Icon::ChevronLeft)
            .enabled(*index > 0)
            .show(ui, p)
            .clicked()
        {
            *index -= 1;
        }
        let counter = format!("{} of {count}", *index + 1);
        let counter_font = ui_mono(11.5);
        let counter_w =
            crate::ui::widgets::cached_no_wrap_galley(ui.painter(), &counter, counter_font.clone(), p.foreground_muted)
                .size()
                .x
                .ceil();
        let (counter_rect, _) =
            ui.allocate_exact_size(Vec2::new(counter_w + 4.0, ui_row(CONTROL_HEIGHT)), Sense::hover());
        paint_cached_text(
            ui.painter(),
            counter_rect.center(),
            Align2::CENTER_CENTER,
            &counter,
            counter_font,
            p.foreground_muted,
        );
        if TextButton::new(ButtonKind::Ghost, "Next")
            .enabled(*index + 1 < count)
            .show(ui, p)
            .clicked()
        {
            *index += 1;
        }
    });
    ui.add_space(4.0);
}

pub(super) fn show(ui: &mut egui::Ui, state: &mut AppState, p: &Palette) {
    if !matches!(&state.connection, ConnectionState::Connected(info) if info.features.async_questions)
    {
        return;
    }
    let queue = &mut state.question_queue;
    if queue.agent != state.selected_agent_id {
        queue.reset();
        queue.agent.clone_from(&state.selected_agent_id);
    }
    if queue.agent.is_none() {
        return;
    }
    let now = ui.input(|input| input.time);
    let refresh = queue.refresh(now);
    let submitted = if !state.question_queue.items.is_empty() {
        let column = composer_column(ui, state);
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(column)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_width(column.width());
                let res = state.question_queue.render(ui, p, now);
                ui.add_space(4.0);
                res
            },
        )
        .inner
    } else {
        None
    };
    ui.ctx()
        .request_repaint_after(Duration::from_secs_f64(REFRESH_SECONDS));
    for request in [refresh, submitted].into_iter().flatten() {
        state.ask(request);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manager_answers_a_listed_question_once() {
        let mut queue = QuestionQueue { agent: Some("a".into()), ..Default::default() };
        assert!(queue.manager_list("a").is_none());
        queue.listed(0, Ok(json!({"items":[{"id":"q","question":"Which?"},{"id":"old","question":"Done?","answer":"Yes"}]})));
        assert_eq!(queue.manager_list("a").unwrap(), json!([{"id":"q","question":"Which?"}]));
        assert!(queue.manager_list("b").is_none());
        for (agent, id, text) in [("b", "q", "This"), ("a", "old", "This"), ("a", "q", " ")] {
            assert!(queue.manager_answer(agent, id, text, 1.0).is_err());
        }
        assert!(matches!(queue.manager_answer("a", "q", " This ", 1.0), Ok(Ask::AnswerQuestion { answer, .. }) if answer == "This"));
        assert!(queue.manager_answer("a", "q", "This", 2.0).is_err());
    }

    #[test]
    fn answers_the_clicked_card_and_keeps_the_earlier_question_pending() {
        let mut queue = QuestionQueue {
            agent: Some("agent".into()),
            items: vec![
                Question {
                    id: "first".into(),
                    question: "First\nline".into(),
                    answer: None,
                },
                Question {
                    id: "second".into(),
                    question: "Second question".into(),
                    answer: None,
                },
            ],
            pending_index: 1,
            drafts: HashMap::from([("second".into(), "Line one\nLine two".into())]),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0));
        let palette =
            crate::theme_list::ThemeRef::Builtin(crate::theme::ThemeKind::default()).palette();
        let mut run = |events| {
            let mut request = None;
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| request = queue.render(ui, &palette, 1.0),
            );
            frame.textures_delta.clear();
            (frame.shapes, request)
        };
        run(vec![]);
        let (shapes, _) = run(vec![]);
        let position = shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Send answer" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .last()
            .expect("answer button");
        let click = |pressed| egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        run(vec![egui::Event::PointerMoved(position), click(true)]);
        let (_, submitted) = run(vec![click(false)]);
        let Some(Ask::AnswerQuestion {
            agent_id,
            question_id,
            answer,
        }) = submitted
        else {
            panic!("expected an answer request");
        };
        assert_eq!(question_id, "second");
        assert_eq!(answer, "Line one\nLine two");

        queue.answered(&agent_id, &question_id, answer, Ok(json!({})));
        assert_eq!(queue.items[0].answer, None);
        assert_eq!(queue.items[1].answer.as_deref(), Some("Line one\nLine two"));
    }

    #[test]
    fn ignores_a_stale_list_after_switching_agents() {
        let mut queue = QuestionQueue {
            agent: Some("first".into()),
            ..Default::default()
        };
        let Ask::ListQuestions { generation, .. } = queue.refresh(0.0).unwrap() else {
            unreachable!();
        };
        queue.reset();
        queue.agent = Some("second".into());
        queue.listed(
            generation,
            Ok(json!({ "items": [
                { "id": "old", "question": "Old question", "answer": null }
            ]})),
        );
        assert!(queue.items.is_empty());
    }

    #[test]
    fn alt_arrows_switch_pending_questions() {
        let mut queue = QuestionQueue {
            agent: Some("agent".into()),
            items: vec![
                Question { id: "q1".into(), question: "First?".into(), answer: None },
                Question { id: "q2".into(), question: "Second?".into(), answer: None },
            ],
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0));
        let palette =
            crate::theme_list::ThemeRef::Builtin(crate::theme::ThemeKind::default()).palette();
        let press = |key| egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::ALT,
            }],
            ..Default::default()
        };

        let mut frame = ctx.run_ui(press(Key::ArrowRight), |ui| {
            let _ = queue.render(ui, &palette, 1.0);
        });
        frame.textures_delta.clear();
        assert_eq!(queue.pending_index, 1);

        let mut frame = ctx.run_ui(press(Key::ArrowLeft), |ui| {
            let _ = queue.render(ui, &palette, 2.0);
        });
        frame.textures_delta.clear();
        assert_eq!(queue.pending_index, 0);
    }

    #[test]
    fn timed_out_answer_clears_sending_and_records_error() {
        let mut queue = QuestionQueue {
            agent: Some("agent".into()),
            items: vec![Question {
                id: "q1".into(),
                question: "Confirm?".into(),
                answer: None,
            }],
            sending: HashMap::from([("q1".into(), 1.0)]),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(480.0, 320.0));
        let palette =
            crate::theme_list::ThemeRef::Builtin(crate::theme::ThemeKind::default()).palette();
        let mut frame = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let _ = queue.render(ui, &palette, 1.0 + REQUEST_TIMEOUT + 0.5);
            },
        );
        frame.textures_delta.clear();
        assert!(!queue.sending.contains_key("q1"));
        assert_eq!(
            queue.errors.get("q1").map(String::as_str),
            Some("The daemon did not confirm the answer.")
        );
    }

    #[test]
    fn alt_left_clamps_stale_pending_index_before_stepping() {
        let mut queue = QuestionQueue {
            agent: Some("agent".into()),
            items: vec![
                Question { id: "q1".into(), question: "First?".into(), answer: None },
                Question { id: "q2".into(), question: "Second?".into(), answer: None },
            ],
            // Stale out-of-bounds index (e.g., third question was just answered).
            pending_index: 2,
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(480.0, 320.0));
        let palette =
            crate::theme_list::ThemeRef::Builtin(crate::theme::ThemeKind::default()).palette();
        let mut frame = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::Key {
                    key: Key::ArrowLeft,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::ALT,
                }],
                ..Default::default()
            },
            |ui| {
                let _ = queue.render(ui, &palette, 1.0);
            },
        );
        frame.textures_delta.clear();
        assert_eq!(queue.pending_index, 0);
    }
}
