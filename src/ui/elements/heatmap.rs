//! GPU-rendered `Heatmap` / `MatrixPlot` component.
//!
//! Renders 2D hyperparameter sweep / correlation / confusion matrices with a perceptual colormap,
//! continuous color legend bar, auto-contrast cell value annotations, and interactive cell hover.

use super::axes::{paint_callout_card, paint_plot_frame};
use super::math::{colormap_rgb, format_compact, relative_luminance};
use super::model::{ElementEvent, HeatmapSpec};
use crate::theme::{Palette, ui_font, ui_mono};
use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo};
use fastframe_fonts::Weight;

pub fn show(ui: &mut Ui, p: &Palette, raw_spec: &HeatmapSpec) -> ElementEvent {
    let (spec, _report) = raw_spec.sanitized();

    super::heading(ui, p, &spec.title, &spec.subtitle, 4.0);

    let avail_w = ui.available_width().max(200.0).floor();
    let (outer, resp) = ui.allocate_exact_size(Vec2::new(avail_w, spec.height), Sense::click());
    resp.widget_info(|| {
        WidgetInfo::labeled(
            Role::Image,
            true,
            if spec.title.is_empty() {
                "Heatmap".to_owned()
            } else {
                format!("Heatmap: {}", spec.title)
            },
        )
    });

    let painter = ui.painter_at(outer);
    paint_plot_frame(&painter, p, outer, resp.has_focus());

    let n_rows = spec.values.len();
    let n_cols = spec.values.first().map_or(0, Vec::len);
    if n_rows == 0 || n_cols == 0 {
        painter.text(
            outer.center(),
            Align2::CENTER_CENTER,
            "No matrix values",
            ui_font(Weight::Medium, 12.0),
            p.foreground_muted,
        );
        return ElementEvent::None;
    }

    // Min/max range
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for row in &spec.values {
        for v in row.iter().flatten() {
            lo = lo.min(*v);
            hi = hi.max(*v);
        }
    }
    let min_v = spec.min_value.unwrap_or(if lo.is_finite() { lo } else { 0.0 });
    let max_v = spec.max_value.unwrap_or(if hi.is_finite() { hi } else { 1.0 });
    let span = (max_v - min_v).abs().max(1e-12);

    let left_pad = if spec.y_labels.is_empty() { 24.0 } else { 64.0 };
    let bottom_pad = if spec.x_labels.is_empty() { 20.0 } else { 36.0 };
    let legend_w = 52.0;
    let grid = Rect::from_min_max(
        Pos2::new(outer.left() + left_pad, outer.top() + 14.0),
        Pos2::new((outer.right() - legend_w - 14.0).max(outer.left() + left_pad + 32.0), (outer.bottom() - bottom_pad).max(outer.top() + 40.0)),
    );

    let cell_w = grid.width() / n_cols as f32;
    let cell_h = grid.height() / n_rows as f32;
    let pointer = resp.hover_pos().or_else(|| resp.clicked().then(|| resp.interact_pointer_pos()).flatten());
    let mut hovered_cell = None;

    for r in 0..n_rows {
        let y0 = grid.top() + r as f32 * cell_h;
        if let Some(yl) = spec.y_labels.get(r) {
            painter.text(
                Pos2::new(grid.left() - 6.0, y0 + cell_h * 0.5),
                Align2::RIGHT_CENTER,
                yl,
                ui_mono(9.5),
                p.foreground_muted,
            );
        }
        for c in 0..n_cols {
            let x0 = grid.left() + c as f32 * cell_w;
            let rect = Rect::from_min_size(Pos2::new(x0, y0), Vec2::new(cell_w, cell_h)).shrink(0.5);
            let val = spec.values[r].get(c).copied().flatten();
            let (fill, rgb) = match val {
                Some(v) => {
                    let t = ((v - min_v) / span).clamp(0.0, 1.0) as f32;
                    let rgb = colormap_rgb(spec.colormap, t, p.dark);
                    (Color32::from_rgb(rgb[0], rgb[1], rgb[2]), Some(rgb))
                }
                None => (p.surface2, None),
            };
            painter.rect_filled(rect, CornerRadius::same(2), fill);

            if spec.show_cell_values && cell_w >= 34.0 && cell_h >= 18.0
                && let (Some(v), Some(rgb)) = (val, rgb)
            {
                let lum = relative_luminance(rgb);
                let fg = if lum > 0.42 {
                    Color32::from_rgb(16, 20, 26)
                } else {
                    Color32::from_rgb(245, 248, 252)
                };
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    format_compact(v),
                    ui_mono(9.5),
                    fg,
                );
            }

            if pointer.is_some_and(|pt| rect.contains(pt)) {
                painter.rect_stroke(rect, CornerRadius::same(2), Stroke::new(2.0, p.foreground), StrokeKind::Inside);
                hovered_cell = Some((r, c, rect.center(), val));
            }
        }
    }

    // X column labels
    for c in 0..n_cols {
        if let Some(xl) = spec.x_labels.get(c) {
            let cx = grid.left() + (c as f32 + 0.5) * cell_w;
            painter.text(
                Pos2::new(cx, grid.bottom() + 5.0),
                Align2::CENTER_TOP,
                xl,
                ui_mono(9.5),
                p.foreground_muted,
            );
        }
    }

    // Continuous perceptual color legend bar
    let bar_rect = Rect::from_min_max(
        Pos2::new(grid.right() + 10.0, grid.top()),
        Pos2::new(grid.right() + 22.0, grid.bottom()),
    );
    let steps = 24usize;
    let seg_h = bar_rect.height() / steps as f32;
    for i in 0..steps {
        let t = 1.0 - (i as f32 / (steps - 1).max(1) as f32);
        let rgb = colormap_rgb(spec.colormap, t, p.dark);
        let seg = Rect::from_min_size(
            Pos2::new(bar_rect.left(), bar_rect.top() + i as f32 * seg_h),
            Vec2::new(bar_rect.width(), seg_h + 0.5),
        );
        painter.rect_filled(seg, CornerRadius::ZERO, Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
    }
    painter.rect_stroke(bar_rect, CornerRadius::same(2), Stroke::new(1.0, p.border), StrokeKind::Outside);
    painter.text(
        Pos2::new(bar_rect.right() + 4.0, bar_rect.top()),
        Align2::LEFT_TOP,
        format_compact(max_v),
        ui_mono(9.0),
        p.foreground_muted,
    );
    painter.text(
        Pos2::new(bar_rect.right() + 4.0, bar_rect.center().y),
        Align2::LEFT_CENTER,
        format_compact((min_v + max_v) * 0.5),
        ui_mono(9.0),
        p.foreground_extra_muted,
    );
    painter.text(
        Pos2::new(bar_rect.right() + 4.0, bar_rect.bottom()),
        Align2::LEFT_BOTTOM,
        format_compact(min_v),
        ui_mono(9.0),
        p.foreground_muted,
    );

    if let Some((r, c, anchor, val)) = hovered_cell {
        let r_lbl = spec.y_labels.get(r).cloned().unwrap_or_else(|| format!("row {r}"));
        let c_lbl = spec.x_labels.get(c).cloned().unwrap_or_else(|| format!("col {c}"));
        let val_str = match val {
            Some(v) => {
                if spec.value_unit.is_empty() {
                    format_compact(v)
                } else {
                    format!("{} {}", format_compact(v), spec.value_unit)
                }
            }
            None => "missing".to_owned(),
        };
        let lines = vec![(format!("value: {val_str}"), p.foreground)];
        paint_callout_card(&painter, p, outer, anchor, &format!("{r_lbl} x {c_lbl}"), &lines);
        if resp.clicked() {
            return ElementEvent::CellSelected {
                element_id: spec.id.clone(),
                row: r,
                col: c,
                value: val,
            };
        }
    }

    ElementEvent::None
}
