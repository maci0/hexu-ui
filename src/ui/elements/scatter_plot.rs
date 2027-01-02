//! GPU-rendered `ScatterPlot` / `ParetoChart` component.
//!
//! Supports 2D tradeoff scatters with shape+color group encoding, optional highlighted Pareto
//! frontier polyline, hover callout, and click-to-select point.

use super::axes::{
    PlotMargins, PlotTransform, paint_axes, paint_callout_card, paint_crosshair, paint_plot_frame,
};
use super::math::{format_compact, nice_linear_bounds, nice_log10_bounds, pareto_frontier};
use super::model::{ElementEvent, ScaleMode, ScatterPlotSpec};
use super::palette::{paint_marker, paint_status_marker, series_style};
use crate::theme::{Palette, ui_font};
use crate::ui::widgets::{Tone, badge};
use egui::{Align2, Pos2, Role, Sense, Shape, Stroke, Ui, Vec2, WidgetInfo};
use fastframe_fonts::Weight;

pub fn show(ui: &mut Ui, p: &Palette, raw_spec: &ScatterPlotSpec) -> ElementEvent {
    let (spec, _report) = raw_spec.sanitized();

    if !spec.title.is_empty() || !spec.subtitle.is_empty() || spec.show_pareto {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
            super::heading_labels(ui, p, &spec.title, &spec.subtitle);
            if spec.show_pareto {
                badge(ui, p, Tone::Success, "Pareto Frontier");
            }
        });
        ui.add_space(4.0);
    }

    if spec.groups.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(10.0, 4.0);
            for (idx, group) in spec.groups.iter().enumerate() {
                if group.label.is_empty() {
                    continue;
                }
                let st = series_style(p, idx, group.color.as_deref(), group.marker);
                let (sw, _) = ui.allocate_exact_size(Vec2::new(12.0, 12.0), Sense::hover());
                paint_marker(ui.painter(), sw.center(), 4.2, st.shape, st.color, p.surface0);
                ui.label(
                    egui::RichText::new(&group.label)
                        .font(ui_font(Weight::Medium, 11.0))
                        .color(p.foreground_muted),
                );
            }
        });
        ui.add_space(4.0);
    }

    let avail_w = ui.available_width().max(200.0).floor();
    let (outer, resp) = ui.allocate_exact_size(Vec2::new(avail_w, spec.height), Sense::click());
    resp.widget_info(|| {
        WidgetInfo::labeled(
            Role::Image,
            true,
            if spec.title.is_empty() {
                "Scatter plot".to_owned()
            } else {
                format!("Scatter plot: {}", spec.title)
            },
        )
    });

    let painter = ui.painter_at(outer);
    paint_plot_frame(&painter, p, outer, resp.has_focus());

    let mut xs = Vec::new();
    let mut ys = Vec::new();
    let mut flat_xy = Vec::new();
    for g in &spec.groups {
        for pt in &g.points {
            xs.push(pt.x);
            ys.push(pt.y);
            flat_xy.push((pt.x, pt.y));
        }
    }

    if flat_xy.is_empty() {
        painter.text(
            outer.center(),
            Align2::CENTER_CENTER,
            "No scatter points",
            ui_font(Weight::Medium, 12.0),
            p.foreground_muted,
        );
        return ElementEvent::None;
    }

    let x_min = xs.iter().copied().fold(f64::INFINITY, f64::min);
    let x_max = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let y_min = ys.iter().copied().fold(f64::INFINITY, f64::min);
    let y_max = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);

    let x_scale = match spec.scale_x {
        ScaleMode::Log10 => nice_log10_bounds(&xs).unwrap_or_else(|| nice_linear_bounds(x_min, x_max, 5)),
        ScaleMode::Linear => nice_linear_bounds(x_min, x_max, 5),
    };
    let y_scale = match spec.scale_y {
        ScaleMode::Log10 => nice_log10_bounds(&ys).unwrap_or_else(|| nice_linear_bounds(y_min, y_max, 5)),
        ScaleMode::Linear => nice_linear_bounds(y_min, y_max, 5),
    };

    let inner = PlotMargins::STANDARD.inner_rect(outer);
    let tx = PlotTransform {
        rect: inner,
        x_scale,
        y_scale,
    };
    paint_axes(&painter, p, outer, &tx, &spec.x_label, &spec.y_label);

    let clipped = painter.with_clip_rect(inner);

    // Highlight Pareto frontier polyline and halos
    let pareto_idx = if spec.show_pareto {
        pareto_frontier(&flat_xy, spec.x_direction, spec.y_direction)
    } else {
        Vec::new()
    };
    if pareto_idx.len() >= 2 {
        let poly: Vec<Pos2> = pareto_idx
            .iter()
            .filter_map(|&i| tx.to_screen(flat_xy[i].0, flat_xy[i].1))
            .collect();
        if poly.len() >= 2 {
            clipped.add(Shape::line(poly, Stroke::new(2.0, p.status_success.gamma_multiply(0.85))));
        }
    }

    let mut flat_cursor = 0usize;
    let mut hits = Vec::new();
    for (g_idx, group) in spec.groups.iter().enumerate() {
        let st = series_style(p, g_idx, group.color.as_deref(), group.marker);
        for (p_idx, pt) in group.points.iter().enumerate() {
            let is_pareto = pareto_idx.contains(&flat_cursor);
            flat_cursor += 1;
            let Some(pos) = tx.to_screen(pt.x, pt.y) else {
                continue;
            };
            let radius = pt.size.unwrap_or(5.0);
            if is_pareto {
                clipped.circle_filled(pos, radius + 4.5, p.status_success.gamma_multiply(0.22));
                clipped.circle_stroke(pos, radius + 3.0, Stroke::new(1.5, p.status_success));
            }
            paint_status_marker(&clipped, p, pos, radius, st.shape, st.color, pt.status, false);
            hits.push((pos, g_idx, p_idx, pt, group.label.as_str(), st.color, is_pareto));
        }
    }

    let mut event = ElementEvent::None;
    let pointer = resp.hover_pos().or_else(|| resp.clicked().then(|| resp.interact_pointer_pos()).flatten());
    if let Some(pos) = pointer
        && inner.contains(pos)
    {
        paint_crosshair(&clipped, inner, pos, p.accent.gamma_multiply(0.4));
        if let Some(hit) = hits
            .iter()
            .min_by(|a, b| a.0.distance_sq(pos).total_cmp(&b.0.distance_sq(pos)))
            && hit.0.distance(pos) <= 36.0
        {
            paint_status_marker(&clipped, p, hit.0, hit.3.size.unwrap_or(5.0) + 1.5, super::model::MarkerShape::Circle, hit.5, hit.3.status, true);
            let title = if hit.3.label.is_empty() { hit.4 } else { hit.3.label.as_str() };
            let xu = if spec.x_unit.is_empty() { "" } else { &spec.x_unit };
            let yu = if spec.y_unit.is_empty() { "" } else { &spec.y_unit };
            let mut lines = vec![(
                format!("x = {} {xu}   y = {} {yu}", format_compact(hit.3.x), format_compact(hit.3.y)).trim().to_owned(),
                p.foreground,
            )];
            if hit.6 {
                lines.push(("Pareto optimal".to_owned(), p.status_success));
            }
            if !hit.3.annotation.is_empty() {
                lines.push((hit.3.annotation.clone(), p.foreground_muted));
            }
            paint_callout_card(&painter, p, outer, hit.0, title, &lines);

            if resp.clicked() {
                event = ElementEvent::PointSelected {
                    element_id: spec.id.clone(),
                    series_index: hit.1,
                    point_index: hit.2,
                    x: hit.3.x,
                    y: hit.3.y,
                    label: title.to_owned(),
                    action_id: hit.3.action_id.clone(),
                };
            }
        }
    }

    event
}
