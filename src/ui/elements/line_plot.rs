//! GPU-rendered `LinePlot` / `MultiSeriesChart` component.
//!
//! Features:
//! - Multi-series curves with colorblind-safe palette and distinct marker shapes
//! - Optional Linear / Log10 Y-axis toggle (safely handles <= 0 values)
//! - Optional EMA smoothing control and Best-So-Far frontier step curve
//! - Horizontal baseline reference line and shaded confidence / min-max bands
//! - Discrete status markers (Kept filled, Reverted hollow muted, Error cross)
//! - Automatic LTTB + extrema downsampling for 10k+ point series (120fps)
//! - Interactive hover crosshair with exact `(x, y, delta %, annotation)` callout
//! - Click-to-select point and drag brush-zoom + reset

use super::axes::{
    PlotMargins, PlotTransform, ZoomRange, paint_axes, paint_callout_card, paint_crosshair,
    paint_dashed_line, paint_horizontal_reference, paint_plot_frame,
};
use super::math::{
    best_so_far_frontier, downsample_indices, ema_smooth, format_compact, nice_linear_bounds,
    nice_log10_bounds,
};
use super::model::{ElementEvent, LinePlotSpec, PointStatus, ScaleMode, limits};
use super::palette::{paint_marker, paint_status_marker, series_style};
use crate::theme::{Palette, ui_font};
use crate::ui::widgets::{ButtonKind, TextButton, Tone, badge, tool_chip};
use egui::{
    Align2, Color32, CornerRadius, Mesh, Pos2, Rect, Role, Sense, Shape, Stroke, StrokeKind, Ui,
    Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;

#[derive(Clone, Debug)]
struct LinePlotViewState {
    log_y: bool,
    ema_alpha: f64,
    show_frontier: bool,
    zoom: Option<ZoomRange>,
    drag_start: Option<Pos2>,
    selected: Option<(usize, usize)>,
}

/// Renders a `LinePlotSpec` and returns any point-selection event.
pub fn show(ui: &mut Ui, p: &Palette, raw_spec: &LinePlotSpec) -> ElementEvent {
    let (spec, _report) = raw_spec.sanitized();
    let plot_id = ui.make_persistent_id(("sciviz_line_plot", &spec.id, &spec.title));

    let mut view = ui.ctx().data_mut(|d| {
        d.get_temp::<LinePlotViewState>(plot_id).unwrap_or(LinePlotViewState {
            log_y: spec.scale_y == ScaleMode::Log10,
            ema_alpha: spec.ema_alpha,
            show_frontier: spec.show_best_frontier,
            zoom: None,
            drag_start: None,
            selected: None,
        })
    });

    // Header + interactive controls row
    let has_header = !spec.title.is_empty()
        || !spec.subtitle.is_empty()
        || spec.show_log_toggle
        || spec.show_ema_control
        || spec.show_best_frontier
        || view.zoom.is_some();

    if has_header {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
            super::heading_labels(ui, p, &spec.title, &spec.subtitle);
            if spec.show_log_toggle {
                let lbl = if view.log_y { "Log Y" } else { "Linear Y" };
                if tool_chip(ui, p, None, lbl, view.log_y, "Toggle Linear / Log10 Y-axis").clicked() {
                    view.log_y = !view.log_y;
                    view.zoom = None;
                }
            }
            if spec.show_best_frontier {
                if tool_chip(ui, p, None, "Frontier", view.show_frontier, "Toggle best-so-far frontier").clicked() {
                    view.show_frontier = !view.show_frontier;
                }
            }
            if spec.show_ema_control {
                let ema_on = view.ema_alpha > 0.0 && view.ema_alpha < 1.0;
                let ema_lbl = if ema_on {
                    format!("EMA {:.2}", view.ema_alpha)
                } else {
                    "EMA Off".to_owned()
                };
                if tool_chip(ui, p, None, &ema_lbl, ema_on, "Cycle EMA smoothing factor").clicked() {
                    view.ema_alpha = if view.ema_alpha <= 0.0 {
                        0.30
                    } else if view.ema_alpha < 0.55 {
                        0.60
                    } else {
                        0.0
                    };
                }
            }
            if view.zoom.is_some()
                && TextButton::new(ButtonKind::Ghost, "Reset Zoom")
                    .show(ui, p)
                    .clicked()
            {
                view.zoom = None;
            }
        });
        ui.add_space(4.0);
    }

    // Legend strip for multi-series
    if spec.series.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(10.0, 4.0);
            for (idx, series) in spec.series.iter().enumerate() {
                if series.label.is_empty() {
                    continue;
                }
                let st = series_style(p, idx, series.color.as_deref(), series.marker);
                let (swatch_rect, _) = ui.allocate_exact_size(Vec2::new(12.0, 12.0), Sense::hover());
                paint_marker(ui.painter(), swatch_rect.center(), 4.0, st.shape, st.color, p.surface0);
                ui.label(
                    egui::RichText::new(&series.label)
                        .font(ui_font(Weight::Medium, 11.0))
                        .color(p.foreground_muted),
                );
            }
        });
        ui.add_space(4.0);
    }

    let avail_w = ui.available_width().max(200.0).floor();
    let (outer, resp) = ui.allocate_exact_size(Vec2::new(avail_w, spec.height), Sense::click_and_drag());
    resp.widget_info(|| {
        WidgetInfo::labeled(
            Role::Image,
            true,
            if spec.title.is_empty() {
                "Line plot".to_owned()
            } else {
                format!("Line plot: {}", spec.title)
            },
        )
    });

    let painter = ui.painter_at(outer);
    paint_plot_frame(&painter, p, outer, resp.has_focus());

    // Collect finite points & determine bounds
    let mut x_min = f64::INFINITY;
    let mut x_max = f64::NEG_INFINITY;
    let mut y_vals: Vec<f64> = Vec::new();
    let mut total_points = 0usize;

    for s in &spec.series {
        for pt in &s.points {
            total_points += 1;
            x_min = x_min.min(pt.x);
            x_max = x_max.max(pt.x);
            y_vals.push(pt.y);
        }
        for bp in &s.band {
            x_min = x_min.min(bp.x);
            x_max = x_max.max(bp.x);
            y_vals.push(bp.low);
            y_vals.push(bp.high);
        }
    }
    if let Some(b) = spec.baseline {
        y_vals.push(b);
    }

    if total_points == 0 {
        painter.text(
            outer.center(),
            Align2::CENTER_CENTER,
            "No data points to plot",
            ui_font(Weight::Medium, 12.0),
            p.foreground_muted,
        );
        ui.ctx().data_mut(|d| d.insert_temp(plot_id, view));
        return ElementEvent::None;
    }

    let mut y_min = f64::INFINITY;
    let mut y_max = f64::NEG_INFINITY;
    for &v in &y_vals {
        y_min = y_min.min(v);
        y_max = y_max.max(v);
    }

    if let Some(z) = view.zoom {
        x_min = z.x_min;
        x_max = z.x_max;
        y_min = z.y_min;
        y_max = z.y_max;
    }

    let mut log_fallback = false;
    let y_scale = if view.log_y {
        let log_candidates: Vec<f64> = if view.zoom.is_some() {
            vec![y_min, y_max]
        } else {
            y_vals.clone()
        };
        if let Some(ls) = nice_log10_bounds(&log_candidates) {
            ls
        } else {
            log_fallback = true;
            nice_linear_bounds(y_min, y_max, 5)
        }
    } else {
        nice_linear_bounds(y_min, y_max, 5)
    };
    let x_scale = nice_linear_bounds(x_min, x_max, 6);

    let inner = PlotMargins::STANDARD.inner_rect(outer);
    let tx = PlotTransform {
        rect: inner,
        x_scale,
        y_scale,
    };

    paint_axes(&painter, p, outer, &tx, &spec.x_label, &spec.y_label);

    // Baseline reference line
    if let Some(base) = spec.baseline
        && let Some(by) = tx.y_to_screen(base)
    {
        let lbl = if spec.baseline_label.is_empty() {
            format!("Baseline {}", format_compact(base))
        } else {
            format!("{} {}", spec.baseline_label, format_compact(base))
        };
        paint_horizontal_reference(&painter, p, inner, by, p.foreground_muted, &lbl);
    }

    let clipped = painter.with_clip_rect(inner);
    let mut skipped_non_positive = 0usize;
    let mut hit_candidates: Vec<(Pos2, usize, usize, String, f64, f64, String, Option<f64>, PointStatus, String, Color32)> = Vec::new();

    for (s_idx, series) in spec.series.iter().enumerate() {
        let st = series_style(p, s_idx, series.color.as_deref(), series.marker);

        // 1. Optional shaded confidence / min-max band
        if series.band.len() >= 2 {
            let mut band_top = Vec::new();
            let mut band_bot = Vec::new();
            for bp in &series.band {
                if let (Some(hi), Some(lo)) = (tx.to_screen(bp.x, bp.high), tx.to_screen(bp.x, bp.low)) {
                    band_top.push(hi);
                    band_bot.push(lo);
                }
            }
            if band_top.len() >= 2 {
                let mut mesh = Mesh::default();
                let band_col = st.color.gamma_multiply(if p.dark { 0.16 } else { 0.14 });
                for i in 0..(band_top.len() - 1) {
                    let base = mesh.vertices.len() as u32;
                    mesh.colored_vertex(band_top[i], band_col);
                    mesh.colored_vertex(band_top[i + 1], band_col);
                    mesh.colored_vertex(band_bot[i + 1], band_col);
                    mesh.colored_vertex(band_bot[i], band_col);
                    mesh.add_triangle(base, base + 1, base + 2);
                    mesh.add_triangle(base, base + 2, base + 3);
                }
                clipped.add(Shape::mesh(mesh));
            }
        }

        // 2. Downsample large point series with LTTB + extrema preservation
        let coords: Vec<(f64, f64)> = series.points.iter().map(|pt| (pt.x, pt.y)).collect();
        let kept_indices = downsample_indices(&coords, limits::MAX_RENDER_POINTS);

        // Raw curve polyline (muted when EMA overlay is active)
        let ema_active = view.ema_alpha > 0.0 && view.ema_alpha < 1.0 && kept_indices.len() >= 2;
        let line_color = if ema_active {
            st.color.gamma_multiply(0.35)
        } else {
            st.color
        };
        let mut screen_pts = Vec::with_capacity(kept_indices.len());
        let mut sampled_xy = Vec::with_capacity(kept_indices.len());

        for &pt_idx in &kept_indices {
            let pt = &series.points[pt_idx];
            if tx.y_scale.log10 && pt.y <= 0.0 {
                skipped_non_positive += 1;
                continue;
            }
            if let Some(pos) = tx.to_screen(pt.x, pt.y) {
                screen_pts.push(pos);
                sampled_xy.push((pt.x, pt.y));
                hit_candidates.push((
                    pos,
                    s_idx,
                    pt_idx,
                    if pt.label.is_empty() { series.label.clone() } else { pt.label.clone() },
                    pt.x,
                    pt.y,
                    pt.annotation.clone(),
                    pt.delta_pct,
                    pt.status,
                    pt.action_id.clone(),
                    st.color,
                ));
            }
        }

        if screen_pts.len() >= 2 {
            let stroke = Stroke::new(if ema_active { 1.4 } else { 2.0 }, line_color);
            if series.dashed {
                for seg in screen_pts.windows(2) {
                    paint_dashed_line(&clipped, seg[0], seg[1], stroke, 6.0, 4.0);
                }
            } else {
                clipped.add(Shape::line(screen_pts.clone(), stroke));
            }
        }

        // 3. EMA smoothed curve
        if ema_active && sampled_xy.len() >= 2 {
            let smoothed = ema_smooth(&sampled_xy, view.ema_alpha);
            let ema_screen: Vec<Pos2> = smoothed
                .iter()
                .filter_map(|&(x, y)| tx.to_screen(x, y))
                .collect();
            if ema_screen.len() >= 2 {
                clipped.add(Shape::line(ema_screen, Stroke::new(2.3, st.color)));
            }
        }

        // 4. Best-so-far frontier step curve (primary series or single-series plots)
        if view.show_frontier && s_idx == 0 && !sampled_xy.is_empty() {
            let frontier = best_so_far_frontier(&sampled_xy, spec.direction);
            let f_pts: Vec<Pos2> = frontier
                .iter()
                .filter_map(|&(x, y)| tx.to_screen(x, y))
                .collect();
            if f_pts.len() >= 2 {
                let f_stroke = Stroke::new(1.75, p.status_success.gamma_multiply(0.9));
                for seg in f_pts.windows(2) {
                    paint_dashed_line(&clipped, seg[0], seg[1], f_stroke, 5.0, 3.0);
                }
            }
        }

        // 5. Discrete status markers (hide on dense > 160-point curves unless status is special)
        let dense = kept_indices.len() > 160;
        if series.show_markers {
            for &pt_idx in &kept_indices {
                let pt = &series.points[pt_idx];
                if dense && pt.status == PointStatus::Normal {
                    continue;
                }
                if let Some(pos) = tx.to_screen(pt.x, pt.y) {
                    let is_sel = view.selected == Some((s_idx, pt_idx));
                    let radius = if dense { 3.0 } else { 4.2 };
                    paint_status_marker(&clipped, p, pos, radius, st.shape, st.color, pt.status, is_sel);
                }
            }
        }
    }

    // Brush-zoom interaction (drag horizontally/box inside plot rect; double-click resets)
    if spec.allow_zoom {
        if resp.double_clicked() {
            view.zoom = None;
            view.drag_start = None;
        } else if resp.drag_started()
            && let Some(pos) = resp.interact_pointer_pos()
            && inner.contains(pos)
        {
            view.drag_start = Some(pos);
        } else if resp.dragged()
            && let (Some(start), Some(cur)) = (view.drag_start, resp.interact_pointer_pos())
        {
            let sel = Rect::from_two_pos(start, cur).intersect(inner);
            if sel.width() > 6.0 && sel.height() > 6.0 {
                clipped.rect_filled(sel, CornerRadius::same(2), p.accent.gamma_multiply(0.14));
                clipped.rect_stroke(sel, CornerRadius::same(2), Stroke::new(1.0, p.accent), StrokeKind::Inside);
            }
        } else if resp.drag_stopped() {
            if let (Some(start), Some(end)) = (view.drag_start.take(), resp.interact_pointer_pos()) {
                let sel = Rect::from_two_pos(start, end).intersect(inner);
                if sel.width() > 14.0 && sel.height() > 14.0 {
                    let (x0, y1) = tx.screen_to_data(sel.left_top());
                    let (x1, y0) = tx.screen_to_data(sel.right_bottom());
                    if (x1 - x0).abs() > 1e-12 && (y1 - y0).abs() > 1e-12 {
                        view.zoom = Some(ZoomRange {
                            x_min: x0.min(x1),
                            x_max: x0.max(x1),
                            y_min: y0.min(y1),
                            y_max: y0.max(y1),
                        });
                    }
                }
            }
        }
    }

    // Hover crosshair + nearest-point callout + click selection
    let mut event = ElementEvent::None;
    let pointer = resp.hover_pos().or_else(|| resp.clicked().then(|| resp.interact_pointer_pos()).flatten());
    if let Some(pos) = pointer
        && inner.contains(pos)
        && view.drag_start.is_none()
    {
        paint_crosshair(&clipped, inner, pos, p.accent.gamma_multiply(0.45));
        let nearest = hit_candidates
            .iter()
            .min_by(|a, b| a.0.distance_sq(pos).total_cmp(&b.0.distance_sq(pos)));
        if let Some(hit) = nearest
            && hit.0.distance(pos) <= 44.0
        {
            paint_status_marker(&clipped, p, hit.0, 5.2, super::model::MarkerShape::Circle, hit.10, hit.8, true);
            let mut lines = Vec::new();
            let unit_suffix = if spec.y_unit.is_empty() {
                String::new()
            } else {
                format!(" {}", spec.y_unit)
            };
            lines.push((
                format!("x = {}   y = {}{unit_suffix}", format_compact(hit.4), format_compact(hit.5)),
                p.foreground,
            ));
            if let Some(dp) = hit.7 {
                let sign = if dp > 0.0 { "+" } else { "" };
                lines.push((format!("delta: {sign}{dp:.2}%"), p.accent_bright));
            }
            if hit.8 != PointStatus::Normal {
                let st_label = match hit.8 {
                    PointStatus::Kept => "status: kept",
                    PointStatus::Reverted => "status: reverted",
                    PointStatus::Error => "status: error",
                    PointStatus::Normal => "",
                };
                let st_col = super::palette::status_color(p, hit.8, p.foreground_muted);
                lines.push((st_label.to_owned(), st_col));
            }
            if !hit.6.is_empty() {
                lines.push((hit.6.clone(), p.foreground_muted));
            }
            paint_callout_card(&painter, p, outer, hit.0, &hit.3, &lines);

            if resp.clicked() {
                view.selected = Some((hit.1, hit.2));
                event = ElementEvent::PointSelected {
                    element_id: spec.id.clone(),
                    series_index: hit.1,
                    point_index: hit.2,
                    x: hit.4,
                    y: hit.5,
                    label: hit.3.clone(),
                    action_id: hit.9.clone(),
                };
            }
        }
    }

    // Log-scale safety notice if <= 0 values were omitted or fallback occurred
    if log_fallback || skipped_non_positive > 0 {
        ui.add_space(4.0);
        let msg = if log_fallback {
            "Log Y unavailable (no positive values); showing linear scale".to_owned()
        } else {
            format!("Log Y omitted {skipped_non_positive} non-positive point(s)")
        };
        badge(ui, p, Tone::Warning, &msg);
    }

    ui.ctx().data_mut(|d| d.insert_temp(plot_id, view));
    event
}
