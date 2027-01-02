use crate::config::{AppConfig, SendBehavior, SendShortcut};
use crate::icons::Icon;
use crate::session::{kept_scroll, restore_focus};
use crate::state::{AppState, ConnectionState};
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::widgets::{
    ScrollKey, message_box_height, message_editor_for_chat, paint_icon, paint_truncated_text,
    text_tooltip,
};
use egui::{Align, Key, Modifiers, Pos2, Sense, Ui, Vec2};
use fastframe_fonts::Weight;

/// Whether the shortcut that sends a message was pressed. Takes the key.
pub fn take_send_key(ui: &Ui, shortcut: SendShortcut) -> bool {
    ui.input_mut(|i| match shortcut {
        SendShortcut::Enter => take_enter(&mut i.events, |m| !(m.shift || m.command || m.alt)),
        SendShortcut::ModEnter => take_enter(&mut i.events, |m| m.command),
    })
}

/// Consumes send shortcut and returns its send behavior.
fn take_send_keys(ui: &Ui, config: &AppConfig) -> Option<SendBehavior> {
    let behavior = config.send_behavior;
    if take_send_key(ui, config.send_shortcut) {
        return Some(behavior);
    }
    let alternate = config.send_shortcut == SendShortcut::Enter
        && ui.input_mut(|i| take_enter(&mut i.events, |m| m.command && !m.shift && !m.alt));
    alternate.then(|| behavior.alternate())
}

/// Persistent widget ID of the conversation composer text editor.
pub fn composer_id() -> egui::Id {
    egui::Id::unique("hexu_composer_textarea")
}

/// Alias expansion preview above composer.
pub fn show_alias_preview(ui: &mut Ui, p: &Palette, preview: &Result<String, String>) {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(28.0)), Sense::hover());
    let (icon, tint, text) = match preview {
        Ok(text) => (Icon::SquareSlash, p.foreground_muted, text),
        Err(error) => (Icon::CircleAlert, p.status_danger, error),
    };
    let cy = rect.center().y - 2.0;
    paint_icon(ui, icon, Pos2::new(rect.left() + 22.0, cy), 14.0, tint);
    let masked = crate::secret_mask::mask(text);
    let text = masked.as_deref().unwrap_or(text);
    let line = crate::display::single_line_summary(text, 400);
    paint_truncated_text(
        ui.painter(),
        rect.left() + 36.0,
        cy,
        rect.width() - 52.0,
        &line,
        ui_font(Weight::Regular, 12.0),
        tint,
    );
    text_tooltip(resp, p, text, ui_font(Weight::Regular, 12.0));
}

/// Takes a plain key press out of `events` when `wanted` accepts the modifiers it was pressed with.
pub fn take_key(events: &mut Vec<egui::Event>, key: Key, wanted: impl Fn(Modifiers) -> bool) -> bool {
    let before = events.len();
    events.retain(|event| {
        !matches!(
            event,
            egui::Event::Key { key: k, pressed: true, modifiers, .. } if *k == key && wanted(*modifiers)
        )
    });
    events.len() != before
}

/// Takes a press of Enter out of `events` when `wanted` accepts the modifiers it was pressed with.
/// Those of the whole frame may have changed since.
pub fn take_enter(events: &mut Vec<egui::Event>, wanted: impl Fn(Modifiers) -> bool) -> bool {
    take_key(events, Key::Enter, wanted)
}

pub fn cursor_char_index(ctx: &egui::Context, id: egui::Id) -> Option<usize> {
    egui::TextEdit::load_state(ctx, id)
        .and_then(|s| s.cursor.char_range())
        .map(|r| r.primary.index.into())
}

/// Selects all of the `text` in the field `id`, which was already shown once.
pub fn select_all(ctx: &egui::Context, id: egui::Id, text: &str) {
    let mut edit = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    let end = egui::text::CCursor::new(text.chars().count());
    edit.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::default(), end)));
    egui::TextEdit::store_state(ctx, id, edit);
}

pub fn set_cursor_to_end(ctx: &egui::Context, id: egui::Id, text: &str) {
    if egui::TextEdit::load_state(ctx, id).is_some() {
        set_cursor(ctx, id, text.chars().count());
    }
}

/// Puts the cursor of a text field after `chars` characters.
pub fn set_cursor(ctx: &egui::Context, id: egui::Id, chars: usize) {
    let mut edit_state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    let at = egui::text::CCursorRange::one(egui::text::CCursor::new(chars));
    edit_state.cursor.set_char_range(Some(at));
    edit_state.store(ctx, id);
}

fn cursor_on_first_line(text: &str, cursor: Option<usize>) -> bool {
    match (text.find('\n'), cursor) {
        (None, _) => true,
        (Some(nl_byte), Some(char_idx)) => char_idx <= text[..nl_byte].chars().count(),
        (Some(_), None) => text.is_empty(),
    }
}

fn cursor_on_last_line(text: &str, cursor: Option<usize>) -> bool {
    match (text.rfind('\n'), cursor) {
        (None, _) => true,
        (Some(nl_byte), Some(char_idx)) => char_idx > text[..nl_byte].chars().count(),
        (Some(_), None) => true,
    }
}

/// Steps through sent message history when ArrowUp/ArrowDown is pressed at the edge of the editor.
/// Returns `true` if the composer text was replaced from history.
fn handle_history_keys(
    ui: &mut Ui,
    state: &mut AppState,
    id: egui::Id,
    is_focused: bool,
    agent_id: &str,
) -> bool {
    if !is_focused {
        return false;
    }
    let has_arrow = ui.input(|i| {
        i.events.iter().any(|e| {
            matches!(
                e,
                egui::Event::Key {
                    key: Key::ArrowUp | Key::ArrowDown,
                    pressed: true,
                    ..
                }
            )
        })
    });
    if !has_arrow {
        return false;
    }
    let plain = |m: Modifiers| !(m.shift || m.command || m.alt || m.ctrl);
    let cursor = cursor_char_index(ui.ctx(), id);
    let can_up = state.composer_text.is_empty()
        || state.history_cursor.is_some()
        || cursor_on_first_line(&state.composer_text, cursor);
    let can_down = state.history_cursor.is_some()
        && (state.composer_text.is_empty() || cursor_on_last_line(&state.composer_text, cursor));

    let pressed = |key| {
        ui.input(|input| {
            input.events.iter().any(|event| {
                matches!(event, egui::Event::Key {
                    key: pressed_key, pressed: true, modifiers, ..
                } if *pressed_key == key && plain(*modifiers))
            })
        })
    };
    let up = can_up && pressed(Key::ArrowUp);
    let down = !up && can_down && pressed(Key::ArrowDown);
    if !(up || down) || !state.recall_prompt(agent_id, up) {
        return false;
    }
    let key = if up { Key::ArrowUp } else { Key::ArrowDown };
    ui.input_mut(|i| take_key(&mut i.events, key, plain));
    set_cursor_to_end(ui.ctx(), id, &state.composer_text);
    true
}

fn message_hint<'a>(
    state: &AppState,
    mut hint: std::borrow::Cow<'a, str>,
    has_images: bool,
) -> std::borrow::Cow<'a, str> {
    if crate::dictation::CAPTURE_AVAILABLE
        && matches!(state.connection, ConnectionState::Connected(_))
        && !has_images
        && !state.dictation.is_active()
        && !state.vibe.active
        && state.setup.is_none()
    {
        hint.to_mut().push_str(" (hold Space to dictate)");
    }
    hint
}

/// The message editor. Returns how to send the message if a send shortcut was pressed.
pub(super) fn show_text(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    id: egui::Id,
    is_focused: bool,
    target: super::input::Target<'_>,
    broadcast_count: usize,
) -> Option<SendBehavior> {
    let agent_id = target.agent_id();
    if is_focused {
        target.completions().take_keys(ui, state, id, |s| target.text(s));
    }
    let send = if !is_focused {
        None
    } else if agent_id.is_some() {
        take_send_keys(ui, &state.config)
    } else {
        take_send_key(ui, state.config.send_shortcut).then_some(state.config.send_behavior)
    };
    let stepped_history = agent_id.is_some_and(|agent| handle_history_keys(ui, state, id, is_focused, agent));
    if agent_id.is_some() && is_focused && state.composer_text.is_empty() {
        if ui.input(|i| i.key_pressed(Key::Home)) {
            ScrollKey::End(-1.0).set(ui.ctx());
        } else if ui.input(|i| i.key_pressed(Key::End)) {
            ScrollKey::End(1.0).set(ui.ctx());
        }
    }
    let font = egui::FontId::proportional(state.config.content_font_size);
    let max_height = message_box_height(ui, font.size);
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(6, 0))
        .show(ui, |ui| {
            restore_focus(ui.ctx(), id);
            let area = egui::ScrollArea::vertical().max_height(max_height);
            let hint: std::borrow::Cow<'_, str> = if broadcast_count > 1 {
                format!("Send to {broadcast_count} tabs at once").into()
            } else if agent_id.is_some() && state.viewing_provider_subagent.is_some() {
                "Message the main agent".into()
            } else if state.is_split()
                && let Some(entry) = agent_id.and_then(|id| state.agents.get(id))
            {
                format!("Message {}", entry.snapshot.display_title()).into()
            } else {
                "Message the agent".into()
            };
            let has_images = !target.images(state).is_empty();
            let hint = message_hint(state, hint, has_images);
            let scroll = if agent_id.is_some() { "composer" } else { "new_agent_composer" };
            kept_scroll(ui, scroll, area, |ui, area| {
                area.show(ui, |ui| {
                    let to_end = std::mem::take(&mut state.cursor_to_end);
                    if to_end {
                        set_cursor_to_end(ui.ctx(), id, target.text(state));
                    }
                    let next_image_id = state.next_pasted_image_id;
                    let (resp, images) = message_editor_for_chat(
                        ui,
                        p,
                        target.text(state),
                        id,
                        font,
                        &hint,
                        2,
                        next_image_id,
                    );
                    if !images.is_empty() {
                        state.paste_images(images);
                    }
                    if to_end {
                        resp.scroll_to_me(Some(Align::BOTTOM));
                    }
                    if agent_id.is_some() && resp.changed() && !stepped_history {
                        state.history_cursor = None;
                    }
                    if state.focus_composer {
                        resp.request_focus();
                        state.focus_composer = false;
                    }
                })
            });
        });
    send
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_counts_with_the_modifiers_it_was_pressed_with() {
        let press = |modifiers| egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let plain = |m: Modifiers| !(m.shift || m.command || m.alt);
        let mut events = vec![press(Modifiers::SHIFT)];
        assert!(!take_enter(&mut events, plain));
        assert_eq!(events.len(), 1);
        events.push(press(Modifiers::NONE));
        assert!(take_enter(&mut events, plain));
        assert_eq!(events, [press(Modifiers::SHIFT)]);
    }

    #[test]
    fn ctrl_enter_does_the_other_thing_where_enter_sends() {
        let press = |modifiers, config: &AppConfig| {
            let key = egui::Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers };
            let input = egui::RawInput { events: vec![key], ..Default::default() };
            let mut sent = None;
            let output = egui::Context::default().run_ui(input, |ui| sent = take_send_keys(ui, config));
            output.drop_without_applying_deltas();
            sent
        };
        let mut config = AppConfig::default();
        assert_eq!(press(Modifiers::NONE, &config), Some(SendBehavior::Steer));
        assert_eq!(press(Modifiers::CTRL | Modifiers::COMMAND, &config), Some(SendBehavior::Queue));
        assert_eq!(press(Modifiers::SHIFT, &config), None);
        config.send_behavior = SendBehavior::Queue;
        assert_eq!(press(Modifiers::CTRL | Modifiers::COMMAND, &config), Some(SendBehavior::Steer));
        config.send_shortcut = SendShortcut::ModEnter;
        assert_eq!(press(Modifiers::CTRL | Modifiers::COMMAND, &config), Some(SendBehavior::Queue));
        assert_eq!(press(Modifiers::NONE, &config), None);
    }

    #[test]
    fn history_edge_detection_respects_multiline_cursor() {
        assert!(cursor_on_first_line("single line", Some(5)));
        assert!(cursor_on_last_line("single line", Some(5)));
        assert!(cursor_on_first_line("first\nsecond", Some(3)));
        assert!(!cursor_on_first_line("first\nsecond", Some(7)));
        assert!(!cursor_on_last_line("first\nsecond", Some(3)));
        assert!(cursor_on_last_line("first\nsecond", Some(7)));
    }
}
