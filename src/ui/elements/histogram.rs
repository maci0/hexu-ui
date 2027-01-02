//! GPU-rendered `Histogram` / `DistributionPlot` component.
//!
//! Renders binned frequency bars with p50, p95, and p99 vertical reference markers,
//! summary statistics strip, and interactive bin hover readout.

use super::axes::{
    PlotMargins, PlotTransform, paint_axes, paint_callout_card, paint_plot_frame,
    paint_vertical_reference,
};
use super::math::{compute_histogram, format_compact, nice_linear_bounds};
use super::model::{ElementEvent, HistogramSpec};
use crate::theme::{Palette, ui_font, ui_mono};
use egui::{Align2, CornerRadius, Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo};
use fastframe_fonts::Weight;

pub fn show(ui: &mut Ui, p: &Palette, raw_spec: &HistogramSpec) -> ElementEvent {
    let (spec, _report) = raw_spec.sanitized();
    let hist = compute_histogram(&spec.values, spec.bin_count);

    super::heading(ui, p, &spec.title, &spec.subtitle, 4.0);

    let avail_w = ui.available_width().max(200.0).floor();
    let (outer, resp) = ui.allocate_exact_size(Vec2::new(avail_w, spec.height), Sense::hover());
    resp.widget_info(|| {
        WidgetInfo::labeled(
            Role::Image,
            true,
            if spec.title.is_empty() {
                "Histogram".to_owned()
            } else {
                format!("Histogram: {}", spec.title)
            },
        )
    });

    let painter = ui.painter_at(outer);
    paint_plot_frame(&painter, p, outer, resp.has_focus());

    let Some(stats) = &hist.stats else {
        painter.text(
            outer.center(),
            Align2::CENTER_CENTER,
            "No samples for distribution",
            ui_font(Weight::Medium, 12.0),
            p.foreground_muted,
        );
        return ElementEvent::None;
    };

    let x_min = hist.bins.first().map_or(stats.min, |b| b.start);
    let x_max = hist.bins.last().map_or(stats.max, |b| b.end);
    let x_scale = nice_linear_bounds(x_min, x_max, 6);
    let y_scale = nice_linear_bounds(0.0, hist.max_count.max(1) as f64, 4);

    let inner = PlotMargins::STANDARD.inner_rect(outer);
    let tx = PlotTransform {
        rect: inner,
        x_scale,
        y_scale,
    };
    paint_axes(&painter, p, outer, &tx, &spec.x_label, &spec.y_label);

    let clipped = painter.with_clip_rect(inner);
    let pointer = resp.hover_pos();
    let mut hovered_bin = None;

    for (idx, bin) in hist.bins.iter().enumerate() {
        let Some(x0) = tx.x_to_screen(bin.start) else { continue };
        let Some(x1) = tx.x_to_screen(bin.end) else { continue };
        let top = tx.y_to_screen(bin.count as f64).unwrap_or(inner.bottom());
        let pad = if (x1 - x0) > 4.0 { 1.0 } else { 0.0 };
        let rect = Rect::from_min_max(
            Pos2::new(x0 + pad, top.min(inner.bottom())),
            Pos2::new((x1 - pad).max(x0 + 1.5), inner.bottom()),
        );
        let hot = pointer.is_some_and(|pt| pt.x >= x0 && pt.x <= x1 && inner.y_range().contains(pt.y));
        let fill = if hot {
            p.accent
        } else {
            p.accent.gamma_multiply(if p.dark { 0.72 } else { 0.78 })
        };
        clipped.rect_filled(rect, CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, fill);
        if hot {
            clipped.rect_stroke(rect, CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, Stroke::new(1.25, p.foreground), StrokeKind::Outside);
            hovered_bin = Some((idx, Pos2::new(rect.center().x, rect.top()), bin));
        }
    }

    // p50, p95, p99 reference lines
    if spec.show_quantiles {
        let unit = if spec.unit.is_empty() {
            String::new()
        } else {
            format!(" {}", spec.unit)
        };
        let markers = [
            ("p50", stats.p50, p.status_success, 0.0),
            ("p95", stats.p95, p.status_warning, 18.0),
            ("p99", stats.p99, p.status_danger, 36.0),
        ];
        for (name, val, col, offset) in markers {
            if let Some(x) = tx.x_to_screen(val) {
                paint_vertical_reference(
                    &painter,
                    p,
                    inner,
                    x,
                    col,
                    &format!("{name} {}{unit}", format_compact(val)),
                    offset,
                );
            }
        }
    }

    if let Some((_, anchor, bin)) = hovered_bin {
        let unit = if spec.unit.is_empty() { "" } else { &spec.unit };
        let pct = (bin.count as f64 / stats.count.max(1) as f64) * 100.0;
        let lines = vec![
            (
                format!("[{}, {}] {unit}", format_compact(bin.start), format_compact(bin.end))
                    .trim()
                    .to_owned(),
                p.foreground,
            ),
            (format!("count: {} ({pct:.1}%)", bin.count), p.accent_bright),
        ];
        paint_callout_card(&painter, p, outer, anchor, "Bin", &lines);
    }

    if spec.show_stats {
        ui.add_space(4.0);
        let unit = if spec.unit.is_empty() {
            String::new()
        } else {
            format!(" {}", spec.unit)
        };
        ui.label(
            egui::RichText::new(format!(
                "n={}  mean={}{unit}  std={}{unit}  p50={}{unit}  p95={}{unit}  p99={}{unit}",
                stats.count,
                format_compact(stats.mean),
                format_compact(stats.stddev),
                format_compact(stats.p50),
                format_compact(stats.p95),
                format_compact(stats.p99),
            ))
            .font(ui_mono(10.5))
            .color(p.foreground_muted),
        );
    }

    ElementEvent::None
}
