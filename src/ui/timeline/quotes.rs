use crate::icons::Icon;
use crate::theme::Palette;
use crate::ui::widgets::IconButton;
use egui::{Pos2, Rect, Response, Ui};
use std::sync::Arc;

#[derive(Clone, Default)]
pub(super) struct AssistantQuote {
    row: Option<egui::Id>,
    text: Option<Arc<str>>,
    press: Option<Pos2>,
    made_selection: bool,
    pointer_row: Option<egui::Id>,
    pointer_agent: Option<Arc<str>>,
    agent: Option<Arc<str>>,
    row_rendered: bool,
    quote_held: bool,
}

impl AssistantQuote {
    fn id(ctx: &egui::Context) -> egui::Id {
        egui::Id::unique(("assistant_quote", ctx.viewport_id()))
    }

    pub(super) fn row_id(ui: &Ui, agent_id: &str, row_id: u64) -> egui::Id {
        ui.make_persistent_id(("assistant_quote", agent_id, row_id))
    }

    pub(super) fn observe_row(ui: &Ui, row: egui::Id, body: Rect, agent: &str) {
        let ctx = ui.ctx();
        let id = Self::id(ctx);
        // Only counts in a frame with a click, which paints everything.
        let under_pointer = crate::pane::aside(|| ui.rect_contains_pointer(body));
        let starting = under_pointer && ui.input(|input| input.pointer.any_pressed());
        let active = ui.data_mut(|data| {
            let selection = data.get_temp_mut_or_default::<Self>(id);
            if under_pointer {
                selection.pointer_row = Some(row);
                if starting {
                    selection.pointer_agent = Some(Arc::from(agent));
                }
            }
            let active = selection.row == Some(row);
            selection.row_rendered |= active;
            active
        });
        if active {
            crate::render_cache::mark_dynamic_animation();
        }
    }

    pub(super) fn set_markdown_selection(ui: &Ui, row: egui::Id, text: Arc<str>) {
        if text.trim().is_empty() {
            return;
        }
        let id = Self::id(ui.ctx());
        ui.data_mut(|data| {
            let selection = data.get_temp_mut_or_default::<Self>(id);
            if selection.quote_held {
                return;
            }
            selection.row = Some(row);
            selection.text = Some(text);
            selection.made_selection = true;
            selection.row_rendered = true;
        });
    }

    pub(super) fn has_row_selection(ui: &Ui, row: egui::Id) -> bool {
        ui.data(|data| {
            data.get_temp::<Self>(Self::id(ui.ctx()))
                .is_some_and(|selection| selection.row == Some(row) && selection.text.is_some())
        })
    }

    pub(super) fn show_button(
        ui: &mut Ui,
        p: &Palette,
        row: egui::Id,
        source: &str,
    ) -> (Response, Option<String>) {
        let id = Self::id(ui.ctx());
        let selected = ui.data(|data| {
            data.get_temp::<Self>(id)
                .filter(|selection| selection.row == Some(row))
                .and_then(|selection| selection.text)
        });
        let shortcut = if ui.ctx().os() == egui::os::OperatingSystem::Mac {
            "Cmd+Shift+X"
        } else {
            "Ctrl+Shift+X"
        };
        let (label, keys) = if selected.is_some() {
            ("Quote selection in the message box", Some(shortcut))
        } else {
            ("Quote in the message box", None)
        };
        let mut button = IconButton::new(Icon::Quote, label).small();
        if let Some(keys) = keys {
            button = button.shortcut(keys);
        }
        let quote = button.show(ui, p);
        if selected.is_some() && quote.is_pointer_button_down_on() {
            ui.data_mut(|data| {
                data.get_temp_mut_or_default::<Self>(id).quote_held = true;
            });
        }
        let text = quote
            .clicked()
            .then(|| selected.as_deref().unwrap_or(source).to_owned());
        (quote, text)
    }
}

pub(in crate::ui) fn active_label_selection(
    ctx: &egui::Context,
    is_agent_visible: impl FnOnce(&str) -> bool,
) -> Option<Arc<str>> {
    let selection = ctx.data(|data| data.get_temp::<AssistantQuote>(AssistantQuote::id(ctx)))?;
    if selection.row.is_some() && is_agent_visible(selection.agent.as_deref()?)
        && ctx.with_plugin(|state: &mut egui::text_selection::LabelSelectionState| state.has_selection())
            .unwrap_or(false)
    {
        selection.text
    } else {
        None
    }
}

#[derive(Default)]
pub(super) struct AssistantQuoteSelection;

impl egui::Plugin for AssistantQuoteSelection {
    fn debug_name(&self) -> &'static str {
        "AssistantQuoteSelection"
    }

    fn on_end_pass(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx();
        let id = AssistantQuote::id(ctx);
        let mac = ctx.os() == egui::os::OperatingSystem::Mac;
        let (pressed, released, down, shift, pos, multi_click, keyboard_selection) =
            ui.input(|input| {
                let pointer = &input.pointer;
                let primary = egui::PointerButton::Primary;
                let keyboard_selection = input.events.iter().rev().find_map(|event| match event {
                    egui::Event::Key {
                        key,
                        modifiers,
                        pressed: true,
                        ..
                    } => match key {
                        egui::Key::A if modifiers.command => Some(true),
                        egui::Key::ArrowLeft
                        | egui::Key::ArrowRight
                        | egui::Key::ArrowUp
                        | egui::Key::ArrowDown
                        | egui::Key::Home
                        | egui::Key::End => Some(modifiers.shift),
                        egui::Key::P
                        | egui::Key::N
                        | egui::Key::B
                        | egui::Key::F
                        | egui::Key::A
                        | egui::Key::E
                            if mac && modifiers.ctrl && !modifiers.shift =>
                        {
                            Some(false)
                        }
                        _ => None,
                    },
                    _ => None,
                });
                (
                    pointer.any_pressed(),
                    pointer.button_released(primary),
                    pointer.primary_down(),
                    input.modifiers.shift,
                    pointer.interact_pos(),
                    pointer.button_double_clicked(primary)
                        || pointer.button_triple_clicked(primary),
                    keyboard_selection,
                )
            });
        let has_selection = ctx
            .with_plugin(|state: &mut egui::text_selection::LabelSelectionState| {
                state.has_selection()
            })
            .unwrap_or(false)
            || crate::markdown::has_active_selection(ctx);
        // The label selection plugin runs first and publishes the rendered selection here.
        let settled = if has_selection {
            ctx.output(|output| {
                output
                    .commands
                    .iter()
                    .rev()
                    .find_map(|command| match command {
                        egui::OutputCommand::TextSelectionSettled(text) => {
                            Some(Arc::<str>::from(text.as_str()))
                        }
                        _ => None,
                    })
            })
        } else {
            None
        };
        let waiting_for_selection = ui.data_mut(|data| {
            let selection = data.get_temp_mut_or_default::<AssistantQuote>(id);
            let pointer_row = selection.pointer_row.take();
            let pointer_agent = selection.pointer_agent.take();
            let row_rendered = std::mem::take(&mut selection.row_rendered);
            // Pressing quote deselects the label before release.
            if std::mem::take(&mut selection.quote_held) {
                return false;
            }
            if pressed {
                selection.text = None;
                selection.row = if shift && selection.row != pointer_row {
                    None
                } else {
                    pointer_row
                };
                selection.agent = pointer_agent;
                selection.press = pos.filter(|_| down);
                selection.made_selection = shift && down;
            } else if !row_rendered {
                selection.row = None;
            }
            if released {
                // egui publishes the entire label when the caret has an empty range after a click.
                selection.made_selection |= multi_click
                    || selection
                        .press
                        .take()
                        .zip(pos)
                        .is_some_and(|(start, end)| start != end);
            }
            if released && selection.row != pointer_row {
                selection.row = None;
            }
            if let Some(selecting) = keyboard_selection {
                selection.made_selection = selecting;
                selection.text = None;
            }
            if selection.row.is_none() || (!has_selection && !down) {
                selection.row = None;
                selection.text = None;
            } else if selection.made_selection
                && let Some(text) = settled
            {
                selection.text = (!text.trim().is_empty()).then_some(text);
            }
            (released || keyboard_selection == Some(true))
                && selection.row.is_some()
                && selection.made_selection
                && selection.text.is_none()
        });
        if waiting_for_selection {
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::{CachedMarkdown, MdStyle};
    use egui::{Shape, Vec2};

    #[test]
    fn manager_reads_label_selection_without_changing_quote_behavior() {
        let ctx = egui::Context::default();
        ctx.add_plugin(AssistantQuoteSelection);
        let palette = Palette::for_theme(crate::theme::ThemeKind::Light);
        let mut time = 0.0;
        let mut frame = |events| {
            time += 0.05;
            let input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0))),
                events,
                ..Default::default()
            };
            let mut result = (Pos2::ZERO, Pos2::ZERO, Pos2::ZERO, Pos2::ZERO, None);
            ctx.run_ui(input, |ui| {
                for (i, (display, source)) in [
                    ("First selected tail", "First **selected** tail"),
                    ("Second reply", "**Second reply**"),
                ]
                .into_iter()
                .enumerate()
                {
                    let row = AssistantQuote::row_id(ui, "assistant_quote_test", i as u64);
                    let galley = ui.painter().layout_no_wrap(
                        display.to_owned(),
                        egui::TextStyle::Body.resolve(ui.style()),
                        palette.foreground,
                    );
                    let body = ui
                        .add(egui::Label::new(Arc::clone(&galley)).selectable(true))
                        .rect;
                    AssistantQuote::observe_row(ui, row, body, "assistant_quote_test");
                    let (button, quote) = AssistantQuote::show_button(ui, &palette, row, source);
                    if i == 0 {
                        let at = |index| {
                            body.min
                                + galley
                                    .pos_from_cursor(egui::text::CCursor::new(index))
                                    .center()
                                    .to_vec2()
                        };
                        result.0 = at("First ".len());
                        result.1 = at("First selected".len());
                        result.2 = button.rect.center();
                    } else {
                        result.3 = button.rect.center();
                    }
                    if quote.is_some() {
                        result.4 = quote;
                    }
                }
            })
            .drop_without_applying_deltas();
            result
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let (start, end, first_quote, second_quote, _) = frame(vec![]);
        frame(vec![egui::Event::PointerMoved(start), button(start, true)]);
        frame(vec![egui::Event::PointerMoved(end)]);
        frame(vec![button(end, false)]);
        frame(vec![]);
        assert_eq!(active_label_selection(&ctx, |agent| agent == "assistant_quote_test").as_deref(), Some("selected"));
        assert!(active_label_selection(&ctx, |_| false).is_none());
        frame(vec![
            egui::Event::PointerMoved(first_quote),
            button(first_quote, true),
        ]);
        assert_eq!(
            frame(vec![button(first_quote, false)]).4.as_deref(),
            Some("selected")
        );

        frame(vec![egui::Event::PointerMoved(start), button(start, true)]);
        frame(vec![egui::Event::PointerMoved(end)]);
        frame(vec![button(end, false)]);
        frame(vec![
            egui::Event::PointerMoved(second_quote),
            button(second_quote, true),
        ]);
        assert_eq!(
            frame(vec![button(second_quote, false)]).4.as_deref(),
            Some("**Second reply**")
        );

        frame(vec![egui::Event::PointerMoved(start), button(start, true)]);
        frame(vec![button(start, false)]);
        frame(vec![]);
        frame(vec![
            egui::Event::PointerMoved(first_quote),
            button(first_quote, true),
        ]);
        assert_eq!(
            frame(vec![button(first_quote, false)]).4.as_deref(),
            Some("First **selected** tail")
        );
    }

    #[test]
    fn assistant_quote_uses_cross_block_markdown_selection() {
        let ctx = egui::Context::default();
        ctx.add_plugin(AssistantQuoteSelection);
        let palette = Palette::for_theme(crate::theme::ThemeKind::Light);
        let style = MdStyle {
            font_size: 14.0,
            code_font_size: 13.0,
            muted: false,
        };
        let mut md = CachedMarkdown::from_text("First block alpha.\n\nSecond block beta.\n".into());
        let mut time = 0.0;
        let find_edge = |out: &egui::FullOutput, needle: &str, at_end: bool| -> Option<Pos2> {
            fn in_shape(shape: &Shape, needle: &str, at_end: bool) -> Option<Pos2> {
                match shape {
                    Shape::Text(text) => {
                        let full = text.galley.text();
                        let byte_idx = full.find(needle)?;
                        let target = if at_end { byte_idx + needle.len() } else { byte_idx };
                        let char_idx = full[..target].chars().count();
                        let pos = text
                            .galley
                            .pos_from_cursor(egui::text::CCursor::new(char_idx));
                        Some(text.pos + pos.center().to_vec2())
                    }
                    Shape::Vec(shapes) => shapes.iter().find_map(|s| in_shape(s, needle, at_end)),
                    _ => None,
                }
            }
            out.shapes.iter().find_map(|c| in_shape(&c.shape, needle, at_end))
        };
        let mut frame = |events| {
            time += 0.05;
            let input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 300.0))),
                events,
                ..Default::default()
            };
            let mut quote_btn = Pos2::ZERO;
            let mut quoted = None;
            let mut out = ctx.run_ui(input, |ui| {
                let top = ui.cursor().left_top();
                let width = ui.available_width();
                md.render(ui, &palette, style, None);
                let body = Rect::from_min_max(top, Pos2::new(top.x + width, ui.cursor().top()));
                let row = AssistantQuote::row_id(ui, "md_quote_test", 1);
                AssistantQuote::observe_row(ui, row, body, "md_quote_test");
                if let Some(selected) = md.active_selection_text(ui, "md_quote_test") {
                    AssistantQuote::set_markdown_selection(ui, row, selected);
                }
                let (button, text) = AssistantQuote::show_button(ui, &palette, row, &md.source);
                quote_btn = button.rect.center();
                quoted = text;
            });
            out.textures_delta.clear();
            (out, quote_btn, quoted)
        };
        let btn = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let (out, quote_btn, _) = frame(vec![]);
        let start = find_edge(&out, "alpha.", false).expect("alpha");
        let end = find_edge(&out, "Second", true).expect("Second");
        frame(vec![egui::Event::PointerMoved(start), btn(start, true)]);
        frame(vec![egui::Event::PointerMoved(end)]);
        frame(vec![egui::Event::PointerMoved(end), btn(end, false)]);
        frame(vec![egui::Event::PointerMoved(quote_btn), btn(quote_btn, true)]);
        let (_, _, quoted) = frame(vec![egui::Event::PointerMoved(quote_btn), btn(quote_btn, false)]);
        assert_eq!(quoted.as_deref(), Some("alpha.\nSecond"));
    }
}
