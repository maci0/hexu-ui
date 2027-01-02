use crate::icons::{FileIcon, Icon};
use crate::theme::{Palette, icon_px, ui_font, ui_mono, ui_row};
use crate::toast::Toast;
use crate::ui::widgets::{
    ButtonKind, TextButton, cached_no_wrap_galley, mark_copied, paint_file_icon, paint_path,
    paint_truncated_text, tooltip,
};
use egui::{Color32, CornerRadius, Margin, Pos2, Sense, Stroke, Vec2};
use fastframe_fonts::Weight;
use std::borrow::Cow;

const FENCE_OPEN: &str = "```hexu-artifact";

#[derive(serde::Deserialize)]
pub(super) struct FileDeliveryCard<'a> {
    #[serde(borrow)]
    pub(super) path: Cow<'a, str>,
}

pub(super) fn parse(text: &str) -> Option<FileDeliveryCard<'_>> {
    let rest = text.strip_prefix(FENCE_OPEN)?;
    let rest = rest.strip_prefix("\r\n").or_else(|| rest.strip_prefix('\n'))?;
    let trimmed = rest.trim_end();
    let body = trimmed
        .strip_suffix("\r\n```")
        .or_else(|| trimmed.strip_suffix("\n```"))?;
    if body.len() > 4096 {
        return None;
    }
    let card: FileDeliveryCard<'_> = serde_json::from_str(body).ok()?;
    crate::client::valid_artifact_path(&card.path).then_some(card)
}

fn card_radius(p: &Palette) -> CornerRadius {
    if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(8)
    }
}

fn file_name(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(path)
}

pub(super) fn show(
    ui: &mut egui::Ui,
    p: &Palette,
    card: &FileDeliveryCard<'_>,
    can_download: bool,
) -> bool {
    let name = file_name(card.path.as_ref());
    let mut download = false;
    let fill = if let Some(g) = p.glass {
        Color32::from_rgba_unmultiplied(
            p.surface1.r(),
            p.surface1.g(),
            p.surface1.b(),
            g.card_alpha,
        )
    } else {
        p.surface1
    };
    let radius = card_radius(p);
    let muted_color = p.status_text(p.foreground_muted, p.surface1);
    let shown = ui
        .push_id(("file_delivery_card", card.path.as_ref()), |ui| {
            egui::Frame::new()
                .fill(fill)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(radius)
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    let width = ui.available_width().max(0.0);
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing.y = 0.0;

                    let icon_size = icon_px(16.0);
                    let header_h = ui_row(20.0).max(icon_size);
                    let (header, header_resp) =
                        ui.allocate_exact_size(Vec2::new(width, header_h), Sense::hover());
                    let cy = header.center().y;
                    let mut name_cut = false;
                    if width >= icon_size {
                        paint_file_icon(
                            ui,
                            FileIcon::for_name(name),
                            Pos2::new(header.left() + icon_size * 0.5, cy),
                            16.0,
                        );
                        let text_left = header.left() + icon_size + 8.0;
                        let text_room = (header.right() - text_left).max(0.0);
                        let name_font = ui_font(Weight::Medium, 13.0);
                        let full_name_w =
                            cached_no_wrap_galley(ui.painter(), name, name_font.clone(), p.foreground)
                                .size()
                                .x;
                        if text_room > 8.0 {
                            paint_truncated_text(
                                ui.painter(),
                                text_left,
                                cy,
                                text_room,
                                name,
                                name_font,
                                p.foreground,
                            );
                        }
                        name_cut = full_name_w > text_room;
                    } else {
                        name_cut = true;
                    }
                    if name_cut || name != card.path.as_ref() {
                        tooltip(header_resp, p, card.path.as_ref(), None);
                    }

                    if name != card.path.as_ref() {
                        ui.add_space(3.0);
                        let (path_rect, path_resp) =
                            ui.allocate_exact_size(Vec2::new(width, ui_row(16.0)), Sense::hover());
                        let (_, is_cut) = paint_path(
                            ui.painter(),
                            path_rect.left(),
                            path_rect.center().y,
                            path_rect.width(),
                            card.path.as_ref(),
                            ui_mono(11.5),
                            muted_color,
                        );
                        if is_cut {
                            tooltip(path_resp, p, card.path.as_ref(), None);
                        }
                    }

                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::splat(8.0);
                        if can_download {
                            let save = TextButton::new(ButtonKind::Primary, "Save to Downloads")
                                .icon(Icon::ArrowDown)
                                .show(ui, p);
                            download = tooltip(
                                save,
                                p,
                                "Save a copy to your Downloads folder",
                                None,
                            )
                            .clicked();
                        }
                        let copy_id = ui.make_persistent_id("copy_path_btn");
                        let now = ui.input(|i| i.time);
                        let copied = ui
                            .data(|d| d.get_temp::<f64>(copy_id.with("copied_at")))
                            .is_some_and(|at| now - at < 1.5);
                        if copied {
                            ui.ctx()
                                .request_repaint_after(std::time::Duration::from_millis(250));
                        }
                        let (copy_icon, copy_label, copy_tip) = if copied {
                            (Icon::Check, "Copied", "Path copied to clipboard")
                        } else {
                            (Icon::Copy, "Copy path", "Copy relative path")
                        };
                        let copy = TextButton::new(ButtonKind::Secondary, copy_label)
                            .icon(copy_icon)
                            .show(ui, p);
                        if tooltip(copy, p, copy_tip, None).clicked() {
                            crate::clipboard::write_clipboard_text(ui.ctx(), card.path.as_ref());
                            mark_copied(ui, copy_id);
                            crate::browser::request_toast(ui.ctx(), Toast::done("Copied path"));
                        }
                    });
                })
        })
        .inner;
    if let Some(g) = p.glass {
        super::glass::paint_glass_overlay_chrome(
            ui.painter(),
            shown.response.rect,
            f32::from(radius.nw),
            g,
            0.78,
        );
    }
    download
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Palette, ThemeKind};
    use egui::{Pos2, RawInput, Rect, Vec2};

    #[test]
    fn only_explicit_artifacts_become_cards() {
        let artifact = "```hexu-artifact\n{\"path\":\"out/report.zip\"}\n```";
        assert_eq!(parse(artifact).unwrap().path, "out/report.zip");
        let crlf = "```hexu-artifact\r\n{\"path\":\"out/report.zip\"}\r\n```";
        assert_eq!(parse(crlf).unwrap().path, "out/report.zip");
        for text in [
            "[Report](file:///tmp/report.zip)",
            "```hexu-artifact\n{\"path\":\"../report.zip\"}\n```",
            "```hexu-artifact\n{\"path\":\"/tmp/report.zip\"}\n```",
            "```hexu-artifact\n{\"path\":\"a/../report.zip\"}\n```",
            "prefix\n```hexu-artifact\n{\"path\":\"out/report.zip\"}\n```",
        ] {
            assert!(parse(text).is_none(), "{text}");
        }
    }

    #[test]
    fn narrow_width_wraps_actions_without_overflowing_card() {
        let ctx = egui::Context::default();
        let palette = Palette::for_theme(ThemeKind::Light);
        let card = parse("```hexu-artifact\n{\"path\":\"deep/nested/folder/with/a/very_long_report_name.zip\"}\n```").unwrap();
        let mut narrow_h = 0.0;
        let mut wide_h = 0.0;
        for (width, out_h) in [(180.0, &mut narrow_h), (480.0, &mut wide_h)] {
            let mut output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 300.0))),
                    ..Default::default()
                },
                |ui| {
                    ui.set_max_width(width);
                    let top = ui.cursor().top();
                    let _ = show(ui, &palette, &card, true);
                    *out_h = ui.cursor().top() - top;
                },
            );
            output.textures_delta.clear();
        }
        assert!(narrow_h > wide_h + 20.0, "expected buttons to wrap on narrow width: narrow={narrow_h}, wide={wide_h}");
    }

    #[test]
    fn ultra_narrow_and_multi_card_renders_cleanly() {
        let ctx = egui::Context::default();
        let palette = Palette::for_theme(ThemeKind::PaseoDark);
        let a = parse("```hexu-artifact\n{\"path\":\"out/a.zip\"}\n```").unwrap();
        let b = parse("```hexu-artifact\n{\"path\":\"out/b.zip\"}\n```").unwrap();
        let mut output = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(32.0, 300.0))),
                ..Default::default()
            },
            |ui| {
                ui.set_max_width(32.0);
                assert!(!show(ui, &palette, &a, false));
                assert!(!show(ui, &palette, &b, true));
            },
        );
        output.textures_delta.clear();
        assert_eq!(file_name("out/nested/report.zip"), "report.zip");
        assert_eq!(file_name("out\\nested\\report.zip"), "report.zip");
    }

    #[test]
    fn copy_path_writes_clipboard_and_shows_copied_feedback() {
        use egui::{Event, Modifiers, OutputCommand, PointerButton};
        let ctx = egui::Context::default();
        let palette = Palette::for_theme(ThemeKind::Light);
        let card = parse("```hexu-artifact\n{\"path\":\"out/report.zip\"}\n```").unwrap();
        let run = |events| {
            let mut output = ctx.run_ui(
                RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 200.0))),
                    ..Default::default()
                },
                |ui| {
                    let _ = show(ui, &palette, &card, false);
                },
            );
            output.textures_delta.clear();
            (output.shapes, output.platform_output.commands)
        };
        let (shapes, _) = run(Vec::new());
        let copy_pos = shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Copy path" => {
                    Some(text.pos + Vec2::new(12.0, 6.0))
                }
                _ => None,
            })
            .expect("Copy path button");
        let _ = run(vec![
            Event::PointerMoved(copy_pos),
            Event::PointerButton {
                pos: copy_pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ]);
        let (_, commands) = run(vec![Event::PointerButton {
            pos: copy_pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]);
        assert!(
            commands
                .iter()
                .any(|cmd| matches!(cmd, OutputCommand::CopyText(text) if text == "out/report.zip")),
            "{commands:?}"
        );

        let (after, _) = run(Vec::new());
        let has_copied_label = after.iter().any(|shape| match &shape.shape {
            egui::Shape::Text(text) => text.galley.text() == "Copied",
            _ => false,
        });
        assert!(has_copied_label, "expected Copy path button to show Copied feedback");
    }
}
