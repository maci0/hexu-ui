//! The keyboard shortcuts page, which records new shortcuts.

use super::*;
use crate::keybindings::{KeyChord, KeyStroke, KeybindingsConfig, ShortcutAction, ShortcutRecorder};
use crate::ui::widgets::{confirm_dialog, search_field};

/// What the keys pressed in this frame do to the shortcut being recorded.
enum Recorded {
    Pending,
    Cancelled,
    Set(KeyChord),
}

/// Takes the pressed keys out of the input and gives them to `recorder`.
fn record(ctx: &egui::Context, recorder: &mut ShortcutRecorder) -> Recorded {
    let mut recorded = Recorded::Pending;
    ctx.input_mut(|input| {
        let mut events = std::mem::take(&mut input.events).into_iter().peekable();
        while let Some(event) = events.next() {
            let egui::Event::Key { key, physical_key, pressed: true, repeat: false, modifiers } = event else {
                input.events.push(event);
                continue;
            };
            let is_plain = !modifiers.any();
            match key {
                egui::Key::Escape if is_plain => recorded = Recorded::Cancelled,
                egui::Key::Backspace | egui::Key::Delete if is_plain && recorder.strokes.is_empty() => {
                    recorded = Recorded::Set(KeyChord::unbound());
                }
                egui::Key::Enter if is_plain && recorder.strokes.len() == 1 => {
                    recorded = Recorded::Set(KeyChord::single(recorder.strokes[0]));
                }
                _ => {
                    let Some(stroke) = KeyStroke::from_egui_event(key, physical_key, modifiers) else {
                        input.events.push(event);
                        continue;
                    };
                    if let [first] = recorder.strokes[..] {
                        recorded = Recorded::Set(KeyChord::two(first, stroke));
                    } else if stroke.is_recordable() {
                        recorder.strokes.push(stroke);
                    }
                    // The character that the key types.
                    events.next_if(|event| matches!(event, egui::Event::Text(_)));
                }
            }
        }
    });
    recorded
}

pub(super) fn show(
    ui: &mut Ui,
    keys: &mut KeybindingsConfig,
    p: &Palette,
    recorder: &mut Option<ShortcutRecorder>,
) -> bool {
    let mut changed = false;
    if let Some(recording) = recorder.as_mut() {
        match record(ui.ctx(), recording) {
            Recorded::Pending => {}
            Recorded::Cancelled => *recorder = None,
            Recorded::Set(chord) => {
                keys.set_binding(recording.action, chord);
                changed = true;
                *recorder = None;
            }
        }
    }

    ping_row(ui, "settings.keybindings", |ui| {
        let detail = "Select a shortcut to change it. Your own shortcuts also work while a terminal has the focus.";
        group_heading(ui, p, Icon::Keyboard, "Keyboard shortcuts", detail);
    });

    let asking = egui::Id::unique("settings_keybindings_reset_all");
    let filter_id = egui::Id::unique("settings_keybindings_filter");
    let mut filter = ui.data(|d| d.get_temp::<String>(filter_id).unwrap_or_default());
    let reset = TextButton::new(ButtonKind::Secondary, "Reset all")
        .icon(Icon::RotateCcw)
        .enabled(!keys.overrides.is_empty());
    let reset_w = reset.width(ui);
    if ui.available_width() >= reset_w + ui_row(148.0) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let width = (ui.available_width() - reset_w - 8.0).max(120.0);
            let field = search_field(ui, p, "settings_keybindings_filter_field", &mut filter, "Filter shortcuts", width);
            field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, ui.is_enabled(), "Filter shortcuts"));
            if reset.show(ui, p).clicked() {
                ui.data_mut(|d| d.insert_temp(asking, true));
                *recorder = None;
            }
        });
    } else {
        let field = search_field(ui, p, "settings_keybindings_filter_field", &mut filter, "Filter shortcuts", ui.available_width());
        field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, ui.is_enabled(), "Filter shortcuts"));
        ui.add_space(8.0);
        if reset.show(ui, p).clicked() {
            ui.data_mut(|d| d.insert_temp(asking, true));
            *recorder = None;
        }
    }
    if !keys.overrides.is_empty() && ui.data(|d| d.get_temp::<bool>(asking)).unwrap_or(false) {
        let lost = crate::display::plural(keys.overrides.len(), "custom shortcut");
        let question = format!("Your {lost} will be lost and the defaults restored.");
        let content = |ui: &mut Ui| {
            ui.add(egui::Label::new(muted(p, question)).wrap());
        };
        let confirm = TextButton::new(ButtonKind::Danger, "Reset shortcuts");
        let title = "Reset all shortcuts?";
        if let Some(confirmed) = confirm_dialog(ui.ctx(), p, "reset_keybindings", 420.0, title, content, confirm) {
            ui.data_mut(|d| d.remove::<bool>(asking));
            if confirmed {
                keys.reset_all();
                changed = true;
            }
        }
    }
    let query = filter.trim().to_owned();
    ui.data_mut(|d| d.insert_temp(filter_id, filter));
    ui.add_space(18.0);

    let conflicts = keys.conflicts();
    if !conflicts.is_empty() {
        let text = match &conflicts[..] {
            [(a, b)] => format!("{} and {} have the same shortcut", a.label(), b.label()),
            _ => format!("{} have the same shortcut", plural(conflicts.len(), "pair")),
        };
        notice(ui, p, Icon::TriangleAlert, Tone::Warning, &text);
        ui.add_space(12.0);
    }

    let mut is_first = true;
    for actions in ShortcutAction::ALL.chunk_by(|a, b| a.category() == b.category()) {
        let is_shown = |action: &&ShortcutAction| {
            query.is_empty()
                || contains_ignore_ascii_case(action.label(), &query)
                || contains_ignore_ascii_case(&keys.display_for(**action), &query)
        };
        let shown: Vec<_> = actions.iter().filter(is_shown).copied().collect();
        if shown.is_empty() {
            continue;
        }
        if !std::mem::take(&mut is_first) {
            section_gap(ui);
        }
        heading_label(ui, p, actions[0].category());
        ui.add_space(8.0);
        card(ui, p, |ui| {
            for (i, action) in shown.into_iter().enumerate() {
                if i > 0 {
                    ui.add_space(5.0);
                    hairline(ui, p);
                    ui.add_space(5.0);
                }
                if conflicts.is_empty() {
                    changed |= row(ui, keys, p, recorder, action, "");
                } else {
                    let others: Vec<_> = conflicts.iter().filter_map(|&(a, b)| match action {
                        _ if a == action => Some(b.label()),
                        _ if b == action => Some(a.label()),
                        _ => None,
                    }).collect();
                    if others.is_empty() {
                        changed |= row(ui, keys, p, recorder, action, "");
                    } else {
                        changed |= row(ui, keys, p, recorder, action, &others.join(", "));
                    }
                }
            }
        });
    }
    if is_first {
        ui.label(muted(p, "No shortcuts match that filter."));
    }
    changed
}

fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let needle = needle.as_bytes();
    haystack.as_bytes().windows(needle.len()).any(|window| window.eq_ignore_ascii_case(needle))
}

/// The row of a shortcut. `others` names the shortcuts with the same keys.
fn row(
    ui: &mut Ui,
    keys: &mut KeybindingsConfig,
    p: &Palette,
    recorder: &mut Option<ShortcutRecorder>,
    action: ShortcutAction,
    others: &str,
) -> bool {
    let first = recorder.as_ref().filter(|r| r.action == action).map(|r| r.strokes.first().copied());
    if first.is_none() && others.is_empty() && ui.available_width() >= ui_row(STACK_ROW_WIDTH) {
        let height = ui_row(36.0);
        let probe = Rect::from_min_size(ui.cursor().min, Vec2::new(ui.available_width(), height));
        if !ui.is_rect_visible(probe.expand(6.0)) {
            ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
            return false;
        }
    }
    let is_own = keys.is_overridden(action);
    let (detail, color) = match first {
        Some(None) => ("Press the keys. Backspace removes the shortcut.".to_owned(), p.accent_text()),
        Some(Some(_)) => ("Save it, or press a second key for a sequence.".to_owned(), p.accent_text()),
        None if !others.is_empty() => (format!("Same as {others}"), p.status_text(p.status_warning, p.surface1)),
        None if is_own => {
            let usual = action.default_binding().display_label();
            let usual = if usual.is_empty() { "Not set" } else { &usual };
            (format!("Default: {usual}"), p.foreground_muted)
        }
        None => (String::new(), p.foreground_muted),
    };
    let mut changed = false;
    setting_row_with(ui, p, (action.label(), &detail, color), |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if let Some(first) = first {
            if let Some(stroke) = first
                && TextButton::new(ButtonKind::Primary, "Save").show(ui, p).clicked()
            {
                keys.set_binding(action, KeyChord::single(stroke));
                changed = true;
                *recorder = None;
            }
            if TextButton::new(ButtonKind::Secondary, "Cancel").show(ui, p).clicked() {
                *recorder = None;
            }
            let text = first.map_or_else(|| "Recording".to_owned(), KeyStroke::display_label);
            badge(ui, p, Tone::Accent, &text);
            return;
        }
        let shortcut = keys.display_for(action);
        let label = if shortcut.is_empty() { "Not set" } else { &shortcut };
        let button = TextButton::new(ButtonKind::Secondary, label).show(ui, p);
        button.widget_info(|| {
            let name = format!("Change the shortcut of {}: {label}", action.label());
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name)
        });
        if button.clicked() {
            *recorder = Some(ShortcutRecorder::new(action));
        }
        let reset_tip = format!("Reset {} to default", action.label());
        if is_own && IconButton::new(Icon::RotateCcw, &reset_tip).small().show(ui, p).clicked() {
            keys.reset_binding(action);
            changed = true;
        }
    });
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Key, Modifiers};

    /// One frame of the page with `keys` pressed, and its texts.
    fn page(
        ctx: &egui::Context,
        config: &mut KeybindingsConfig,
        recorder: &mut Option<ShortcutRecorder>,
        keys: &[(Key, Modifiers)],
    ) -> (bool, Vec<String>) {
        let press = |&(key, modifiers): &(Key, Modifiers)| {
            egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers }
        };
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 2000.0))),
            events: keys.iter().map(press).collect(),
            ..Default::default()
        };
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let mut changed = false;
        let output = ctx.run_ui(input, |ui| changed |= show(ui, config, &p, recorder));
        fn texts(shape: &egui::Shape, all: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => all.push(text.galley.text().to_owned()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| texts(shape, all)),
                _ => {}
            }
        }
        let mut all = Vec::new();
        output.shapes.iter().for_each(|shape| texts(&shape.shape, &mut all));
        output.drop_without_applying_deltas();
        (changed, all)
    }

    #[test]
    fn a_shortcut_of_two_keys_is_recorded_and_one_is_removed() {
        let ctx = egui::Context::default();
        let mut config = KeybindingsConfig::default();
        let mut recorder = Some(ShortcutRecorder::new(ShortcutAction::OpenSettings));
        let (changed, texts) = page(&ctx, &mut config, &mut recorder, &[(Key::K, Modifiers::COMMAND)]);
        assert!(!changed && texts.iter().any(|text| text == "Save"), "{texts:?}");
        let (changed, _) = page(&ctx, &mut config, &mut recorder, &[(Key::S, Modifiers::COMMAND)]);
        assert!(changed && recorder.is_none());
        assert_eq!(config.binding(ShortcutAction::OpenSettings).to_config_string(), "Ctrl+K, Ctrl+S");

        recorder = Some(ShortcutRecorder::new(ShortcutAction::OpenSettings));
        assert!(!page(&ctx, &mut config, &mut recorder, &[(Key::Escape, Modifiers::NONE)]).0);
        assert!(recorder.is_none());
        recorder = Some(ShortcutRecorder::new(ShortcutAction::OpenSettings));
        assert!(page(&ctx, &mut config, &mut recorder, &[(Key::Backspace, Modifiers::NONE)]).0);
        assert!(config.binding(ShortcutAction::OpenSettings).is_empty());
    }

    #[test]
    fn shortcuts_with_the_same_keys_name_each_other() {
        let ctx = egui::Context::default();
        let mut config = KeybindingsConfig::default();
        config.set_binding(ShortcutAction::NewAgent, KeyChord::parse("Ctrl+N").unwrap());
        let (_, texts) = page(&ctx, &mut config, &mut None, &[]);
        for wanted in [
            "New workspace and New agent in workspace have the same shortcut",
            "Same as New workspace",
            "Same as New agent in workspace",
        ] {
            assert_eq!(texts.iter().filter(|text| *text == wanted).count(), 1, "{wanted} in {texts:?}");
        }
    }

    /// Draws the page and clicks the control named `label`. Returns whether the shortcuts changed.
    fn click(ctx: &egui::Context, config: &mut KeybindingsConfig, label: &str) -> bool {
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let mut changed = false;
        let mut pass = |events: Vec<egui::Event>| -> Vec<(String, Pos2)> {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0)));
            let input = egui::RawInput { screen_rect, events, ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| changed |= show(ui, config, &p, &mut None));
            let tree = output.platform_output.accesskit_update.take().expect("an accessibility tree");
            let nodes = tree.nodes.iter().filter_map(|(_, node)| {
                let (label, at) = (node.label().or(node.value())?, node.bounds()?);
                Some((label.to_owned(), Pos2::new((at.x0 + at.x1) as f32 / 2.0, (at.y0 + at.y1) as f32 / 2.0)))
            });
            let nodes = nodes.collect();
            output.drop_without_applying_deltas();
            nodes
        };
        pass(Vec::new());
        let shown = pass(Vec::new());
        let pos = shown.iter().find(|(text, _)| text == label).unwrap_or_else(|| panic!("no {label:?} in {shown:?}")).1;
        pass(vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            let (button, modifiers) = (egui::PointerButton::Primary, Modifiers::NONE);
            pass(vec![egui::Event::PointerButton { pos, button, pressed, modifiers }]);
        }
        changed
    }

    #[test]
    fn reset_all_asks_before_it_drops_own_shortcuts() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut config = KeybindingsConfig::default();
        config.set_binding(ShortcutAction::NewAgent, KeyChord::parse("Ctrl+Alt+J").unwrap());
        assert!(!click(&ctx, &mut config, "Reset all"));
        assert!(!config.overrides.is_empty(), "the first click only asks");
        assert!(!click(&ctx, &mut config, "Cancel"));
        assert!(!config.overrides.is_empty());
        click(&ctx, &mut config, "Reset all");
        assert!(click(&ctx, &mut config, "Reset shortcuts"));
        assert!(config.overrides.is_empty());
    }

    #[test]
    fn every_group_has_one_heading() {
        let ctx = egui::Context::default();
        let (_, texts) = page(&ctx, &mut KeybindingsConfig::default(), &mut None, &[]);
        for action in ShortcutAction::ALL {
            for text in [action.category(), action.label()] {
                assert_eq!(texts.iter().filter(|painted| *painted == text).count(), 1, "{text} in {texts:?}");
            }
        }
    }

    #[test]
    fn offscreen_keybinding_rows_are_skipped_while_preserving_visible_rows() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let mut config = KeybindingsConfig::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 360.0))),
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            ui.set_clip_rect(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 360.0)));
            show(ui, &mut config, &p, &mut None);
        });
        let mut painted = Vec::new();
        fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
                _ => {}
            }
        }
        out.shapes.iter().for_each(|s| collect(&s.shape, &mut painted));
        out.drop_without_applying_deltas();
        let shown_actions = ShortcutAction::ALL
            .iter()
            .filter(|a| painted.iter().any(|text| text == a.label()))
            .count();
        assert!(
            shown_actions > 0 && shown_actions < ShortcutAction::ALL.len(),
            "expected only visible keybindings to paint in 360px viewport, got {shown_actions} of {}",
            ShortcutAction::ALL.len()
        );
    }
}
