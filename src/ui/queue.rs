//! The messages that wait for an agent, in a card above the message box.

use crate::display::{provider_name, single_line_summary};
use crate::icons::Icon;
use crate::queue::{QueuedMessage, SendState};
use crate::state::AppState;
use crate::theme::{Palette, ui_font, ui_px, ui_row};
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, IconButton, TextButton, cached_no_wrap_galley, confirm_removal,
    elided_galley, paint_focus_ring, paint_hairline, paint_hover, paint_icon, paint_selection,
    paint_spinner, paint_truncated_text, row_galley_top, selected_fill, text_tooltip, tooltip,
};
use egui::{Align, CornerRadius, Layout, Pos2, Rect, Sense, Stroke, Ui, UiBuilder, Vec2};
use fastframe_fonts::Weight;

/// The longest list before it scrolls, in a window `window` high. A low one keeps room for the
/// conversation above the message box.
fn list_height(window: f32) -> f32 {
    ((window - 290.0) * 0.4).clamp(96.0, 240.0)
}

const PAD_X: f32 = 12.0;
const PAD_Y: f32 = 8.0;
/// Above this count, use fixed-height virtualized rows so rendering scales with visible rows.
const VIRTUALIZE_THRESHOLD: usize = 20;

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

enum Action {
    Send(String),
    Edit(String),
    Remove(String),
}

/// What is known about a message besides its text.
fn details(state: &AppState, item: &QueuedMessage) -> String {
    let mut parts: Vec<String> = state.queued_sender(&item.sender).into_iter().collect();
    match item.attachments.len() {
        0 => {}
        1 => parts.push("1 attachment".to_owned()),
        n => parts.push(format!("{n} attachments")),
    }
    if let Some(switch) = &item.provider_switch {
        parts.push(format!("Switches to {}", provider_name(&state.providers, &switch.provider)));
    }
    parts.join(" · ")
}

fn headline(count: usize, held: bool) -> String {
    let (noun, verb) = if count == 1 { ("message", "waits") } else { ("messages", "wait") };
    let until = if held { "until you send another" } else { "for this turn to end" };
    format!("{count} {noun} {verb} {until}")
}

fn queue_label(count: usize, held: bool, sending: bool) -> String {
    if sending {
        "Sending".to_owned()
    } else if held {
        format!("{count} on hold")
    } else {
        format!("{count} queued")
    }
}

fn queue_header(ui: &mut Ui, state: &AppState, p: &Palette) -> bool {
    let queue = &state.queue;
    let first = queue.items.iter().find(|item| item.state == SendState::Dispatching)
        .unwrap_or(&queue.items[0]);
    let sending = first.state == SendState::Dispatching;
    let id = ui.scope_id().with(("queue-fold", &queue.agent_id));
    let mut folded = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let (head, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(36.0)), Sense::hover());
    let response = ui.interact(head, id, Sense::click());
    if response.clicked() {
        folded = !folded;
        ui.data_mut(|d| d.insert_temp(id, folded));
    }
    let action = if folded { "Expand queue" } else { "Collapse queue" };
    let status = queue_label(queue.items.len(), queue.held, sending);
    let explanation = if sending {
        "Sending the next message".to_owned()
    } else {
        headline(queue.items.len(), queue.held)
    };
    response.widget_info(|| egui::WidgetInfo::labeled(
        egui::Role::Button, ui.is_enabled(), format!("{action}. {explanation}"),
    ));
    let hot = response.hovered() || response.has_focus();
    let head_inner = head.shrink(2.0);
    let head_radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(3)
    } else {
        CornerRadius::same(9)
    };
    paint_hover(ui, p, response.id, head_inner, head_radius, hot);
    paint_focus_ring(ui, p, head_inner, &response);
    tooltip(response.on_hover_cursor(egui::CursorIcon::PointingHand), p, &explanation, None);

    let cy = head.center().y;
    let x = head.left() + PAD_X + 7.0;
    let right = head.right() - PAD_X - 7.0;
    let icon = if folded { Icon::ChevronRight } else { Icon::ChevronDown };
    paint_icon(
        ui,
        icon,
        Pos2::new(right, cy),
        14.0,
        if hot { p.foreground } else { p.foreground_muted },
    );
    if sending {
        paint_spinner(
            ui.painter(),
            Pos2::new(x, cy),
            6.0,
            p.status_text(p.dot_running, p.surface1),
            ui.input(|i| i.time),
        );
    } else if queue.held {
        paint_icon(
            ui,
            Icon::CirclePause,
            Pos2::new(x, cy),
            16.0,
            p.status_text(p.status_warning, p.surface1),
        );
    } else {
        paint_icon(
            ui,
            Icon::Hourglass,
            Pos2::new(x, cy),
            14.0,
            p.status_text(p.dot_running, p.surface1),
        );
    }
    let left = x + 15.0;
    let available = (right - 15.0 - left).max(0.0);
    let used = paint_truncated_text(ui.painter(), left, cy, available, &status,
        ui_font(Weight::SemiBold, 13.0), p.foreground);
    let room = available - used - 20.0;
    if room >= ui_row(70.0) {
        let hint = if queue.held && !sending {
            "Send a message to resume".to_owned()
        } else if folded {
            let preview = single_line_summary(&first.text, 120);
            if preview.is_empty() { details(state, first) } else { preview }
        } else if sending {
            let waiting = queue.items.len().saturating_sub(1);
            if waiting > 0 {
                format!("{waiting} waiting")
            } else {
                String::new()
            }
        } else {
            "After this turn".to_owned()
        };
        if !hint.is_empty() {
            ui.painter().circle_filled(Pos2::new(left + used + 10.0, cy), 1.5, p.foreground_muted);
            paint_truncated_text(ui.painter(), left + used + 20.0, cy, room, &hint,
                ui_font(Weight::Regular, 12.0), p.foreground_muted);
        }
    }
    folded
}

fn virtual_row_height() -> f32 {
    let text_two_lines = crate::markdown::line_height(ui_px(13.0), 1.4) * 2.0;
    (text_two_lines + ui_row(18.0) + 2.0 * PAD_Y).ceil()
}

pub fn show_queue(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let shown = state.selected_agent_id.as_deref() == Some(state.queue.agent_id.as_str());
    if state.queue.items.is_empty() || !shown {
        return;
    }
    let mut action = None;
    egui::Frame::new()
        .fill(p.surface1)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(card_radius(p))
        .show(ui, |ui| {
            let width = ui.available_width();
            ui.set_width(width);
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            if queue_header(ui, state, p) {
                return;
            }
            let scroll = egui::ScrollArea::vertical()
                .id_salt(("queue_scroll", &state.queue.agent_id))
                .max_height(list_height(ui.ctx().content_rect().height()));
            if state.queue.items.len() > VIRTUALIZE_THRESHOLD {
                let row_h = virtual_row_height();
                scroll.show_rows(ui, row_h, state.queue.items.len(), |ui, visible| {
                    for index in visible {
                        let item = &state.queue.items[index];
                        let act = show_message(ui, state, p, item, index, Some(row_h));
                        action = action.take().or(act);
                    }
                });
            } else {
                scroll.show(ui, |ui| {
                    for (index, item) in state.queue.items.iter().enumerate() {
                        let act = show_message(ui, state, p, item, index, None);
                        action = action.take().or(act);
                    }
                });
            }
        });
    ui.add_space(8.0);
    match action {
        Some(Action::Send(id)) => state.send_queued(&id),
        Some(Action::Edit(id)) => state.withdraw_queued(&id, true),
        Some(Action::Remove(id)) => state.withdraw_queued(&id, false),
        None => {}
    }
}

fn show_message(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    item: &QueuedMessage,
    index: usize,
    fixed_height: Option<f32>,
) -> Option<Action> {
    let id = ui.scope_id().with(("queued", &item.id));
    let removing = id.with("removing");
    let busy_or_sending =
        item.state == SendState::Dispatching || state.queue.busy.contains(&item.id);
    if busy_or_sending {
        ui.data_mut(|d| d.remove::<bool>(removing));
    }
    let asks = !busy_or_sending && ui.data(|d| d.get_temp::<bool>(removing)).unwrap_or(false);
    // Its attachments would be lost.
    let editable = item.attachments.is_empty() && state.queued_sender(&item.sender).is_none();
    let width = ui.available_width();
    let small = ui_font(Weight::Regular, 12.0);
    let buttons_w = if asks {
        let remove_w = TextButton::new(ButtonKind::Danger, "Remove").width(ui);
        let keep_w = TextButton::new(ButtonKind::Secondary, "Keep").width(ui);
        (remove_w + 6.0 + keep_w + 12.0).min((width - 2.0 * PAD_X).max(0.0))
    } else if item.state == SendState::Dispatching {
        let label_w = cached_no_wrap_galley(ui.painter(), "Sending", small.clone(), p.foreground_muted)
            .size()
            .x;
        label_w + 34.0
    } else if busy_or_sending {
        32.0
    } else if editable {
        3.0 * 26.0 + 10.0
    } else {
        2.0 * 26.0 + 10.0
    };
    let room = (width - 2.0 * PAD_X - buttons_w).max(0.0);
    let gutter_w = if state.queue.items.len() >= 100 {
        ui_row(34.0)
    } else {
        ui_row(28.0)
    };
    let gutter = if state.queue.items.len() > 1 && room >= ui_row(150.0) {
        gutter_w
    } else {
        0.0
    };
    let text_w = (room - gutter).max(1.0);

    let row_p = &p.when_selected(asks);
    let font = ui_font(Weight::Regular, 13.0);
    let trimmed = item.text.trim();
    let text = if trimmed.is_empty() { "No text" } else { trimmed };
    let color = if trimmed.is_empty() { row_p.foreground_muted } else { row_p.foreground };
    let format = egui::TextFormat {
        line_height: Some(crate::markdown::line_height(font.size, 1.4)),
        font_id: font,
        color,
        ..Default::default()
    };
    // Blank lines would use up the preview.
    let lines: Vec<&str> = text.lines().map(str::trim_end).filter(|line| !line.is_empty()).take(3).collect();
    let mut job = egui::text::LayoutJob::single_section(lines.join("\n"), format);
    job.wrap.max_width = text_w;
    job.wrap.max_rows = 2;
    let galley = elided_galley(ui.painter(), job);
    let details = details(state, item);
    let details_h = if details.is_empty() { 0.0 } else { ui_row(18.0) };
    let min_content_h = if asks { ui_row(CONTROL_HEIGHT) } else { ui_row(24.0) };
    let natural_h = (galley.size().y + details_h).max(min_content_h) + 2.0 * PAD_Y;
    let height = fixed_height.unwrap_or_else(|| natural_h.ceil());
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    paint_hairline(ui, p, rect.with_max_y(rect.top() + 1.0));
    if asks {
        paint_selection(
            ui.painter(),
            p,
            rect.shrink2(Vec2::new(4.0, 2.0)),
            control_radius(p).nw,
            selected_fill(p),
        );
    }

    let block = galley.size().y + details_h;
    let top = (rect.center().y - block * 0.5).round();
    if gutter > 0.0 {
        let number = (index + 1).to_string();
        let num_color = if index == 0 { row_p.foreground } else { row_p.foreground_muted };
        let label = cached_no_wrap_galley(ui.painter(), &number, ui_font(Weight::Medium, 12.0), num_color);
        let x = (rect.left() + PAD_X + gutter - 10.0 - label.size().x).max(rect.left() + PAD_X);
        let first_line_h = galley.rows.first().map_or(ui_row(18.0), |row| row.size.y);
        let y = row_galley_top(ui.painter(), top + first_line_h * 0.5, &label);
        ui.painter().galley(Pos2::new(x, y), label, num_color);
    }
    let left = rect.left() + PAD_X + gutter;
    if text_w >= 16.0 {
        ui.painter().galley(Pos2::new(left, top), galley.clone(), color);
        if !trimmed.is_empty() && (galley.elided || trimmed.lines().count() > 2) {
            let text_rect = Rect::from_min_size(Pos2::new(left, top), Vec2::new(text_w, galley.size().y));
            let tip_resp = ui.interact(text_rect, id.with("tip"), Sense::hover());
            text_tooltip(tip_resp, p, trimmed, ui_font(Weight::Regular, 12.0));
        }
        if !details.is_empty() {
            let cy = top + galley.size().y + details_h * 0.5 + 1.0;
            paint_truncated_text(
                ui.painter(),
                left,
                cy,
                text_w,
                &details,
                small.clone(),
                row_p.foreground_muted,
            );
            let full_details_w =
                cached_no_wrap_galley(ui.painter(), &details, small.clone(), row_p.foreground_muted)
                    .size()
                    .x;
            if full_details_w > text_w {
                let details_rect = Rect::from_min_size(
                    Pos2::new(left, top + galley.size().y),
                    Vec2::new(text_w, details_h),
                );
                let tip_resp = ui.interact(details_rect, id.with("details_tip"), Sense::hover());
                text_tooltip(tip_resp, p, &details, ui_font(Weight::Regular, 12.0));
            }
        }
    }

    let right = rect.right() - PAD_X + 4.0;
    let cy = rect.center().y;
    if busy_or_sending {
        let spinner_color = if item.state == SendState::Dispatching {
            p.status_text(p.dot_running, p.surface1)
        } else {
            p.foreground_muted
        };
        paint_spinner(ui.painter(), Pos2::new(right - 12.0, cy), 6.0, spinner_color, ui.input(|i| i.time));
        if item.state == SendState::Dispatching {
            let label = cached_no_wrap_galley(ui.painter(), "Sending", small, p.foreground_muted);
            let at = Pos2::new(right - 26.0 - label.size().x, row_galley_top(ui.painter(), cy, &label));
            ui.painter().galley(at, label, p.foreground_muted);
        }
        return None;
    }
    if asks {
        let min_x = (right - buttons_w).max(rect.left() + PAD_X);
        let max_x = (right - 4.0).max(min_x);
        let area = Rect::from_min_max(Pos2::new(min_x, rect.top()), Pos2::new(max_x, rect.bottom()));
        let layout = Layout::right_to_left(Align::Center);
        let mut child = ui.new_child(UiBuilder::new().max_rect(area).layout(layout));
        let answer = confirm_removal(&mut child, p, "Remove");
        if answer.is_some() {
            ui.data_mut(|d| d.remove::<bool>(removing));
        }
        return answer.filter(|yes| *yes).map(|_| Action::Remove(item.id.clone()));
    }
    let button = |icon, tip, at: f32, salt: &str| {
        IconButton::new(icon, tip).small().show_at(ui, p, Pos2::new(right - 12.0 - at * 26.0, cy), id.with(salt))
    };
    if IconButton::new(Icon::Trash, "Remove queued message")
        .small()
        .danger()
        .show_at(ui, p, Pos2::new(right - 12.0, cy), id.with("remove"))
        .clicked()
    {
        ui.data_mut(|d| d.insert_temp(removing, true));
    }
    if editable && button(Icon::Pencil, "Edit in the message box", 1.0, "edit").clicked() {
        return Some(Action::Edit(item.id.clone()));
    }
    let at = if editable { 2.0 } else { 1.0 };
    button(Icon::ArrowUp, "Send now", at, "send").clicked().then(|| Action::Send(item.id.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_is_local_to_the_agent() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        egui_extras::install_image_loaders(&ctx);
        fastframe_icons::install::<Icon>(&ctx);
        state.queue.items.push(QueuedMessage {
            id: "one".into(),
            seq: 1,
            text: "Check the build".into(),
            attachments: Vec::new(),
            sender: crate::queue::Sender::User,
            state: SendState::Queued,
            provider_switch: None,
        });
        let mut render = |agent: &str, fold: bool| {
            state.queue.agent_id = agent.to_owned();
            let mut folded = false;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                ui.set_width(280.0);
                if fold {
                    let id = ui.scope_id().with(("queue-fold", &state.queue.agent_id));
                    ui.data_mut(|d| d.insert_temp(id, true));
                }
                folded = queue_header(ui, &state, &state.palette);
            });
            output.textures_delta.clear();
            folded
        };
        assert!(render("first", true));
        assert!(!render("second", false));
        assert!(render("first", false));
    }

    #[test]
    fn a_long_queue_leaves_room_for_the_conversation_in_a_low_window() {
        assert_eq!(list_height(1036.0), 240.0);
        // 1080p at 150%.
        assert!((150.0..170.0).contains(&list_height(691.0)));
        assert_eq!(list_height(400.0), 96.0);
    }

    #[test]
    fn queue_status_distinguishes_sending_from_waiting() {
        assert_eq!(queue_label(1, false, false), "1 queued");
        assert_eq!(queue_label(32, true, false), "32 on hold");
        assert_eq!(queue_label(3, false, true), "Sending");
    }

    #[test]
    fn the_headline_counts_and_says_what_is_waited_for() {
        assert_eq!(headline(1, false), "1 message waits for this turn to end");
        assert_eq!(headline(3, true), "3 messages wait until you send another");
    }

    #[test]
    fn large_queues_virtualize_to_visible_rows() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        egui_extras::install_image_loaders(&ctx);
        fastframe_icons::install::<Icon>(&ctx);
        let agent_id = state.selected_agent_id.clone().unwrap();
        state.queue.agent_id = agent_id;
        for i in 0..200 {
            state.queue.items.push(QueuedMessage {
                id: format!("msg-{i}"),
                seq: i as u64,
                text: format!("Queued body {i}"),
                attachments: Vec::new(),
                sender: crate::queue::Sender::User,
                state: SendState::Queued,
                provider_switch: None,
            });
        }
        let palette = state.palette;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 600.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                ui.set_width(420.0);
                show_queue(ui, &mut state, &palette);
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
        assert!(texts.iter().any(|t| t.contains("Queued body 0")));
        assert!(!texts.iter().any(|t| t.contains("Queued body 199")));
    }

    #[test]
    fn sending_header_shows_remaining_waiting_count() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        egui_extras::install_image_loaders(&ctx);
        fastframe_icons::install::<Icon>(&ctx);
        let agent_id = state.selected_agent_id.clone().unwrap();
        state.queue.agent_id = agent_id;
        state.queue.items.push(QueuedMessage {
            id: "msg-0".into(),
            seq: 1,
            text: "First".into(),
            attachments: Vec::new(),
            sender: crate::queue::Sender::User,
            state: SendState::Dispatching,
            provider_switch: None,
        });
        state.queue.items.push(QueuedMessage {
            id: "msg-1".into(),
            seq: 2,
            text: "Second".into(),
            attachments: Vec::new(),
            sender: crate::queue::Sender::User,
            state: SendState::Queued,
            provider_switch: None,
        });
        let palette = state.palette;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(480.0, 320.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                ui.set_width(420.0);
                show_queue(ui, &mut state, &palette);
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
        assert!(texts.iter().any(|t| t == "Sending"));
        assert!(texts.iter().any(|t| t == "1 waiting"));
    }
}
