//! Multi-segment horizontal progress bar (`SegmentedProgress`) supporting both continuous
//! proportional bars (e.g. pass/fail/conflict/timeout/pending) and discrete block bars.

use super::model::{ElementEvent, SegmentedProgressSpec};
use super::palette::tone_color;
use crate::plugin_aot::parse_css_color;
use crate::theme::{Palette, ui_font, ui_mono};
use egui::{CornerRadius, CursorIcon, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;

fn format_compact_value(v: f64) -> String {
    if !v.is_finite() {
        return "0".to_owned();
    }
    if v.fract().abs() < 1e-6 && v.abs() < 1e12 {
        format!("{}", v.round() as i64)
    } else if v.abs() >= 100.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.2}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

pub fn show(ui: &mut Ui, p: &Palette, raw_spec: &SegmentedProgressSpec) -> ElementEvent {
    let (spec, _) = raw_spec.sanitized();
    let mut event = ElementEvent::None;
    let segment_color = |seg: &super::model::ProgressSegment| {
        seg.color.as_deref().and_then(parse_css_color)
            .filter(|c| c.a() > 0)
            .unwrap_or_else(|| tone_color(p, seg.tone))
    };

    let has_header =
        !spec.title.is_empty() || !spec.subtitle.is_empty() || !spec.caption.is_empty();
    if has_header {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
            if !spec.title.is_empty() {
                ui.label(
                    egui::RichText::new(&spec.title)
                        .font(ui_font(Weight::SemiBold, 12.5))
                        .color(p.foreground),
                );
            }
            if !spec.subtitle.is_empty() {
                ui.label(
                    egui::RichText::new(&spec.subtitle)
                        .font(ui_font(Weight::Regular, 11.5))
                        .color(p.foreground_muted),
                );
            }
            if !spec.caption.is_empty() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(&spec.caption)
                            .font(ui_mono(11.5))
                            .color(p.foreground_muted),
                    );
                });
            }
        });
        ui.add_space(5.0);
    }

    let sum: f64 = spec.segments.iter().map(|s| s.value).sum();
    let denom = spec.total.unwrap_or(sum).max(sum);
    let avail_w = ui.available_width().max(80.0);
    let bar_h = spec.bar_height;
    let radius = if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same((bar_h * 0.5).round().clamp(2.0, 8.0) as u8)
    };

    let (bar_rect, bar_resp) =
        ui.allocate_exact_size(Vec2::new(avail_w, bar_h), Sense::click_and_drag());

    let hovered_pos = bar_resp.hover_pos();
    let mut hovered_seg: Option<usize> = None;
    if let Some(block_count) = spec.blocks {
        let gap = 2.0_f32;
        let cell_w = ((avail_w - gap * (block_count.saturating_sub(1) as f32))
            / block_count as f32)
            .max(2.0);
        let cell_radius = if p.win2k || p.nextstep {
            CornerRadius::ZERO
        } else {
            CornerRadius::same(2)
        };

        // Precompute segment color per discrete block
        let mut block_owners: Vec<Option<usize>> = Vec::with_capacity(block_count);
        if denom > 0.0 {
            let mut acc = 0.0_f64;
            let mut filled_blocks = 0usize;
            for (idx, seg) in spec.segments.iter().enumerate() {
                if seg.value <= 0.0 {
                    continue;
                }
                acc += seg.value;
                let target = ((acc / denom) * block_count as f64)
                    .round()
                    .clamp(0.0, block_count as f64) as usize;
                let target = if seg.value > 0.0 && target == filled_blocks && filled_blocks < block_count {
                    filled_blocks + 1
                } else {
                    target
                };
                while block_owners.len() < target.min(block_count) {
                    block_owners.push(Some(idx));
                }
                filled_blocks = block_owners.len();
            }
        }
        while block_owners.len() < block_count {
            block_owners.push(None);
        }

        for (i, owner) in block_owners.iter().enumerate() {
            let x = bar_rect.left() + i as f32 * (cell_w + gap);
            let cell = Rect::from_min_size(Pos2::new(x, bar_rect.top()), Vec2::new(cell_w, bar_h));
            if let Some(idx) = owner {
                let seg = &spec.segments[*idx];
                let color = segment_color(seg);
                ui.painter().rect_filled(cell, cell_radius, color);
                if hovered_pos.is_some_and(|pos| cell.contains(pos)) {
                    hovered_seg = Some(*idx);
                }
            } else {
                ui.painter().rect_filled(cell, cell_radius, p.surface2);
                ui.painter().rect_stroke(
                    cell,
                    cell_radius,
                    Stroke::new(0.75, p.border.gamma_multiply(0.7)),
                    StrokeKind::Inside,
                );
            }
        }
    } else {
        // Continuous multi-segment bar
        ui.painter().rect_filled(bar_rect, radius, p.surface2);
        let mut cursor_x = bar_rect.left();

        if denom > 0.0 {
            let mut visible = spec.segments.iter().enumerate().filter(|(_, seg)| seg.value > 0.0).peekable();
            let mut first = true;
            while let Some((seg_idx, seg)) = visible.next() {
                let frac = (seg.value / denom).clamp(0.0, 1.0) as f32;
                let w = (frac * avail_w).max(2.0).min(bar_rect.right() - cursor_x);
                if w <= 0.0 {
                    continue;
                }
                let seg_rect = Rect::from_min_size(
                    Pos2::new(cursor_x, bar_rect.top()),
                    Vec2::new(w, bar_h),
                );
                let round_end = visible.peek().is_none() && seg_rect.right() >= bar_rect.right() - 1.0;
                let seg_radius = CornerRadius {
                    nw: if first { radius.nw } else { 0 },
                    sw: if first { radius.sw } else { 0 },
                    ne: if round_end { radius.ne } else { 0 },
                    se: if round_end { radius.se } else { 0 },
                };
                let color = segment_color(seg);
                let is_hot = hovered_pos.is_some_and(|pos| seg_rect.contains(pos));
                if is_hot {
                    hovered_seg = Some(seg_idx);
                }
                ui.painter().rect_filled(seg_rect, seg_radius, color);
                if !first {
                    ui.painter().line_segment(
                        [
                            Pos2::new(seg_rect.left(), seg_rect.top()),
                            Pos2::new(seg_rect.left(), seg_rect.bottom()),
                        ],
                        Stroke::new(1.0, p.surface0.gamma_multiply(0.85)),
                    );
                }
                first = false;
                cursor_x += w;
            }
        }

        ui.painter().rect_stroke(
            bar_rect,
            radius,
            Stroke::new(1.0, p.border.gamma_multiply(0.75)),
            StrokeKind::Inside,
        );
    }

    if let Some(idx) = hovered_seg {
        let seg = &spec.segments[idx];
        if !seg.action_id.is_empty() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            if bar_resp.clicked() {
                let mid = super::next_mutation_id(ui, &spec.id);
                event = ElementEvent::action_meta(
                    seg.action_id.clone(),
                    spec.revision,
                    Some(mid),
                    None,
                );
            }
        }
        let pct = if denom > 0.0 {
            (seg.value / denom) * 100.0
        } else {
            0.0
        };
        let tip = if seg.detail.is_empty() {
            format!("{}: {} ({:.1}%)", seg.label, format_compact_value(seg.value), pct)
        } else {
            format!(
                "{}: {} ({:.1}%)\n{}",
                seg.label,
                format_compact_value(seg.value),
                pct,
                seg.detail
            )
        };
        bar_resp.on_hover_text(tip);
    }

    if spec.show_legend && !spec.segments.is_empty() {
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(12.0, 4.0);
            for seg in &spec.segments {
                let color = segment_color(seg);
                let resp = ui
                    .horizontal(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(5.0, 0.0);
                        let (dot_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                        ui.painter().circle_filled(dot_rect.center(), 3.5, color);
                        ui.label(
                            egui::RichText::new(&seg.label)
                                .font(ui_font(Weight::Medium, 11.5))
                                .color(p.foreground_muted),
                        );
                        ui.label(
                            egui::RichText::new(format_compact_value(seg.value))
                                .font(ui_mono(11.5))
                                .color(p.foreground),
                        );
                    })
                    .response;
                if !seg.action_id.is_empty() {
                    let click = resp
                        .interact(Sense::click())
                        .on_hover_cursor(CursorIcon::PointingHand);
                    if click.clicked() {
                        let mid = super::next_mutation_id(ui, &spec.id);
                        event = ElementEvent::action_meta(
                            seg.action_id.clone(),
                            spec.revision,
                            Some(mid),
                            None,
                        );
                    }
                }
            }
        });
    }

    event
}
