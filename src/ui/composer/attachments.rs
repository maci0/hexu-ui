use super::DISC;
use crate::client::UiCommand;
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::Palette;
use crate::toast::Toast;
use crate::ui::widgets::{IconButton, MenuRow, menu_row, paint_icon, tooltip};
use egui::{
    Align, Color32, CornerRadius, Pos2, Rect, RectAlign, Sense, Stroke, StrokeKind, Ui, Vec2,
};

pub fn attach_button(ui: &Ui, state: &mut AppState, p: &Palette, bar: Rect, field: egui::Id) {
    let center = Pos2::new(bar.left() + DISC * 0.5, bar.center().y);
    let menu = field.with("attach_menu");
    let open = egui::Popup::is_id_open(ui.ctx(), menu);
    let button = IconButton::new(Icon::Plus, "Attach files and images").active(open);
    let button = button.show_at(ui, p, center, field.with("attach"));
    let mut paste = false;
    egui::Popup::menu(&button).id(menu).gap(6.0).align(RectAlign::TOP_START).show(|ui| {
        ui.set_width(210.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        let files = MenuRow { icon: Some(Icon::File), label: "Choose files", ..Default::default() };
        if crate::file_dialog::SUPPORTED && menu_row(ui, p, files).clicked() {
            state.send_cmd(UiCommand::PickFiles);
        }
        let image = MenuRow {
            icon: Some(Icon::ClipboardPaste),
            label: "Paste image",
            shortcut: "Ctrl+V",
            ..Default::default()
        };
        paste = menu_row(ui, p, image).clicked();
    });
    if paste {
        #[cfg(target_os = "android")]
        crate::android::clipboard_image::request(state);
        #[cfg(not(target_os = "android"))]
        if let Some(img) = crate::clipboard::read_clipboard_image(state.next_pasted_image_id) {
            state.paste_images([img]);
        } else {
            state.show_toast(Toast::warning("There is no image on the clipboard"));
        }
    }
}

pub fn show_attachments(ui: &mut Ui, images: &mut Vec<crate::clipboard::PastedImage>, p: &Palette, field: egui::Id) {
    if images.is_empty() {
        return;
    }
    let mut remove = None;
    egui::ScrollArea::vertical()
        .id_salt("composer_attachments")
        .max_height(2.0 * THUMBNAIL_HEIGHT + 8.0)
        .auto_shrink([false, true])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            let width = (ui.available_width() - 8.0).max(0.0);
            let start = ui.cursor().min + Vec2::new(4.0, 0.0);
            let bounds = Rect::from_min_size(start, Vec2::new(width, THUMBNAIL_HEIGHT));
            let layout = egui::Layout::left_to_right(Align::Center).with_main_wrap(true);
            ui.scope_builder(egui::UiBuilder::new().max_rect(bounds).layout(layout), |ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(8.0);
                for (idx, img) in images.iter().enumerate() {
                    let (size, content) = thumbnail_size(img.width, img.height);
                    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::ZoomIn);
                    let active = resp.hovered() || resp.has_focus();
                    let label = format!("Preview image {} · {} × {}", idx + 1, img.width, img.height);
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label));
                    let radius = CornerRadius::same(8);
                    ui.painter().rect_filled(rect, radius, p.surface0);
                    egui::Image::from_bytes(
                        std::borrow::Cow::Owned(img.uri.clone()),
                        egui::load::Bytes::Shared(std::sync::Arc::clone(&img.png_bytes)),
                    )
                    .corner_radius(radius)
                    .paint_at(ui, Rect::from_center_size(rect.center(), content));
                    ui.painter().rect_stroke(
                        rect,
                        radius,
                        if active { Stroke::new(2.0, p.accent_bright) } else { Stroke::new(1.0, p.border_accent) },
                        StrokeKind::Inside,
                    );
                    let center = Pos2::new(rect.right() - 12.0, rect.top() + 12.0);
                    let close = Rect::from_center_size(center, Vec2::splat(24.0));
                    let id = ui.scope_id().with(("remove_image", img.id));
                    let close = ui
                        .interact(close, id, Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    let fill = if close.hovered() || close.has_focus() {
                        p.destructive
                    } else {
                        Color32::from_black_alpha(190)
                    };
                    ui.painter().circle_filled(center, 9.0, fill);
                    paint_icon(ui, Icon::X, center, 12.0, Color32::WHITE);
                    close.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Remove image"));
                    if tooltip(close, p, "Remove image", None).clicked() {
                        remove = Some(idx);
                    } else if resp.clicked() {
                        crate::media::preview_attachments(ui.ctx(), images, idx, field);
                    }
                    let copy = || crate::media::copy_image(ui.ctx(), &img.uri, Some(&img.png_bytes));
                    crate::media::image_menu(&resp, p, copy);
                    tooltip(resp, p, &label, None);
                }
            });
        });
    ui.add_space(10.0);
    if let Some(idx) = remove {
        images.remove(idx);
        ui.memory_mut(|m| m.request_focus(field));
    }
}

const THUMBNAIL_HEIGHT: f32 = 68.0;

/// Fit the whole image while keeping narrow thumbnails wide enough for both actions.
fn thumbnail_size(width: u32, height: u32) -> (Vec2, Vec2) {
    let source = Vec2::new(width.max(1) as f32, height.max(1) as f32);
    let scale = (132.0 / source.x).min(THUMBNAIL_HEIGHT / source.y);
    let content = (source * scale).round().max(Vec2::splat(1.0));
    (Vec2::new(content.x.max(48.0), THUMBNAIL_HEIGHT), content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnails_show_the_whole_image_even_for_extreme_aspect_ratios() {
        assert_eq!(thumbnail_size(1600, 900), (Vec2::new(121.0, 68.0), Vec2::new(121.0, 68.0)));
        assert_eq!(thumbnail_size(100, 1000), (Vec2::new(48.0, 68.0), Vec2::new(7.0, 68.0)));
        assert_eq!(thumbnail_size(1000, 100), (Vec2::new(132.0, 68.0), Vec2::new(132.0, 13.0)));
    }
}
