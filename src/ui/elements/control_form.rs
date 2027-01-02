//! Interactive control form (`ControlForm`) supporting `toggle`, `slider`, `number`, `select`,
//! and `text` fields with live readouts, validation errors, disabled reasons, and
//! [`ElementEvent::FieldChanged`] emission.

use super::model::{
    ControlFormSpec, ElementEvent, FieldValue, FormFieldKind, FormFieldSpec,
};
use super::palette::plot_surface_fill;
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::widgets::{
    CONTROL_HEIGHT, CONTROL_RADIUS, FieldStyle, MenuRow, SelectStyle, checkbox, menu_row,
    paint_icon, select, text_field, toggle_switch,
};
use egui::{CornerRadius, CursorIcon, Margin, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;
use std::collections::HashMap;

#[derive(Clone, Debug)]
struct TrackedDraft<T> {
    last_spec: T,
    current: T,
    /// When `Some(rev)`, the user has a dirty local draft edited against `rev`;
    /// re-renders at the same revision (e.g. rapid SSE StreamFeed ticks) will not
    /// clobber `current` until the server advances to a newer revision.
    dirty_base_rev: Option<u64>,
}

#[derive(Clone, Debug, Default)]
struct FormLocalState {
    bools: HashMap<String, TrackedDraft<bool>>,
    nums: HashMap<String, TrackedDraft<f64>>,
    texts: HashMap<String, TrackedDraft<String>>,
}

fn should_adopt_spec(dirty_base_rev: Option<u64>, spec_rev: Option<u64>, spec_changed: bool) -> bool {
    match (dirty_base_rev, spec_rev) {
        // User edited against revision R and incoming spec is still at R (or older): preserve draft!
        (Some(dirty_r), Some(incoming_r)) if incoming_r <= dirty_r => false,
        // Server advanced past dirty_r: adopt authoritative server value and clear dirty flag.
        (Some(_), Some(_)) => true,
        // No revision tracking: adopt only when incoming spec value changed.
        _ => spec_changed,
    }
}

impl FormLocalState {
    fn get_bool(&mut self, key: &str, spec_val: bool, spec_rev: Option<u64>) -> bool {
        let entry = self.bools.entry(key.to_owned()).or_insert(TrackedDraft {
            last_spec: spec_val,
            current: spec_val,
            dirty_base_rev: None,
        });
        if should_adopt_spec(entry.dirty_base_rev, spec_rev, entry.last_spec != spec_val) {
            entry.last_spec = spec_val;
            entry.current = spec_val;
            entry.dirty_base_rev = None;
        }
        entry.current
    }

    fn set_bool(&mut self, key: &str, spec_val: bool, spec_rev: Option<u64>, next: bool) {
        self.bools.insert(
            key.to_owned(),
            TrackedDraft {
                last_spec: spec_val,
                current: next,
                dirty_base_rev: spec_rev,
            },
        );
    }

    fn get_num(&mut self, key: &str, spec_val: f64, spec_rev: Option<u64>) -> f64 {
        let entry = self.nums.entry(key.to_owned()).or_insert(TrackedDraft {
            last_spec: spec_val,
            current: spec_val,
            dirty_base_rev: None,
        });
        if should_adopt_spec(
            entry.dirty_base_rev,
            spec_rev,
            (entry.last_spec - spec_val).abs() > 1e-12,
        ) {
            entry.last_spec = spec_val;
            entry.current = spec_val;
            entry.dirty_base_rev = None;
        }
        entry.current
    }

    fn set_num(&mut self, key: &str, spec_val: f64, spec_rev: Option<u64>, next: f64) {
        self.nums.insert(
            key.to_owned(),
            TrackedDraft {
                last_spec: spec_val,
                current: next,
                dirty_base_rev: spec_rev,
            },
        );
    }

    fn get_text(
        &mut self,
        key: &str,
        spec_val: &str,
        spec_rev: Option<u64>,
        focused: bool,
    ) -> String {
        let entry = self
            .texts
            .entry(key.to_owned())
            .or_insert_with(|| TrackedDraft {
                last_spec: spec_val.to_owned(),
                current: spec_val.to_owned(),
                dirty_base_rev: None,
            });
        if !focused
            && should_adopt_spec(entry.dirty_base_rev, spec_rev, entry.last_spec != spec_val)
        {
            entry.last_spec = spec_val.to_owned();
            entry.current = spec_val.to_owned();
            entry.dirty_base_rev = None;
        }
        entry.current.clone()
    }

    fn set_text(&mut self, key: &str, spec_val: &str, spec_rev: Option<u64>, next: String) {
        self.texts.insert(
            key.to_owned(),
            TrackedDraft {
                last_spec: spec_val.to_owned(),
                current: next,
                dirty_base_rev: spec_rev,
            },
        );
    }
}

fn format_num(v: f64) -> String {
    if !v.is_finite() {
        return "0".to_owned();
    }
    if v.fract().abs() < 1e-6 && v.abs() < 1e12 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.3}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

fn snap_to_step(val: f64, min: f64, max: f64, step: Option<f64>) -> f64 {
    let clamped = val.clamp(min, max);
    if let Some(s) = step
        && s.is_finite()
        && s > 0.0
    {
        let steps = ((clamped - min) / s).round();
        (min + steps * s).clamp(min, max)
    } else {
        clamped
    }
}

fn format_slider_readout(field: &FormFieldSpec, value: f64, max: f64) -> String {
    if !field.readout.is_empty() {
        return field.readout.clone();
    }
    let val_s = format_num(value);
    if field.max.is_some() && !field.unit.is_empty() {
        format!("{val_s}/{} {}", format_num(max), field.unit)
    } else if !field.unit.is_empty() {
        format!("{val_s} {}", field.unit)
    } else if field.max.is_some() {
        format!("{val_s}/{}", format_num(max))
    } else {
        val_s
    }
}

/// Paints a crisp theme-native horizontal slider and returns whether the value changed.
fn paint_native_slider(
    ui: &mut Ui,
    p: &Palette,
    value: &mut f64,
    min: f64,
    max: f64,
    step: Option<f64>,
    width: f32,
) -> bool {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(width.max(80.0), 22.0), Sense::click_and_drag());
    let track_h = 6.0_f32;
    let pad_x = 7.0_f32;
    let track_left = rect.left() + pad_x;
    let track_right = (rect.right() - pad_x).max(track_left + 1.0);
    let track_w = track_right - track_left;

    let mut changed = false;
    if (resp.clicked() || resp.dragged())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let t = ((pos.x - track_left) / track_w).clamp(0.0, 1.0) as f64;
        let next = snap_to_step(min + t * (max - min), min, max, step);
        if (next - *value).abs() > 1e-9 {
            *value = next;
            changed = true;
        }
    }

    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let frac = if (max - min).abs() > 1e-12 {
        ((*value - min) / (max - min)).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let thumb_x = track_left + frac * track_w;
    let cy = rect.center().y;
    let track_rect = Rect::from_min_max(
        Pos2::new(track_left, cy - track_h * 0.5),
        Pos2::new(track_right, cy + track_h * 0.5),
    );
    let fill_rect = Rect::from_min_max(
        Pos2::new(track_left, cy - track_h * 0.5),
        Pos2::new(thumb_x.max(track_left), cy + track_h * 0.5),
    );
    let r = if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(3)
    };
    ui.painter().rect_filled(track_rect, r, p.surface2);
    ui.painter().rect_stroke(
        track_rect,
        r,
        Stroke::new(1.0, p.border.gamma_multiply(0.75)),
        StrokeKind::Inside,
    );
    if fill_rect.width() > 0.5 {
        ui.painter().rect_filled(fill_rect, r, p.accent);
    }

    let thumb_r = if resp.hovered() || resp.dragged() {
        7.5
    } else {
        6.5
    };
    let thumb_center = Pos2::new(thumb_x, cy);
    ui.painter().circle_filled(thumb_center, thumb_r, p.surface0);
    ui.painter()
        .circle_stroke(thumb_center, thumb_r, Stroke::new(2.0, p.accent));

    changed
}

fn paint_stepper_button(ui: &mut Ui, p: &Palette, icon: Icon, enabled: bool) -> egui::Response {
    let size = Vec2::splat(ui_row(CONTROL_HEIGHT).min(26.0));
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let r = if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(5)
    };
    let fill = if !enabled {
        p.surface2.gamma_multiply(0.45)
    } else if resp.hovered() {
        p.surface2
    } else {
        p.surface1
    };
    ui.painter().rect(
        rect,
        r,
        fill,
        Stroke::new(1.0, p.border),
        StrokeKind::Inside,
    );
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let tint = if enabled {
        p.foreground
    } else {
        p.foreground_extra_muted
    };
    paint_icon(ui, icon, rect.center(), 12.0, tint);
    resp
}

fn render_field(
    ui: &mut Ui,
    p: &Palette,
    element_id: &str,
    revision: Option<u64>,
    field: &FormFieldSpec,
    idx: usize,
    col_w: f32,
    state: &mut FormLocalState,
) -> ElementEvent {
    let field_key = if !field.id.is_empty() {
        format!("{idx}:{}", field.id)
    } else {
        format!("{idx}:{}", field.label)
    };
    let mut event = ElementEvent::None;

    let inner = ui.add_enabled_ui(!field.disabled, |ui| {
        ui.set_width(col_w);
        match field.kind {
            FormFieldKind::Toggle => {
                let mut val = state.get_bool(&field_key, field.checked, revision);
                let prev = val;
                ui.horizontal(|ui| {
                    ui.set_width(col_w);
                    if field.use_checkbox {
                        checkbox(ui, p, &mut val, &field.label);
                    } else {
                        ui.vertical(|ui| {
                            ui.set_max_width((col_w - 48.0).max(80.0));
                            ui.label(
                                egui::RichText::new(&field.label)
                                    .font(ui_font(Weight::Medium, 12.5))
                                    .color(p.foreground),
                            );
                            if !field.description.is_empty() {
                                ui.label(
                                    egui::RichText::new(&field.description)
                                        .font(ui_font(Weight::Regular, 11.0))
                                        .color(p.foreground_muted),
                                );
                            }
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let _ = toggle_switch(ui, p, &mut val, &field.label);
                        });
                    }
                });
                if field.use_checkbox && !field.description.is_empty() {
                    ui.label(
                        egui::RichText::new(&field.description)
                            .font(ui_font(Weight::Regular, 11.0))
                            .color(p.foreground_muted),
                    );
                }
                if val != prev {
                    state.set_bool(&field_key, field.checked, revision, val);
                    let mid = super::next_mutation_id(ui, element_id);
                    event = ElementEvent::FieldChanged {
                        element_id: element_id.to_owned(),
                        field_id: field.id.clone(),
                        value: FieldValue::Bool(val),
                        action_id: field.action_id.clone(),
                        base_revision: revision,
                        client_mutation_id: Some(mid),
                    };
                }
            }
            FormFieldKind::Slider => {
                let min = field.min.unwrap_or(0.0);
                let max = field.max.unwrap_or((min + 100.0).max(1.0)).max(min);
                let mut val = state.get_num(&field_key, field.number, revision).clamp(min, max);
                ui.horizontal(|ui| {
                    ui.set_width(col_w);
                    ui.label(
                        egui::RichText::new(&field.label)
                            .font(ui_font(Weight::Medium, 12.5))
                            .color(p.foreground),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let readout = format_slider_readout(field, val, max);
                        ui.label(
                            egui::RichText::new(readout)
                                .font(ui_mono(11.5))
                                .color(p.foreground),
                        );
                    });
                });
                if paint_native_slider(ui, p, &mut val, min, max, field.step, col_w) {
                    state.set_num(&field_key, field.number, revision, val);
                    let mid = super::next_mutation_id(ui, element_id);
                    event = ElementEvent::FieldChanged {
                        element_id: element_id.to_owned(),
                        field_id: field.id.clone(),
                        value: FieldValue::Number(val),
                        action_id: field.action_id.clone(),
                        base_revision: revision,
                        client_mutation_id: Some(mid),
                    };
                }
                if !field.description.is_empty() {
                    ui.label(
                        egui::RichText::new(&field.description)
                            .font(ui_font(Weight::Regular, 11.0))
                            .color(p.foreground_muted),
                    );
                }
            }
            FormFieldKind::Number => {
                let min = field.min.unwrap_or(f64::NEG_INFINITY);
                let max = field.max.unwrap_or(f64::INFINITY);
                let step = field.step.unwrap_or(1.0);
                let mut val = state.get_num(&field_key, field.number, revision).clamp(min, max);
                let prev = val;

                ui.horizontal(|ui| {
                    ui.set_width(col_w);
                    ui.vertical(|ui| {
                        ui.set_max_width((col_w - 130.0).max(80.0));
                        ui.label(
                            egui::RichText::new(&field.label)
                                .font(ui_font(Weight::Medium, 12.5))
                                .color(p.foreground),
                        );
                        if !field.description.is_empty() {
                            ui.label(
                                egui::RichText::new(&field.description)
                                    .font(ui_font(Weight::Regular, 11.0))
                                    .color(p.foreground_muted),
                            );
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 0.0);
                        let can_inc = !field.disabled && (val + step <= max + 1e-9);
                        if paint_stepper_button(ui, p, Icon::Plus, can_inc).clicked() {
                            val = (val + step).clamp(min, max);
                        }
                        let disp = if field.unit.is_empty() {
                            format_num(val)
                        } else {
                            format!("{} {}", format_num(val), field.unit)
                        };
                        ui.label(
                            egui::RichText::new(disp)
                                .font(ui_mono(12.0))
                                .color(p.foreground),
                        );
                        let can_dec = !field.disabled && (val - step >= min - 1e-9);
                        if paint_stepper_button(ui, p, Icon::Minus, can_dec).clicked() {
                            val = (val - step).clamp(min, max);
                        }
                    });
                });

                if (val - prev).abs() > 1e-9 {
                    state.set_num(&field_key, field.number, revision, val);
                    let mid = super::next_mutation_id(ui, element_id);
                    event = ElementEvent::FieldChanged {
                        element_id: element_id.to_owned(),
                        field_id: field.id.clone(),
                        value: FieldValue::Number(val),
                        action_id: field.action_id.clone(),
                        base_revision: revision,
                        client_mutation_id: Some(mid),
                    };
                }
            }
            FormFieldKind::Select => {
                let current_val = state.get_text(&field_key, &field.text, revision, false);
                let current_label = field
                    .options
                    .iter()
                    .find(|o| o.value == current_val)
                    .map(|o| {
                        if o.label.is_empty() {
                            o.value.as_str()
                        } else {
                            o.label.as_str()
                        }
                    })
                    .unwrap_or_else(|| {
                        if current_val.is_empty() {
                            field.placeholder.as_str()
                        } else {
                            current_val.as_str()
                        }
                    });

                let mut picked: Option<String> = None;
                ui.horizontal(|ui| {
                    ui.set_width(col_w);
                    ui.vertical(|ui| {
                        ui.set_max_width((col_w - 170.0).max(80.0));
                        ui.label(
                            egui::RichText::new(&field.label)
                                .font(ui_font(Weight::Medium, 12.5))
                                .color(p.foreground),
                        );
                        if !field.description.is_empty() {
                            ui.label(
                                egui::RichText::new(&field.description)
                                    .font(ui_font(Weight::Regular, 11.0))
                                    .color(p.foreground_muted),
                            );
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let sel_w = (col_w * 0.48).clamp(110.0, 220.0);
                        let style = SelectStyle {
                            width: Some(sel_w),
                            menu_width: sel_w.max(180.0),
                            tooltip: &field.label,
                            ..Default::default()
                        };
                        select(
                            ui,
                            p,
                            ("el_control_form_select", element_id, &field_key),
                            current_label,
                            style,
                            |ui| {
                                for opt in &field.options {
                                    let lbl = if opt.label.is_empty() {
                                        opt.value.as_str()
                                    } else {
                                        opt.label.as_str()
                                    };
                                    let row = MenuRow {
                                        label: lbl,
                                        detail: &opt.detail,
                                        selected: opt.value == current_val,
                                        ..Default::default()
                                    };
                                    if menu_row(ui, p, row).clicked() && opt.value != current_val {
                                        picked = Some(opt.value.clone());
                                    }
                                }
                            },
                        );
                    });
                });

                if let Some(next_val) = picked {
                    state.set_text(&field_key, &field.text, revision, next_val.clone());
                    let mid = super::next_mutation_id(ui, element_id);
                    event = ElementEvent::FieldChanged {
                        element_id: element_id.to_owned(),
                        field_id: field.id.clone(),
                        value: FieldValue::Text(next_val),
                        action_id: field.action_id.clone(),
                        base_revision: revision,
                        client_mutation_id: Some(mid),
                    };
                }
            }
            FormFieldKind::Text | FormFieldKind::Password => {
                let is_password = field.kind == FormFieldKind::Password;
                let salt = ("el_control_form_text", element_id, field_key.as_str());
                let focused = ui.ctx().memory(|m| m.has_focus(ui.make_persistent_id(salt)));
                let mut val = state.get_text(&field_key, &field.text, revision, focused);
                if !field.label.is_empty() {
                    ui.label(
                        egui::RichText::new(&field.label)
                            .font(ui_font(Weight::Medium, 12.0))
                            .color(p.foreground),
                    );
                    ui.add_space(3.0);
                }
                let resp = text_field(
                    ui,
                    p,
                    salt,
                    &mut val,
                    &field.placeholder,
                    col_w,
                    FieldStyle {
                        password: is_password,
                        ..Default::default()
                    },
                );
                if !field.error.is_empty() {
                    ui.painter().rect_stroke(
                        resp.rect,
                        CONTROL_RADIUS,
                        Stroke::new(1.2, p.status_danger),
                        StrokeKind::Inside,
                    );
                    ui.add_space(2.0);
                    ui.label(
                        egui::RichText::new(&field.error)
                            .font(ui_font(Weight::Regular, 11.0))
                            .color(p.status_danger),
                    );
                } else if !field.description.is_empty() {
                    ui.add_space(2.0);
                    ui.label(
                        egui::RichText::new(&field.description)
                            .font(ui_font(Weight::Regular, 11.0))
                            .color(p.foreground_muted),
                    );
                }
                if resp.changed() {
                    state.set_text(&field_key, &field.text, revision, val.clone());
                    let mid = super::next_mutation_id(ui, element_id);
                    event = ElementEvent::FieldChanged {
                        element_id: element_id.to_owned(),
                        field_id: field.id.clone(),
                        value: FieldValue::Text(val),
                        action_id: field.action_id.clone(),
                        base_revision: revision,
                        client_mutation_id: Some(mid),
                    };
                }
            }
        }
    });

    if field.disabled && !field.disabled_reason.is_empty() {
        inner.response.on_disabled_hover_text(&field.disabled_reason);
    }

    event
}

pub fn show(ui: &mut Ui, p: &Palette, raw_spec: &ControlFormSpec) -> ElementEvent {
    let (spec, _) = raw_spec.sanitized();
    if spec.fields.is_empty() {
        return ElementEvent::None;
    }

    let state_id = ui.make_persistent_id(("el_control_form_state", &spec.id, &spec.title));
    let mut state = ui
        .ctx()
        .data_mut(|d| d.get_temp::<FormLocalState>(state_id).unwrap_or_default());

    super::heading(ui, p, &spec.title, &spec.subtitle, 6.0);

    let avail_w = ui.available_width().max(200.0);
    let radius = if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(10)
    };
    let mut event = ElementEvent::None;

    egui::Frame::new()
        .fill(plot_surface_fill(p))
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(radius)
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            let inner_w = (avail_w - 24.0).max(160.0);
            ui.set_width(inner_w);

            let max_fit = ((inner_w + 16.0) / 260.0).floor().max(1.0) as usize;
            let cols = spec.columns.min(max_fit).clamp(1, 3);
            let gap = 16.0_f32;
            let col_w = ((inner_w - gap * (cols - 1) as f32) / cols as f32)
                .floor()
                .max(140.0);

            for (row_idx, chunk) in spec.fields.chunks(cols).enumerate() {
                if row_idx > 0 {
                    ui.add_space(10.0);
                }
                if cols == 1 {
                    let field = &chunk[0];
                    let ev = render_field(
                        ui,
                        p,
                        &spec.id,
                        spec.revision,
                        field,
                        row_idx,
                        inner_w,
                        &mut state,
                    );
                    event.merge(ev);
                } else {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(gap, 8.0);
                        for (c_idx, field) in chunk.iter().enumerate() {
                            let f_idx = row_idx * cols + c_idx;
                            ui.vertical(|ui| {
                                ui.set_width(col_w);
                                let ev = render_field(
                                    ui,
                                    p,
                                    &spec.id,
                                    spec.revision,
                                    field,
                                    f_idx,
                                    col_w,
                                    &mut state,
                                );
                                event.merge(ev);
                            });
                        }
                    });
                }
            }
        });

    ui.ctx().data_mut(|d| d.insert_temp(state_id, state));
    event
}
