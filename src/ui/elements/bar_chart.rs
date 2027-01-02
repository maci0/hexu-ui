//! GPU-rendered `BarChart` and `DeltaWaterfall` component.
//!
//! Supports Vertical, Horizontal, and Waterfall modes with semantic positive/negative delta coloring,
//! baseline zero-axis, formatted delta value labels, hover callout, and click-to-select.

use super::axes::{
    PlotMargins, PlotTransform, paint_axes, paint_callout_card, paint_horizontal_reference,
    paint_plot_frame,
};
use super::math::{format_compact, nice_linear_bounds};
use super::model::{BarChartMode, BarChartSpec, Direction, ElementEvent};
use super::palette::{series_style, tone_color};
use crate::theme::{Palette, ui_font, ui_mono};
use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo};
use fastframe_fonts::Weight;

pub fn show(ui: &mut Ui, p: &Palette, raw_spec: &BarChartSpec) -> ElementEvent {
    let (spec, _report) = raw_spec.sanitized();

    super::heading(ui, p, &spec.title, &spec.subtitle, 4.0);

    let avail_w = ui.available_width().max(200.0).floor();
    let (outer, resp) = ui.allocate_exact_size(Vec2::new(avail_w, spec.height), Sense::click());
    resp.widget_info(|| {
        WidgetInfo::labeled(
            Role::Image,
            true,
            if spec.title.is_empty() {
                "Bar chart".to_owned()
            } else {
                format!("Bar chart: {}", spec.title)
            },
        )
    });

    let painter = ui.painter_at(outer);
    paint_plot_frame(&painter, p, outer, resp.has_focus());

    if spec.bars.is_empty() {
        painter.text(
            outer.center(),
            Align2::CENTER_CENTER,
            "No bars to display",
            ui_font(Weight::Medium, 12.0),
            p.foreground_muted,
        );
        return ElementEvent::None;
    }

    let bar_color = |idx: usize, value: f64, tone: Option<super::model::SemanticTone>| -> Color32 {
        if let Some(t) = tone {
            return tone_color(p, t);
        }
        if spec.mode == BarChartMode::Waterfall {
            let good = match spec.direction {
                Direction::Minimize => value < 0.0,
                Direction::Maximize => value > 0.0,
            };
            if value.abs() <= f64::EPSILON {
                p.foreground_extra_muted
            } else if good {
                p.status_success
            } else {
                p.status_danger
            }
        } else {
            series_style(p, idx, None, super::model::MarkerShape::Square).color
        }
    };

    let mut event = ElementEvent::None;
    let pointer = resp.hover_pos().or_else(|| resp.clicked().then(|| resp.interact_pointer_pos()).flatten());

    if spec.mode == BarChartMode::Horizontal {
        let label_col = (avail_w * 0.28).clamp(84.0, 160.0);
        let plot = Rect::from_min_max(
            Pos2::new(outer.left() + label_col + 8.0, outer.top() + 12.0),
            Pos2::new(outer.right() - 56.0, outer.bottom() - 16.0),
        );
        let mut lo = 0.0_f64;
        let mut hi = 0.0_f64;
        for b in &spec.bars {
            lo = lo.min(b.value);
            hi = hi.max(b.value);
        }
        let scale = nice_linear_bounds(lo, hi, 4);
        let zero_x = plot.left() + scale.to_norm(0.0).unwrap_or(0.0) * plot.width();
        let row_h = (plot.height() / spec.bars.len().max(1) as f32).clamp(14.0, 32.0);
        let bar_h = (row_h * 0.64).max(6.0);

        painter.line_segment(
            [Pos2::new(zero_x, plot.top()), Pos2::new(zero_x, plot.bottom())],
            Stroke::new(1.0, p.border_accent),
        );

        let mut hovered_hit = None;
        for (idx, bar) in spec.bars.iter().enumerate() {
            let cy = plot.top() + (idx as f32 + 0.5) * row_h;
            if cy > plot.bottom() {
                break;
            }
            painter.text(
                Pos2::new(plot.left() - 8.0, cy),
                Align2::RIGHT_CENTER,
                &bar.label,
                ui_font(Weight::Medium, 11.0),
                p.foreground_muted,
            );
            let vx = plot.left() + scale.to_norm(bar.value).unwrap_or(0.0) * plot.width();
            let rect = Rect::from_min_max(
                Pos2::new(zero_x.min(vx), cy - bar_h * 0.5),
                Pos2::new(zero_x.max(vx).max(zero_x.min(vx) + 2.0), cy + bar_h * 0.5),
            );
            let col = bar_color(idx, bar.value, bar.tone);
            let hot = pointer.is_some_and(|pt| rect.expand(4.0).contains(pt));
            painter.rect_filled(rect, CornerRadius::same(3), if hot { col } else { col.gamma_multiply(0.88) });
            if hot {
                painter.rect_stroke(rect, CornerRadius::same(3), Stroke::new(1.5, p.foreground), StrokeKind::Outside);
                hovered_hit = Some((idx, rect.center(), bar, col));
            }
            if spec.show_values {
                let lbl = if !bar.delta_label.is_empty() {
                    bar.delta_label.clone()
                } else {
                    format_compact(bar.value)
                };
                painter.text(
                    Pos2::new(rect.right() + 5.0, cy),
                    Align2::LEFT_CENTER,
                    lbl,
                    ui_mono(10.0),
                    p.foreground_muted,
                );
            }
        }

        if let Some((idx, anchor, bar, _)) = hovered_hit {
            let mut lines = vec![(format!("value: {}", format_compact(bar.value)), p.foreground)];
            if !bar.delta_label.is_empty() {
                lines.push((format!("delta: {}", bar.delta_label), p.accent_bright));
            }
            if !bar.annotation.is_empty() {
                lines.push((bar.annotation.clone(), p.foreground_muted));
            }
            paint_callout_card(&painter, p, outer, anchor, &bar.label, &lines);
            if resp.clicked() {
                event = ElementEvent::BarSelected {
                    element_id: spec.id.clone(),
                    bar_index: idx,
                    bar_id: bar.id.clone(),
                    value: bar.value,
                    action_id: bar.action_id.clone(),
                };
            }
        }
        return event;
    }

    // Vertical & Waterfall modes
    let mut y_min = 0.0_f64;
    let mut y_max = 0.0_f64;
    for bar in &spec.bars {
        y_min = y_min.min(bar.value);
        y_max = y_max.max(bar.value);
    }
    if let Some(b) = spec.baseline {
        y_min = y_min.min(b);
        y_max = y_max.max(b);
    }

    let inner = PlotMargins::STANDARD.inner_rect(outer);
    let x_scale = nice_linear_bounds(0.0, spec.bars.len().max(1) as f64, 2);
    let y_scale = nice_linear_bounds(y_min, y_max, 5);
    let tx = PlotTransform {
        rect: inner,
        x_scale,
        y_scale,
    };

    // Draw Y gridlines + ticks (custom category labels along X)
    let mut no_x_ticks = tx.clone();
    no_x_ticks.x_scale.ticks.clear();
    paint_axes(&painter, p, outer, &no_x_ticks, &spec.x_label, &spec.y_label);

    let zero_y = tx.y_to_screen(0.0).unwrap_or(inner.bottom()).clamp(inner.top(), inner.bottom());
    painter.line_segment(
        [Pos2::new(inner.left(), zero_y), Pos2::new(inner.right(), zero_y)],
        Stroke::new(1.25, p.border_accent),
    );
    if let Some(b) = spec.baseline
        && let Some(by) = tx.y_to_screen(b)
    {
        paint_horizontal_reference(&painter, p, inner, by, p.foreground_muted, &format!("Base {}", format_compact(b)));
    }

    let count = spec.bars.len();
    let slot_w = inner.width() / count.max(1) as f32;
    let bar_w = (slot_w * 0.68).clamp(3.0, 44.0);
    let mut hovered_hit = None;
    let mut last_lbl_right = f32::NEG_INFINITY;

    for (idx, bar) in spec.bars.iter().enumerate() {
        let cx = inner.left() + (idx as f32 + 0.5) * slot_w;
        let val_y = tx.y_to_screen(bar.value).unwrap_or(zero_y).clamp(inner.top(), inner.bottom());
        let top = zero_y.min(val_y);
        let bottom = zero_y.max(val_y).max(top + 2.0);
        let rect = Rect::from_min_max(Pos2::new(cx - bar_w * 0.5, top), Pos2::new(cx + bar_w * 0.5, bottom));

        let col = bar_color(idx, bar.value, bar.tone);
        let hot = pointer.is_some_and(|pt| {
            pt.x >= cx - slot_w * 0.5 && pt.x <= cx + slot_w * 0.5 && inner.y_range().contains(pt.y)
        });
        painter.rect_filled(rect, CornerRadius::same(3), if hot { col } else { col.gamma_multiply(0.88) });
        if hot {
            painter.rect_stroke(rect, CornerRadius::same(3), Stroke::new(1.5, p.foreground), StrokeKind::Outside);
            hovered_hit = Some((idx, Pos2::new(cx, val_y), bar));
        }

        if spec.show_values && slot_w >= 26.0 {
            let lbl = if !bar.delta_label.is_empty() {
                bar.delta_label.clone()
            } else {
                format_compact(bar.value)
            };
            let text_y = if bar.value >= 0.0 {
                (top - 3.0).max(inner.top() + 10.0)
            } else {
                (bottom + 11.0).min(inner.bottom() - 2.0)
            };
            painter.text(
                Pos2::new(cx, text_y),
                Align2::CENTER_BOTTOM,
                lbl,
                ui_mono(9.5),
                p.foreground_muted,
            );
        }

        // Category label on X-axis (avoid collisions)
        let approx_w = (bar.label.len() as f32) * 5.8 + 6.0;
        if cx - approx_w * 0.5 >= last_lbl_right {
            painter.text(
                Pos2::new(cx, inner.bottom() + 4.0),
                Align2::CENTER_TOP,
                &bar.label,
                ui_mono(9.5),
                p.foreground_muted,
            );
            last_lbl_right = cx + approx_w * 0.5;
        }
    }

    if let Some((idx, anchor, bar)) = hovered_hit {
        let unit = if spec.y_unit.is_empty() { "" } else { &spec.y_unit };
        let mut lines = vec![(format!("value: {} {unit}", format_compact(bar.value)).trim().to_owned(), p.foreground)];
        if !bar.delta_label.is_empty() {
            lines.push((format!("delta: {}", bar.delta_label), p.accent_bright));
        }
        if !bar.annotation.is_empty() {
            lines.push((bar.annotation.clone(), p.foreground_muted));
        }
        paint_callout_card(&painter, p, outer, anchor, &bar.label, &lines);
        if resp.clicked() {
            event = ElementEvent::BarSelected {
                element_id: spec.id.clone(),
                bar_index: idx,
                bar_id: bar.id.clone(),
                value: bar.value,
                action_id: bar.action_id.clone(),
            };
        }
    }

    event
}
