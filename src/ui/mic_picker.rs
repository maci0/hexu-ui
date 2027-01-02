use std::sync::{Arc, OnceLock};

use egui::{Align, Layout, Sense, Ui, Vec2};
use fastframe_fonts::Weight;

use crate::dictation::{self, InputDevices};
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_row};

use super::widgets::{
    self, MenuRow, SelectStyle, loading_mark, menu_message, menu_row, menu_row_height,
    menu_separator, paint_truncated_text,
};

fn show_loading_row(ui: &mut Ui, p: &Palette, text: &str) {
    let row_h = menu_row_height();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::hover());
    let mark_rect = egui::Rect::from_min_size(
        egui::Pos2::new(rect.left() + 8.0, rect.center().y - 8.0),
        Vec2::splat(16.0),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(mark_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    loading_mark(&mut child, p);
    let left = rect.left() + 30.0;
    let room = (rect.right() - 8.0 - left).max(0.0);
    paint_truncated_text(
        ui.painter(),
        left,
        rect.center().y,
        room,
        text,
        ui_font(Weight::Regular, 13.0),
        p.foreground_muted,
    );
}

pub(crate) fn show(ui: &mut Ui, p: &Palette, selected: &mut Option<String>) -> bool {
    type Devices = Arc<OnceLock<InputDevices>>;
    let id = ui.make_persistent_id("dictation_input_devices");
    let was_open_id = id.with("was_open");
    let devices = ui.data(|data| data.get_temp::<Devices>(id));
    let label = selected.as_deref().unwrap_or("System default");
    let tip = format!("Dictation microphone: {label}");
    let width = ui_row(190.0).min(ui.available_width().max(0.0));
    let mut next = selected.clone();
    let response = widgets::select(
        ui,
        p,
        "dictation_input",
        label,
        SelectStyle {
            icon: Some(Icon::MicVocal),
            tooltip: &tip,
            width: Some(width),
            menu_width: ui_row(260.0),
            inner_scroll: true,
            ..Default::default()
        },
        |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(Icon::Undo2),
                    label: "System default",
                    selected: selected.is_none(),
                    ..Default::default()
                },
            )
            .clicked()
            {
                next = None;
            }
            menu_separator(ui, p);
            match devices.as_ref().and_then(|devices| devices.get()) {
                None => {
                    show_loading_row(ui, p, "Finding inputs…");
                }
                Some(devices) => {
                    if let Some(current) = selected.as_deref()
                        && !devices.iter().any(|d| d == current)
                    {
                        ui.add_enabled_ui(false, |ui| {
                            menu_row(
                                ui,
                                p,
                                MenuRow {
                                    icon: Some(Icon::TriangleAlert),
                                    icon_tint: Some(p.status_warning),
                                    label: current,
                                    detail: "Unavailable",
                                    announce_detail: true,
                                    selected: true,
                                    ..Default::default()
                                },
                            );
                        });
                    }
                    if devices.is_empty() {
                        menu_message(ui, p, "No additional inputs found");
                    } else {
                        let row_h = menu_row_height();
                        let max_h = ui.available_height().min(ui_row(280.0)).max(row_h);
                        egui::ScrollArea::vertical()
                            .id_salt("dictation_input_list")
                            .max_height(max_h)
                            .auto_shrink([false, true])
                            .show_rows(ui, row_h, devices.len(), |ui, shown| {
                                for device in &devices[shown] {
                                    if menu_row(
                                        ui,
                                        p,
                                        MenuRow {
                                            icon: Some(Icon::MicVocal),
                                            label: device,
                                            selected: selected.as_ref() == Some(device),
                                            ..Default::default()
                                        },
                                    )
                                    .clicked()
                                    {
                                        next = Some(device.clone());
                                    }
                                }
                            });
                    }
                }
            }
        },
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::ComboBox,
            ui.is_enabled(),
            format!("Dictation microphone: {label}"),
        )
    });
    let popup_open = egui::Popup::is_id_open(ui.ctx(), ui.make_persistent_id("dictation_input"));
    let was_open = ui.data(|data| data.get_temp::<bool>(was_open_id)).unwrap_or(false);
    ui.data_mut(|data| data.insert_temp(was_open_id, popup_open));
    let should_refresh =
        popup_open && (!was_open || response.clicked() || devices.is_none());
    if should_refresh
        && devices
            .as_ref()
            .is_none_or(|devices| devices.get().is_some())
    {
        let devices = dictation::input_devices(ui.ctx().clone());
        ui.data_mut(|data| data.insert_temp(id, devices));
    }
    let changed = *selected != next;
    *selected = next;
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeKind;
    use egui::{Event, Modifiers, PointerButton, Pos2, Rect, Shape, vec2};

    fn render_texts(
        ctx: &egui::Context,
        width: f32,
        selected: &mut Option<String>,
        devices: Option<Arc<OnceLock<InputDevices>>>,
        events: Vec<Event>,
    ) -> (bool, Vec<(String, Rect)>, egui::accesskit::TreeUpdate) {
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let mut changed = false;
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 400.0))),
                events,
                ..Default::default()
            },
            |ui| {
                ui.set_max_width(width);
                if let Some(list) = devices.clone() {
                    let id = ui.make_persistent_id("dictation_input_devices");
                    ui.data_mut(|d| d.insert_temp(id, list));
                }
                changed = show(ui, &p, selected);
            },
        );
        let tree = out.platform_output.accesskit_update.take().unwrap();
        let texts = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some((
                    t.galley.text().to_owned(),
                    Rect::from_min_size(t.pos, t.galley.size()),
                )),
                _ => None,
            })
            .collect();
        out.drop_without_applying_deltas();
        (changed, texts, tree)
    }

    #[test]
    fn mic_picker_shows_loading_unavailable_empty_and_selects_devices() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut selected = Some("USB Mic".to_owned());

        let (_, texts, tree) = render_texts(&ctx, 140.0, &mut selected, None, vec![]);
        for (text, rect) in &texts {
            assert!(rect.right() <= 141.0, "{text} overflowed narrow width: {rect:?}");
        }
        let bounds = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Dictation microphone: USB Mic"))
            .expect("combo box accessible label")
            .1
            .bounds()
            .unwrap();
        let click_at = Pos2::new(
            ((bounds.x0 + bounds.x1) * 0.5) as f32,
            ((bounds.y0 + bounds.y1) * 0.5) as f32,
        );

        // Open the popup while devices are still loading.
        let pending = Arc::new(OnceLock::new());
        render_texts(&ctx, 360.0, &mut selected, Some(pending.clone()), vec![Event::PointerMoved(click_at)]);
        for pressed in [true, false] {
            render_texts(
                &ctx,
                360.0,
                &mut selected,
                Some(pending.clone()),
                vec![Event::PointerButton {
                    pos: click_at,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
            );
        }
        let (_, texts, _) = render_texts(&ctx, 360.0, &mut selected, Some(pending.clone()), vec![]);
        assert!(texts.iter().any(|(t, _)| t == "Finding inputs…"), "{texts:?}");

        // Empty device list shows both the unavailable selected input and empty message.
        let empty = Arc::new(OnceLock::from(Vec::new()));
        let (_, texts, _) = render_texts(&ctx, 360.0, &mut selected, Some(empty), vec![]);
        assert!(texts.iter().any(|(t, _)| t == "Unavailable"), "{texts:?}");
        assert!(
            texts.iter().any(|(t, _)| t == "No additional inputs found"),
            "{texts:?}"
        );

        // Populated device list allows picking an available microphone.
        let populated = Arc::new(OnceLock::from(vec![
            "Built-in Mic".to_owned(),
            "Studio XLR".to_owned(),
        ]));
        let (_, texts, _) = render_texts(&ctx, 360.0, &mut selected, Some(populated.clone()), vec![]);
        let target = texts
            .iter()
            .find(|(t, _)| t == "Studio XLR")
            .expect("Studio XLR row")
            .1
            .center();
        render_texts(
            &ctx,
            360.0,
            &mut selected,
            Some(populated.clone()),
            vec![Event::PointerMoved(target)],
        );
        let mut changed = false;
        for pressed in [true, false] {
            changed |= render_texts(
                &ctx,
                360.0,
                &mut selected,
                Some(populated.clone()),
                vec![Event::PointerButton {
                    pos: target,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
            )
            .0;
        }
        assert!(changed);
        assert_eq!(selected.as_deref(), Some("Studio XLR"));
    }
}
