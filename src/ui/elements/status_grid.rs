//! Compact responsive multi-column status pill matrix (`StatusGrid`) with filter chips,
//! semantic status indicators, badges, tooltips, and click actions.

use super::model::{ElementEvent, ItemStatus, SemanticTone, StatusFilterChip, StatusGridSpec};
use super::palette::{plot_surface_fill, tone_bg, tone_color};
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_mono};
use crate::ui::widgets::{
    hover_fill, paint_icon, paint_spinner, row_galley_top, tool_chip, truncated_galley,
};
use egui::{CornerRadius, CursorIcon, Margin, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;

fn default_status_tone(status: ItemStatus) -> SemanticTone {
    match status {
        ItemStatus::Running => SemanticTone::Accent,
        ItemStatus::Pass => SemanticTone::Success,
        ItemStatus::Fail => SemanticTone::Danger,
        ItemStatus::Conflict | ItemStatus::Timeout => SemanticTone::Warning,
        ItemStatus::Skip | ItemStatus::Pending => SemanticTone::Neutral,
    }
}

fn status_label(status: ItemStatus) -> &'static str {
    match status {
        ItemStatus::Pending => "pending",
        ItemStatus::Running => "running",
        ItemStatus::Pass => "pass",
        ItemStatus::Fail => "fail",
        ItemStatus::Conflict => "conflict",
        ItemStatus::Timeout => "timeout",
        ItemStatus::Skip => "skip",
    }
}

fn matches_filter(
    item_status: ItemStatus,
    item_group: &str,
    active_chip: Option<&StatusFilterChip>,
) -> bool {
    let Some(chip) = active_chip else {
        return true;
    };
    if let Some(target_status) = chip.status {
        return item_status == target_status;
    }
    let id = chip.id.trim();
    if id.is_empty() || id.eq_ignore_ascii_case("all") {
        return true;
    }
    status_label(item_status).eq_ignore_ascii_case(id)
        || (!item_group.is_empty() && item_group.eq_ignore_ascii_case(id))
}

fn paint_status_glyph(ui: &Ui, p: &Palette, center: Pos2, status: ItemStatus, tint: egui::Color32) {
    match status {
        ItemStatus::Running => {
            let time = ui.input(|i| i.time);
            paint_spinner(ui.painter(), center, 5.5, tint, time);
        }
        ItemStatus::Pass => paint_icon(ui, Icon::Check, center, 12.0, tint),
        ItemStatus::Fail => paint_icon(ui, Icon::X, center, 12.0, tint),
        ItemStatus::Conflict => paint_icon(ui, Icon::GitFork, center, 12.0, tint),
        ItemStatus::Timeout => paint_icon(ui, Icon::Clock, center, 12.0, tint),
        ItemStatus::Skip => paint_icon(ui, Icon::Minus, center, 11.0, p.foreground_muted),
        ItemStatus::Pending => {
            ui.painter()
                .circle_filled(center, 2.4, p.foreground_extra_muted);
        }
    }
}

pub fn show(ui: &mut Ui, p: &Palette, raw_spec: &StatusGridSpec) -> ElementEvent {
    let (spec, _) = raw_spec.sanitized();
    let mut event = ElementEvent::None;

    let state_id = ui.make_persistent_id(("el_status_grid_filter", &spec.id, &spec.title));
    let mut active_filter = ui.ctx().data_mut(|d| {
        d.get_temp::<String>(state_id)
            .unwrap_or_else(|| spec.active_filter.clone())
    });

    super::heading(ui, p, &spec.title, &spec.subtitle, 6.0);

    if !spec.filters.is_empty() {
        if active_filter.is_empty() {
            active_filter = spec.filters[0].id.clone();
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);
            for chip in &spec.filters {
                let on = chip.id == active_filter;
                let count = chip.count.unwrap_or_else(|| {
                    spec.items
                        .iter()
                        .filter(|it| matches_filter(it.status, &it.group, Some(chip)))
                        .count()
                });
                let text = format!("{} {}", chip.label, count);
                let resp = tool_chip(ui, p, None, &text, on, &chip.label);
                if resp.clicked() {
                    active_filter = chip.id.clone();
                    if !chip.action_id.is_empty() {
                        let mid = super::next_mutation_id(ui, &spec.id);
                        event = ElementEvent::action_meta(
                            chip.action_id.clone(),
                            spec.revision,
                            Some(mid),
                            None,
                        );
                    }
                }
            }
        });
        ui.add_space(6.0);
    }

    let active_chip = spec.filters.iter().find(|f| f.id == active_filter);
    let visible: Vec<&super::model::StatusGridItem> = spec
        .items
        .iter()
        .filter(|it| matches_filter(it.status, &it.group, active_chip))
        .collect();

    let avail_w = ui.available_width().max(180.0);
    let radius = if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(10)
    };
    let pill_radius = if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(6)
    };

    egui::Frame::new()
        .fill(plot_surface_fill(p))
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(radius)
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            let inner_w = (avail_w - 20.0).max(140.0);
            ui.set_width(inner_w);

            if visible.is_empty() {
                ui.label(
                    egui::RichText::new(&spec.empty_text)
                        .font(ui_font(Weight::Regular, 12.0))
                        .color(p.foreground_muted),
                );
                return;
            }

            let gap = 6.0_f32;
            let auto_cols = ((inner_w + gap) / 142.0).floor().max(1.0) as usize;
            let cols = if spec.columns > 0 {
                spec.columns.min(auto_cols.max(1)).max(1)
            } else {
                auto_cols.clamp(1, 8)
            };
            let cell_w = ((inner_w - gap * (cols - 1) as f32) / cols as f32)
                .floor()
                .max(84.0);
            let cell_h = 28.0_f32;

            for (row_idx, chunk) in visible.chunks(cols).enumerate() {
                if row_idx > 0 {
                    ui.add_space(gap);
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(gap, 0.0);
                    for item in chunk {
                        let tone = item.tone.unwrap_or_else(|| default_status_tone(item.status));
                        let tint = tone_color(p, tone);
                        let clickable = !item.action_id.is_empty();
                        let sense = if clickable { Sense::click() } else { Sense::hover() };
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(cell_w, cell_h), sense);

                        let base_fill = match item.status {
                            ItemStatus::Pending | ItemStatus::Skip => p.surface0.gamma_multiply(0.55),
                            _ => tone_bg(p, tone),
                        };
                        let fill = if resp.hovered() && clickable {
                            base_fill.blend(hover_fill(p))
                        } else {
                            base_fill
                        };
                        let stroke_color = if resp.hovered() && clickable {
                            tint.gamma_multiply(0.65)
                        } else {
                            p.border.gamma_multiply(0.65)
                        };
                        ui.painter().rect(
                            rect,
                            pill_radius,
                            fill,
                            Stroke::new(1.0, stroke_color),
                            StrokeKind::Inside,
                        );
                        if clickable && resp.hovered() {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }

                        // Status indicator icon
                        let icon_center = Pos2::new(rect.left() + 13.0, rect.center().y);
                        paint_status_glyph(ui, p, icon_center, item.status, tint);

                        // Optional trailing badge or ×N count
                        let suffix = if !item.badge.is_empty() {
                            item.badge.clone()
                        } else if let Some(n) = item.count.filter(|&n| n > 0) {
                            format!("x{n}")
                        } else {
                            String::new()
                        };
                        let mut right_edge = rect.right() - 7.0;
                        if !suffix.is_empty() {
                            let badge_galley = ui.painter().layout_no_wrap(
                                suffix,
                                ui_mono(10.5),
                                p.foreground_muted,
                            );
                            let bw = badge_galley.size().x + 8.0;
                            let bh = 16.0;
                            let b_rect = Rect::from_min_size(
                                Pos2::new(right_edge - bw, rect.center().y - bh * 0.5),
                                Vec2::new(bw, bh),
                            );
                            ui.painter().rect_filled(
                                b_rect,
                                CornerRadius::same(4),
                                p.surface2.gamma_multiply(0.85),
                            );
                            ui.painter().galley(
                                Pos2::new(
                                    b_rect.left() + 4.0,
                                    row_galley_top(ui.painter(), b_rect.center().y, &badge_galley),
                                ),
                                badge_galley,
                                p.foreground_muted,
                            );
                            right_edge = b_rect.left() - 5.0;
                        }

                        // Truncated name
                        let text_left = rect.left() + 24.0;
                        let max_name_w = (right_edge - text_left).max(16.0);
                        let name_color = match item.status {
                            ItemStatus::Pending | ItemStatus::Skip => p.foreground_muted,
                            _ => p.foreground,
                        };
                        let name_galley = truncated_galley(
                            ui.painter(),
                            &item.name,
                            ui_font(Weight::Medium, 11.5),
                            name_color,
                            max_name_w,
                        );
                        ui.painter().galley(
                            Pos2::new(
                                text_left,
                                row_galley_top(ui.painter(), rect.center().y, &name_galley),
                            ),
                            name_galley,
                            name_color,
                        );

                        if clickable && resp.clicked() {
                            let mid = super::next_mutation_id(ui, &spec.id);
                            event = ElementEvent::action_meta(
                                item.action_id.clone(),
                                spec.revision,
                                Some(mid),
                                None,
                            );
                        }

                        // Rich hover tooltip
                        if resp.hovered() {
                            let mut tip = format!("{} [{}]", item.name, status_label(item.status));
                            if !item.group.is_empty() {
                                tip.push_str(&format!("\nGroup: {}", item.group));
                            }
                            if !item.detail.is_empty() {
                                tip.push_str(&format!("\n{}", item.detail));
                            }
                            resp.on_hover_text(tip);
                        }
                    }
                });
            }
        });

    ui.ctx().data_mut(|d| d.insert_temp(state_id, active_filter));
    event
}
