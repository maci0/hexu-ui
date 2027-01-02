use super::Pill;
use crate::icons::Icon;
use crate::protocol::{AgentMode, AgentOptionControl};
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::widgets::{
    CONTROL_HEIGHT, MenuRow, SelectStyle, Tone, cached_no_wrap_galley, menu_caption, menu_row,
    menu_row_height, menu_separator, menu_width, paint_hover, paint_icon, paint_truncated_text,
    permission_mode_icon, permission_mode_icon_for, permission_mode_menu_tint,
    permission_mode_pill_tint, permission_mode_tone, row_galley_top, select, tooltip,
    wrapped_galley,
};
use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;
use serde_json::json;

fn is_speed_control_key(key: &str) -> bool {
    matches!(
        key.trim().to_ascii_lowercase().as_str(),
        "service_tier" | "servicetier" | "fast_mode" | "fast-mode" | "fastmode" | "fast" | "speed" | "ultrafast" | "tier"
    )
}

fn format_option_detail(detail: &str) -> std::borrow::Cow<'_, str> {
    if detail.ends_with('×') {
        std::borrow::Cow::Owned(format!("{detail} usage"))
    } else {
        std::borrow::Cow::Borrowed(detail)
    }
}

fn option_control_tint(p: &Palette, key: &str) -> Color32 {
    if is_speed_control_key(key) {
        p.status_text(p.status_warning, p.surface1)
    } else if key.eq_ignore_ascii_case("auto_accept") {
        p.status_text(p.status_success, p.surface1)
    } else {
        p.accent_bright
    }
}

pub(in crate::ui) fn permission_mode_pill<'a>(
    p: &Palette,
    modes: &'a [AgentMode],
    selected_id: Option<&'a str>,
) -> Pill<'a> {
    let selected_mode = selected_id
        .and_then(|id| modes.iter().find(|m| m.id == id))
        .or_else(|| modes.first());
    let text = selected_id
        .and_then(|id| modes.iter().find(|m| m.id == id))
        .map(|m| m.label.as_str())
        .or(selected_id)
        .or_else(|| selected_mode.map(|m| m.label.as_str()))
        .unwrap_or("Default");
    let icon = selected_mode.map_or_else(
        || permission_mode_icon(selected_id.unwrap_or_default()),
        permission_mode_icon_for,
    );
    let tint = selected_mode.and_then(|mode| permission_mode_pill_tint(p, mode));
    let desc = selected_mode
        .and_then(|m| m.description.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let tooltip = match desc {
        Some(desc) => format!("Mode: {text} · {desc}"),
        None => format!("Mode: {text}"),
    };
    Pill {
        icon,
        brand: None,
        text: std::borrow::Cow::Borrowed(text),
        tooltip,
        tint,
        gauge: None,
    }
}

pub(in crate::ui) fn permission_mode_menu_width(
    ui: &Ui,
    provider: &str,
    model_id: &str,
    modes: &[AgentMode],
    min_width: f32,
) -> f32 {
    menu_width(
        ui,
        modes.iter().map(|mode| {
            let (detail, _) = crate::ui::mode_rates::agent_mode(provider, model_id, &mode.id);
            (mode.label.as_str(), detail)
        }),
    )
    .max(min_width)
}

pub(in crate::ui) fn permission_mode_menu_rows(
    ui: &mut Ui,
    p: &Palette,
    provider: &str,
    model_id: &str,
    modes: &[AgentMode],
    selected_id: Option<&str>,
) -> Option<String> {
    let mut picked = None;
    for mode in modes {
        let (detail, rate_note) = crate::ui::mode_rates::agent_mode(provider, model_id, &mode.id);
        let usage_note = if !rate_note.is_empty() {
            rate_note
        } else {
            mode.description.as_deref().map(str::trim).unwrap_or("")
        };
        let tone = permission_mode_tone(mode);
        let row = MenuRow {
            icon: Some(permission_mode_icon_for(mode)),
            icon_tint: permission_mode_menu_tint(p, mode),
            danger: tone == Tone::Danger,
            label: &mode.label,
            detail,
            usage_note,
            selected: selected_id == Some(mode.id.as_str()),
            ..Default::default()
        };
        if menu_row(ui, p, row).clicked() {
            picked = Some(mode.id.clone());
        }
    }
    picked
}

pub(in crate::ui) fn option_control_icon(control: &AgentOptionControl) -> Icon {
    // Keep auto_accept visually distinct from the adjacent permission mode selector's shield icon.
    if control
        .key()
        .is_some_and(|key| key.eq_ignore_ascii_case("auto_accept"))
    {
        return Icon::CircleCheck;
    }
    if let Some(raw_icon) = control.icon() {
        let norm: String = raw_icon
            .chars()
            .filter(|c| !matches!(c, '-' | '_' | ' '))
            .flat_map(char::to_lowercase)
            .collect();
        match norm.as_str() {
            "zap" => return Icon::Zap,
            "listtodo" | "listchecks" => return Icon::ListChecks,
            "shieldcheck" => return Icon::ShieldCheck,
            "workflow" | "waypoints" => return Icon::Waypoints,
            "bot" => return Icon::Bot,
            "sparkles" => return Icon::Sparkles,
            "brain" => return Icon::Brain,
            "gauge" => return Icon::Gauge,
            "globe" => return Icon::Globe,
            "search" => return Icon::Search,
            "wrench" => return Icon::Wrench,
            _ => {}
        }
    }
    match control.key().unwrap_or_default().to_ascii_lowercase().as_str() {
        k if is_speed_control_key(k) => Icon::Zap,
        "plan_mode" => Icon::ListChecks,
        "ultracode" => Icon::Waypoints,
        "agent" => Icon::Bot,
        _ => Icon::SlidersHorizontal,
    }
}

pub(in crate::ui) fn option_control_pill<'a>(
    p: &Palette,
    provider: &str,
    model_id: &str,
    control: &'a AgentOptionControl,
    options: &'a serde_json::Map<String, serde_json::Value>,
) -> Option<Pill<'a>> {
    let icon = option_control_icon(control);
    match control {
        AgentOptionControl::Select { key, choices, .. } => {
            if choices.is_empty() {
                return None;
            }
            let selected_value = control.read_select(options);
            let selected_choice = selected_value
                .and_then(|v| choices.iter().find(|choice| choice.value == v));
            let choice_label = selected_choice
                .map(|choice| choice.label.as_str())
                .unwrap_or_else(|| control.label());
            let pill_text: std::borrow::Cow<'a, str> = if selected_choice.is_some()
                && matches!(
                    choice_label.trim().to_ascii_lowercase().as_str(),
                    "on" | "off" | "enabled" | "disabled" | "true" | "false" | "default" | "none"
                )
                && !control.label().eq_ignore_ascii_case(choice_label)
            {
                std::borrow::Cow::Owned(format!("{}: {choice_label}", control.label()))
            } else {
                std::borrow::Cow::Borrowed(choice_label)
            };
            let (rate_detail, _) = selected_choice
                .map(|choice| {
                    crate::ui::mode_rates::option_choice_hint(
                        provider,
                        model_id,
                        key,
                        &choice.value,
                        &choice.label,
                    )
                })
                .unwrap_or(("", ""));
            let tooltip = if !rate_detail.is_empty() {
                format!("{}: {choice_label} · {rate_detail}", control.label())
            } else {
                format!("{}: {choice_label}", control.label())
            };
            let active = control.is_active(options);
            let tint = active.then(|| option_control_tint(p, key));
            Some(Pill {
                icon,
                brand: None,
                text: pill_text,
                tooltip,
                tint,
                gauge: None,
            })
        }
        AgentOptionControl::Toggle { key, label, .. } => {
            let enabled = control.read_toggle(options);
            let state_word = if enabled { "On" } else { "Off" };
            let (rate_detail, _) =
                crate::ui::mode_rates::option_choice_hint(provider, model_id, key, key, label);
            let tooltip = if !rate_detail.is_empty() {
                format!("{}: {state_word} · {rate_detail}", control.label())
            } else if let Some(desc) = control.description() {
                format!("{}: {state_word} · {desc}", control.label())
            } else {
                format!("{}: {state_word}", control.label())
            };
            let tint = enabled.then(|| option_control_tint(p, key));
            Some(Pill {
                icon,
                brand: None,
                text: std::borrow::Cow::Borrowed(control.label()),
                tooltip,
                tint,
                gauge: None,
            })
        }
        AgentOptionControl::Unknown => None,
    }
}

/// Filters `controls` to those that can be rendered in the composer options menu.
fn usable_option_controls(controls: &[AgentOptionControl]) -> Vec<&AgentOptionControl> {
    controls
        .iter()
        .filter(|control| match control {
            AgentOptionControl::Toggle { key, .. } => !key.is_empty(),
            AgentOptionControl::Select { key, choices, .. } => !key.is_empty() && !choices.is_empty(),
            AgentOptionControl::Unknown => false,
        })
        .collect()
}

/// Returns `(value_label, rate_detail)` for summarizing `control` in tooltips and headers.
fn option_control_summary<'a>(
    provider: &str,
    model_id: &str,
    control: &'a AgentOptionControl,
    options: &'a serde_json::Map<String, serde_json::Value>,
) -> (&'a str, &'static str) {
    match control {
        AgentOptionControl::Toggle { key, label, .. } => {
            let enabled = control.read_toggle(options);
            let value_label = if enabled { "On" } else { "Off" };
            let rate_detail = if enabled {
                crate::ui::mode_rates::option_choice_hint(provider, model_id, key, key, label).0
            } else {
                ""
            };
            (value_label, rate_detail)
        }
        AgentOptionControl::Select { key, choices, .. } => {
            let selected_choice = control
                .read_select(options)
                .and_then(|v| choices.iter().find(|choice| choice.value == v));
            let value_label = selected_choice.map_or("Default", |choice| choice.label.as_str());
            let (rate_detail, _) = selected_choice
                .map(|choice| {
                    crate::ui::mode_rates::option_choice_hint(
                        provider,
                        model_id,
                        key,
                        &choice.value,
                        &choice.label,
                    )
                })
                .unwrap_or(("", ""));
            (value_label, rate_detail)
        }
        AgentOptionControl::Unknown => ("", ""),
    }
}

/// Normalized fold-out pill combining all provider-specific additional options into one control.
/// Returns `None` when the active provider/model exposes no usable option controls.
pub(in crate::ui) fn options_menu_pill(
    p: &Palette,
    provider: &str,
    model_id: &str,
    controls: &[AgentOptionControl],
    options: &serde_json::Map<String, serde_json::Value>,
) -> Option<Pill<'static>> {
    let usable = usable_option_controls(controls);
    if usable.is_empty() {
        return None;
    }
    let mut active_count = 0usize;
    let mut first_tint: Option<Color32> = None;
    let mut mixed_tint = false;
    let mut lines = Vec::with_capacity(usable.len() + 1);
    for control in &usable {
        if control.is_active(options) {
            active_count += 1;
            if let Some(key) = control.key() {
                let raw = option_control_tint(p, key);
                match first_tint {
                    None => first_tint = Some(raw),
                    Some(prev) if prev != raw => mixed_tint = true,
                    _ => {}
                }
            }
        }
        let (value_label, rate_detail) = option_control_summary(provider, model_id, control, options);
        if rate_detail.is_empty() {
            lines.push(format!("{}: {value_label}", control.label()));
        } else {
            lines.push(format!("{}: {value_label} · {rate_detail}", control.label()));
        }
    }
    let text = if active_count > 0 {
        std::borrow::Cow::Owned(format!("Options · {active_count}"))
    } else {
        std::borrow::Cow::Borrowed("Options")
    };
    let header = if active_count > 0 {
        format!("Options · {active_count} active")
    } else {
        "Options".to_owned()
    };
    let mut tooltip = String::with_capacity(header.len() + lines.iter().map(|l| l.len() + 1).sum::<usize>());
    tooltip.push_str(&header);
    for line in lines {
        tooltip.push('\n');
        tooltip.push_str(&line);
    }
    let tint = (active_count > 0).then(|| {
        if mixed_tint {
            p.accent_text()
        } else {
            let raw = first_tint.unwrap_or(p.accent_bright);
            p.status_text(raw, p.surface1)
        }
    });
    Some(Pill {
        icon: Icon::SlidersHorizontal,
        brand: None,
        text,
        tooltip,
        tint,
        gauge: None,
    })
}

fn options_menu_width(
    ui: &Ui,
    provider: &str,
    model_id: &str,
    controls: &[&AgentOptionControl],
) -> f32 {
    const MIN_OPTIONS_WIDTH: f32 = 264.0;
    const MAX_OPTIONS_WIDTH: f32 = 360.0;
    let measure = |text: &str, size: f32, weight: Weight| {
        cached_no_wrap_galley(ui.painter(), text, ui_font(weight, size), Color32::PLACEHOLDER)
            .size()
            .x
    };
    let mut widest = MIN_OPTIONS_WIDTH;
    for control in controls {
        match control {
            AgentOptionControl::Toggle { key, label, .. } => {
                let (rate_detail, _) =
                    crate::ui::mode_rates::option_choice_hint(provider, model_id, key, key, label);
                let label_w = measure(control.label(), 13.0, Weight::Medium);
                let detail_w = if rate_detail.is_empty() {
                    0.0
                } else {
                    measure(rate_detail, 12.0, Weight::Regular) + 10.0
                };
                // Left pad + icon + label + gap + "Off" + gap + switch + right pad + popup frame.
                let toggle_w = 8.0 + 22.0 + label_w + detail_w + 12.0 + 22.0 + 6.0 + 28.0 + 8.0 + 10.0;
                let desc_w = control
                    .description()
                    .map_or(0.0, |d| measure(d, 12.0, Weight::Regular).min(240.0) + 8.0 + 22.0 + 64.0 + 18.0);
                widest = widest.max(toggle_w).max(desc_w);
            }
            AgentOptionControl::Select { key, choices, .. } => {
                let rows: Vec<(&str, std::borrow::Cow<'_, str>)> = choices
                    .iter()
                    .map(|choice| {
                        let (detail, _) = crate::ui::mode_rates::option_choice_hint(
                            provider,
                            model_id,
                            key,
                            &choice.value,
                            &choice.label,
                        );
                        (choice.label.as_str(), format_option_detail(detail))
                    })
                    .collect();
                let choice_w = menu_width(
                    ui,
                    rows.iter().map(|(label, detail)| (*label, detail.as_ref())),
                );
                let header_w = 8.0 + 22.0 + measure(control.label(), 13.0, Weight::Medium) + 80.0 + 18.0;
                widest = widest.max(choice_w).max(header_w);
            }
            AgentOptionControl::Unknown => {}
        }
    }
    widest.ceil().clamp(MIN_OPTIONS_WIDTH, MAX_OPTIONS_WIDTH)
}

/// Renders the shared fold-out Options pill and popup menu for both `Conversation` and
/// `NewWorkspace` composers.
///
/// Boolean toggle rows stay open on click so users can flip multiple toggles in one pass; select
/// choice rows reuse [`menu_row`] and close the menu on pick to match standard dropdown behavior.
#[allow(clippy::too_many_arguments)]
pub(in crate::ui) fn show_options_menu(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    provider: &str,
    model_id: &str,
    controls: &[AgentOptionControl],
    options: &serde_json::Map<String, serde_json::Value>,
    pill: &Pill<'_>,
    max_text_width: f32,
    may_open_menu: bool,
) -> Option<(String, String, serde_json::Value)> {
    let usable = usable_option_controls(controls);
    if usable.is_empty() {
        return None;
    }
    let popup_id = ui.make_persistent_id(id_salt);
    let need_width = egui::Popup::is_id_open(ui.ctx(), popup_id) || may_open_menu;
    let menu_w = if need_width {
        options_menu_width(ui, provider, model_id, &usable)
    } else {
        264.0
    };
    let style = SelectStyle {
        icon: Some(pill.icon),
        brand: pill.brand,
        gauge: pill.gauge,
        tooltip: &pill.tooltip,
        max_text_width,
        menu_width: menu_w,
        tint: pill.tint,
        ..Default::default()
    };
    let text = if max_text_width > 0.0 {
        pill.text.as_ref()
    } else {
        ""
    };
    let mut picked = None;
    select(ui, p, id_salt, text, style, |ui| {
        menu_caption(ui, p, "Options");
        let mut prev_was_select = false;
        for (idx, control) in usable.iter().enumerate() {
            match control {
                AgentOptionControl::Toggle { key, .. } => {
                    if prev_was_select {
                        menu_separator(ui, p);
                    }
                    let enabled = control.read_toggle(options);
                    if option_menu_toggle_row(ui, p, provider, model_id, control, enabled).clicked()
                    {
                        picked = Some((key.clone(), control.label().to_owned(), json!(!enabled)));
                    }
                    prev_was_select = false;
                }
                AgentOptionControl::Select { key, choices, .. } => {
                    if idx > 0 {
                        menu_separator(ui, p);
                    }
                    let selected_value = control.read_select(options);
                    let active = control.is_active(options);
                    let (current_label, _) =
                        option_control_summary(provider, model_id, control, options);
                    option_menu_select_header(
                        ui,
                        p,
                        control,
                        current_label,
                        active,
                        active.then(|| option_control_tint(p, key)),
                    );
                    for choice in choices {
                        let (rate_detail, rate_note) = crate::ui::mode_rates::option_choice_hint(
                            provider,
                            model_id,
                            key,
                            &choice.value,
                            &choice.label,
                        );
                        let usage_note = if !rate_note.is_empty() {
                            rate_note
                        } else {
                            choice.description.as_deref().unwrap_or("")
                        };
                        let detail = format_option_detail(rate_detail);
                        let row = MenuRow {
                            label: &choice.label,
                            detail: detail.as_ref(),
                            usage_note,
                            selected: selected_value == Some(choice.value.as_str()),
                            ..Default::default()
                        };
                        if menu_row(ui, p, row).clicked()
                            && selected_value != Some(choice.value.as_str())
                        {
                            picked = Some((
                                key.clone(),
                                control.label().to_owned(),
                                json!(choice.value),
                            ));
                        }
                    }
                    prev_was_select = true;
                }
                AgentOptionControl::Unknown => {}
            }
        }
    });
    picked
}

fn option_menu_select_header(
    ui: &mut Ui,
    p: &Palette,
    control: &AgentOptionControl,
    current_label: &str,
    active: bool,
    active_tint: Option<Color32>,
) {
    let p = &p.on_own_surface();
    let desc = control.description();
    let width = if ui.is_sizing_pass() {
        220.0
    } else {
        ui.available_width().ceil()
    };
    let text_left = 8.0 + 22.0;
    let desc_galley = desc.map(|d| {
        wrapped_galley(
            ui,
            d,
            ui_font(Weight::Regular, 12.0),
            p.foreground_muted,
            (width - text_left - 8.0).max(40.0),
        )
    });
    let top_h = ui_row(20.0);
    let height = match &desc_galley {
        Some(g) => (6.0 + top_h + 2.0 + g.size().y + 4.0).ceil(),
        None => (4.0 + top_h + 2.0).ceil(),
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let icon_cy = rect.top() + if desc_galley.is_some() { 6.0 } else { 4.0 } + top_h * 0.5;
    let left = rect.left() + 8.0;
    let right = rect.right() - 8.0;
    let value_color = match active_tint {
        Some(tint) if active => p.status_text(tint, ui.stack().bg_color()),
        _ => p.foreground_muted,
    };
    paint_icon(
        ui,
        option_control_icon(control),
        Pos2::new(left + 7.0, icon_cy),
        14.0,
        value_color,
    );
    let value_font = ui_font(Weight::Regular, 12.0);
    let value_galley = cached_no_wrap_galley(ui.painter(), current_label, value_font, value_color);
    let value_x = right - value_galley.size().x;
    ui.painter().galley(
        Pos2::new(value_x, row_galley_top(ui.painter(), icon_cy, &value_galley)),
        value_galley,
        value_color,
    );
    let label_room = (value_x - 8.0 - (rect.left() + text_left)).max(0.0);
    paint_truncated_text(
        ui.painter(),
        rect.left() + text_left,
        icon_cy,
        label_room,
        control.label(),
        ui_font(Weight::Medium, 12.0),
        p.foreground_muted,
    );
    if let Some(g) = desc_galley {
        ui.painter().galley(
            Pos2::new(rect.left() + text_left, rect.top() + 6.0 + top_h + 2.0),
            g,
            p.foreground_muted,
        );
    }
    let spoken = match desc {
        Some(d) => format!("{}: {current_label}. {d}", control.label()),
        None => format!("{}: {current_label}", control.label()),
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), &spoken));
}

fn option_menu_toggle_row(
    ui: &mut Ui,
    p: &Palette,
    provider: &str,
    model_id: &str,
    control: &AgentOptionControl,
    enabled: bool,
) -> egui::Response {
    let p = &p.on_own_surface();
    let key = control.key().unwrap_or_default();
    let (rate_detail, _) =
        crate::ui::mode_rates::option_choice_hint(provider, model_id, key, key, control.label());
    let desc = control.description();
    let state_word = if enabled { "On" } else { "Off" };
    let switch_w = if p.classic_controls() { 16.0 } else { 28.0 };
    let width = if ui.is_sizing_pass() {
        264.0
    } else {
        ui.available_width().ceil()
    };
    let text_left = 8.0 + 22.0;
    let state_font = ui_font(Weight::Regular, 12.0);
    let state_w = cached_no_wrap_galley(ui.painter(), "Off", state_font.clone(), Color32::PLACEHOLDER)
        .size()
        .x
        .ceil();
    let controls_w = state_w + 6.0 + switch_w;
    let text_room = (width - text_left - controls_w - 18.0).max(40.0);
    let sub_text = match (rate_detail.is_empty(), desc) {
        (true, None) => None,
        (false, None) => Some(rate_detail.to_owned()),
        (true, Some(d)) => Some(d.to_owned()),
        (false, Some(d)) => Some(format!("{rate_detail} · {d}")),
    };
    let sub_galley = sub_text.as_deref().map(|s| {
        wrapped_galley(
            ui,
            s,
            ui_font(Weight::Regular, 12.0),
            p.foreground_muted,
            text_room,
        )
    });
    let line_h = ui_row(20.0);
    let height = match &sub_galley {
        Some(g) => (6.0 + line_h + 2.0 + g.size().y + 6.0).ceil().max(menu_row_height()),
        None => menu_row_height(),
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hot = resp.hovered() || resp.has_focus();
    let row_bg = ui.stack().bg_color().blend(crate::ui::widgets::hover_fill(p));
    let radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(2)
    } else {
        CornerRadius::same(5)
    };
    if p.classic_controls() && hot {
        ui.painter().rect_filled(rect, radius, p.surface_selected);
        if resp.has_focus() {
            if p.win2k {
                crate::win2k::paint_focus(ui.painter(), rect.shrink(1.0), p.on_selection().foreground);
            } else {
                ui.painter().rect_stroke(
                    rect,
                    radius,
                    Stroke::new(1.0, p.border_focus),
                    StrokeKind::Inside,
                );
            }
        }
    } else {
        paint_hover(ui, p, resp.id, rect, radius, hot);
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, p.border_focus),
                StrokeKind::Inside,
            );
        }
    }
    let row_p = if p.classic_controls() && hot {
        p.on_selection()
    } else {
        p.in_row_on(hot, row_bg)
    };
    let active_raw = option_control_tint(&row_p, key);
    let active_color = row_p.status_text(active_raw, row_bg);
    let icon_color = if enabled {
        active_color
    } else {
        row_p.foreground_muted
    };
    let label_color = row_p.foreground;
    let state_color = if enabled {
        active_color
    } else {
        row_p.foreground_muted
    };
    let top_cy = if sub_galley.is_some() {
        rect.top() + 6.0 + line_h * 0.5
    } else {
        rect.center().y
    };
    let left = rect.left() + 8.0;
    let right = rect.right() - 8.0;
    paint_icon(
        ui,
        option_control_icon(control),
        Pos2::new(left + 7.0, top_cy),
        14.0,
        icon_color,
    );
    paint_truncated_text(
        ui.painter(),
        rect.left() + text_left,
        top_cy,
        text_room,
        control.label(),
        ui_font(Weight::Medium, 13.0),
        label_color,
    );
    if let Some(g) = sub_galley {
        let sub_color = if !rate_detail.is_empty() && desc.is_none() {
            row_p.status_text(row_p.status_warning, row_bg)
        } else {
            row_p.foreground_muted
        };
        ui.painter().galley(
            Pos2::new(rect.left() + text_left, rect.top() + 6.0 + line_h + 2.0),
            g,
            sub_color,
        );
    }
    let switch_cy = rect.center().y;
    let switch_rect = Rect::from_center_size(
        Pos2::new(right - switch_w * 0.5, switch_cy),
        Vec2::new(switch_w, 16.0),
    );
    let state_galley = cached_no_wrap_galley(ui.painter(), state_word, state_font, state_color);
    let state_x = switch_rect.left() - 6.0 - state_galley.size().x;
    ui.painter().galley(
        Pos2::new(state_x, row_galley_top(ui.painter(), switch_cy, &state_galley)),
        state_galley,
        state_color,
    );
    if p.classic_controls() {
        let center = switch_rect.center();
        if p.macos9 {
            crate::macos9::choice(
                ui.painter(),
                center,
                enabled,
                false,
                hot,
                resp.is_pointer_button_down_on(),
            );
        } else if p.nextstep {
            crate::nextstep::choice(
                ui.painter(),
                center,
                enabled,
                false,
                hot,
                resp.is_pointer_button_down_on(),
            );
        } else if p.winxp {
            crate::winxp::paint_checkbox(
                ui.painter(),
                center,
                enabled,
                hot,
                resp.is_pointer_button_down_on(),
            );
        } else {
            crate::ui::widgets::paint_checkbox(ui, &row_p, center, enabled);
        }
    } else {
        let track_fill = if enabled {
            active_raw
        } else if row_p.dark {
            row_p.surface3
        } else {
            row_p.surface4
        };
        ui.painter()
            .rect_filled(switch_rect, CornerRadius::same(8), track_fill);
        if hot {
            ui.painter().rect_stroke(
                switch_rect,
                CornerRadius::same(8),
                Stroke::new(1.0, p.border_focus),
                StrokeKind::Inside,
            );
        }
        let knob_x = if enabled {
            switch_rect.right() - 8.0
        } else {
            switch_rect.left() + 8.0
        };
        ui.painter()
            .circle_filled(Pos2::new(knob_x, switch_cy), 5.5, row_p.on_accent(track_fill));
    }
    let spoken = match sub_text {
        Some(sub) => format!("{}: {state_word}. {sub}", control.label()),
        None => format!("{}: {state_word}", control.label()),
    };
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), enabled, &spoken)
    });
    resp
}

#[allow(clippy::too_many_arguments)]
pub(in crate::ui) fn show_option_control(
    ui: &mut Ui,
    p: &Palette,
    id_prefix: &str,
    provider: &str,
    model_id: &str,
    control: &AgentOptionControl,
    options: &serde_json::Map<String, serde_json::Value>,
    pill: &Pill<'_>,
    max_text_width: f32,
    may_open_menu: bool,
) -> Option<(String, String, serde_json::Value)> {
    match control {
        AgentOptionControl::Select { key, choices, .. } => {
            let selected_value = control.read_select(options);
            let id_salt = (id_prefix, key.as_str());
            let popup_id = ui.make_persistent_id(id_salt);
            let need_width = egui::Popup::is_id_open(ui.ctx(), popup_id) || may_open_menu;
            let row_hints: Vec<(&str, &str)> = if need_width {
                choices
                    .iter()
                    .map(|choice| {
                        let (rate_detail, usage_note) = crate::ui::mode_rates::option_choice_hint(
                            provider,
                            model_id,
                            key,
                            &choice.value,
                            &choice.label,
                        );
                        let note = if !usage_note.is_empty() {
                            usage_note
                        } else {
                            choice.description.as_deref().unwrap_or("")
                        };
                        (rate_detail, note)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let menu_w = if need_width {
                menu_width(
                    ui,
                    choices
                        .iter()
                        .zip(&row_hints)
                        .map(|(choice, (detail, _))| (choice.label.as_str(), *detail)),
                )
                .max(180.0)
            } else {
                180.0
            };
            let style = SelectStyle {
                icon: Some(pill.icon),
                brand: pill.brand,
                gauge: pill.gauge,
                tooltip: &pill.tooltip,
                max_text_width,
                menu_width: menu_w,
                tint: pill.tint,
                ..Default::default()
            };
            let text = if max_text_width > 0.0 {
                pill.text.as_ref()
            } else {
                ""
            };
            let mut picked = None;
            select(ui, p, id_salt, text, style, |ui| {
                menu_caption(ui, p, control.label());
                for (idx, choice) in choices.iter().enumerate() {
                    let (detail, usage_note) = row_hints.get(idx).copied().unwrap_or_else(|| {
                        let (rate_detail, rate_note) = crate::ui::mode_rates::option_choice_hint(
                            provider,
                            model_id,
                            key,
                            &choice.value,
                            &choice.label,
                        );
                        let note = if !rate_note.is_empty() {
                            rate_note
                        } else {
                            choice.description.as_deref().unwrap_or("")
                        };
                        (rate_detail, note)
                    });
                    let row = MenuRow {
                        label: &choice.label,
                        detail,
                        usage_note,
                        selected: selected_value == Some(choice.value.as_str()),
                        ..Default::default()
                    };
                    if menu_row(ui, p, row).clicked()
                        && selected_value != Some(choice.value.as_str())
                    {
                        picked = Some((
                            key.clone(),
                            control.label().to_owned(),
                            json!(choice.value),
                        ));
                    }
                }
            });
            picked
        }
        AgentOptionControl::Toggle { key, .. } => {
            let enabled = control.read_toggle(options);
            let resp = option_toggle_pill(ui, p, pill, max_text_width, enabled);
            resp.clicked()
                .then(|| (key.clone(), control.label().to_owned(), json!(!enabled)))
        }
        AgentOptionControl::Unknown => None,
    }
}

pub(in crate::ui) fn option_toggle_pill(
    ui: &mut Ui,
    p: &Palette,
    pill: &Pill<'_>,
    max_text_width: f32,
    active: bool,
) -> egui::Response {
    const PAD: f32 = 8.0;
    const ICON_SLOT: f32 = 20.0;
    const END_PAD: f32 = 10.0;
    let font = ui_font(Weight::Regular, 13.0);
    let label = if max_text_width > 0.0 {
        pill.text.as_ref()
    } else {
        ""
    };
    let text_w = if label.is_empty() {
        0.0
    } else {
        cached_no_wrap_galley(ui.painter(), label, font.clone(), Color32::PLACEHOLDER)
            .size()
            .x
            .min(max_text_width)
    };
    let width = if label.is_empty() {
        (2.0 * PAD + 14.0).ceil()
    } else {
        (PAD + ICON_SLOT + text_w + END_PAD).ceil()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, ui_row(CONTROL_HEIGHT)), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), active, &pill.tooltip)
    });
    let hot = resp.hovered() || resp.has_focus();
    let accent = pill.tint.unwrap_or(p.accent_bright);
    let radius = CornerRadius::same((rect.height() * 0.5) as u8);
    if p.macos9 {
        crate::macos9::button(ui.painter(), rect, &resp, false, active);
    } else if p.nextstep {
        crate::nextstep::button(ui.painter(), rect, &resp, false, active);
    } else if p.win2k {
        crate::ui::widgets::paint_tool_button(ui, rect, hot, active, active);
        if resp.has_focus() {
            crate::win2k::paint_focus(ui.painter(), rect.shrink(2.0), p.on_own_surface().foreground);
        }
    } else if p.winxp {
        crate::winxp::paint_button(
            ui.painter(),
            rect,
            crate::winxp::XpButtonKind::Toolbar,
            resp.hovered(),
            active,
            resp.has_focus(),
            active,
        );
    } else if active {
        ui.painter()
            .rect_filled(rect, radius, accent.gamma_multiply(0.14));
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(
                1.0,
                if resp.has_focus() {
                    p.border_focus
                } else if hot {
                    p.hover_border()
                } else {
                    accent.gamma_multiply(0.45)
                },
            ),
            StrokeKind::Inside,
        );
    } else {
        paint_hover(ui, p, resp.id, rect, radius, hot);
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, p.border_focus),
                StrokeKind::Inside,
            );
        }
    }
    if p.high_contrast && !ui.is_enabled() {
        crate::high_contrast::paint_unavailable(ui.painter(), p, rect);
    }
    let cy = rect.center().y;
    let tint = if p.macos9 && resp.is_pointer_button_down_on() && resp.hovered() {
        crate::macos9::PAPER
    } else {
        match pill.tint {
            Some(tint) if active => {
                p.status_text(tint, p.surface1.blend(tint.gamma_multiply(0.14)))
            }
            Some(tint) => p.status_text(tint, p.surface1),
            None if active || hot || p.win2k || p.nextstep => p.foreground,
            None => p.foreground_muted,
        }
    };
    let icon_x = if label.is_empty() {
        rect.center().x
    } else {
        rect.left() + PAD + 7.0
    };
    paint_icon(ui, pill.icon, Pos2::new(icon_x, cy), 14.0, tint);
    if !label.is_empty() {
        paint_truncated_text(
            ui.painter(),
            rect.left() + PAD + ICON_SLOT,
            cy,
            text_w + 2.0,
            label,
            font,
            tint,
        );
    }
    tooltip(resp.clone(), p, &pill.tooltip, None);
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::UiCommand;
    use crate::protocol::ProviderSnapshotEntry;
    use crate::state::{AppState, ConnectionState};
    use crate::ui::composer::show_composer;
    use egui::{Modifiers, Rect};

    #[test]
    fn composer_speed_control_displays_multipliers_and_emits_rpc_for_fast_and_ultrafast() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (_event_tx, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        let mut info = crate::protocol::ServerInfo::default();
        info.features.provider_option_controls = true;
        info.features.agent_config_apply = true;
        state.connection = ConnectionState::Connected(info);
        state.providers = vec![ProviderSnapshotEntry {
            provider: "codex".into(),
            label: Some("Codex".into()),
            enabled: Some(true),
            models: Some(vec![serde_json::from_value(json!({
                "provider": "codex",
                "id": "gpt-6.2-sol",
                "label": "GPT-6.2-Sol"
            }))
            .unwrap()]),
            ..Default::default()
        }];
        let mut snap: crate::protocol::AgentSnapshot = serde_json::from_value(json!({
            "id": "agent-speed",
            "provider": "codex",
            "cwd": "/repo",
            "model": "gpt-6.2-sol",
            "status": "idle",
            "controls": [
                {
                    "type": "select",
                    "key": "service_tier",
                    "label": "Speed",
                    "icon": "zap",
                    "desktopTrigger": "icon",
                    "defaultValue": "default",
                    "choices": [
                        { "value": "default", "label": "Standard" },
                        { "value": "flex", "label": "Flex", "description": "Slower processing, reduced usage" },
                        { "value": "fast", "label": "Fast" },
                        { "value": "ultrafast", "label": "Ultrafast" }
                    ]
                },
                {
                    "type": "toggle",
                    "key": "plan_mode",
                    "label": "Plan",
                    "icon": "list-todo",
                    "defaultValue": false
                }
            ],
            "options": {
                "service_tier": "default",
                "plan_mode": false
            }
        }))
        .unwrap();
        snap.normalize_option_controls();
        state.agents.insert(
            "agent-speed".into(),
            crate::state::AgentEntry::from_snapshot(snap, None),
        );
        state.selected_agent_id = Some("agent-speed".into());

        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 500.0));
        let run_frame = |ctx: &egui::Context, state: &mut AppState, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                egui::Panel::bottom("test_composer").show(ui, |ui| {
                    show_composer(ui, state);
                });
            });
            out.textures_delta.clear();
            let texts: Vec<(String, Pos2)> = out
                .shapes
                .iter()
                .filter_map(|item| match &item.shape {
                    egui::Shape::Text(text) => {
                        Some((text.galley.text().to_owned(), text.pos + text.galley.size() * 0.5))
                    }
                    _ => None,
                })
                .collect();
            texts
        };

        let click_at = |ctx: &egui::Context, state: &mut AppState, pos: Pos2| {
            let _ = run_frame(
                ctx,
                state,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
            run_frame(
                ctx,
                state,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: Modifiers::NONE,
                    },
                ],
            )
        };

        // Settle bottom panel layout before clicking the single normalized Options pill.
        let _ = run_frame(&ctx, &mut state, Vec::new());
        let texts = run_frame(&ctx, &mut state, Vec::new());
        let options_pos = texts
            .iter()
            .find(|(t, _)| t == "Options")
            .map(|(_, pos)| *pos)
            .expect("single normalized Options pill should render");
        assert!(
            texts.iter().all(|(t, _)| t != "Standard" && t != "Plan"),
            "provider options must not render as separate inline pills: {texts:?}"
        );

        // Open Options menu: both Speed choices (with rate multipliers) and Plan toggle row appear.
        let _ = click_at(&ctx, &mut state, options_pos);
        let menu_texts = run_frame(&ctx, &mut state, Vec::new());
        assert!(
            menu_texts.iter().any(|(t, _)| t == "Speed"),
            "Speed section header should appear in Options menu"
        );
        assert!(
            menu_texts.iter().any(|(t, _)| t == "Plan"),
            "Plan toggle row should appear in Options menu"
        );
        assert!(
            menu_texts.iter().any(|(t, _)| t == "Slower · lower cost"),
            "Flex hint should appear in Options menu, got: {:?}",
            menu_texts.iter().map(|(t, _)| t).collect::<Vec<_>>()
        );
        assert!(
            menu_texts.iter().any(|(t, _)| t == "2× usage"),
            "Fast multiplier 2× usage should appear in Options menu, got: {:?}",
            menu_texts.iter().map(|(t, _)| t).collect::<Vec<_>>()
        );
        assert!(
            menu_texts.iter().any(|(t, _)| t == "6× included"),
            "Ultrafast multiplier 6× included should appear in Options menu, got: {:?}",
            menu_texts.iter().map(|(t, _)| t).collect::<Vec<_>>()
        );

        // Toggle Plan first: emits SetOption("plan_mode", true) AND keeps the menu open.
        let plan_pos = menu_texts
            .iter()
            .find(|(t, _)| t == "Plan")
            .map(|(_, pos)| *pos)
            .expect("Plan toggle row in Options menu");
        let _ = click_at(&ctx, &mut state, plan_pos);
        match cmd_rx.try_recv().expect("Plan toggle RPC") {
            UiCommand::SetOption {
                agent_id,
                key,
                value,
                ..
            } => {
                assert_eq!(agent_id, "agent-speed");
                assert_eq!(key, "plan_mode");
                assert_eq!(value, json!(true));
            }
            other => panic!("expected SetOption for plan_mode, got {other:?}"),
        }
        let still_open = run_frame(&ctx, &mut state, Vec::new());
        assert!(
            still_open.iter().any(|(t, _)| t == "Options · 1"),
            "pill should show active count 1 after enabling Plan: {still_open:?}"
        );
        assert!(
            still_open.iter().any(|(t, _)| t == "Fast"),
            "toggling Plan must keep Options menu open for subsequent edits"
        );

        // Select "Fast": emits SetOption("service_tier", "fast"), closes menu, updates active count to 2.
        let fast_pos = still_open
            .iter()
            .find(|(t, _)| t == "Fast")
            .map(|(_, pos)| *pos)
            .expect("Fast row in Options menu");
        let _ = click_at(&ctx, &mut state, fast_pos);
        match cmd_rx.try_recv().expect("Fast RPC") {
            UiCommand::SetOption {
                agent_id,
                key,
                value,
                use_config_apply,
                ..
            } => {
                assert_eq!(agent_id, "agent-speed");
                assert_eq!(key, "service_tier");
                assert_eq!(value, json!("fast"));
                assert!(use_config_apply);
            }
            other => panic!("expected SetOption for fast, got {other:?}"),
        }
        let after_fast = run_frame(&ctx, &mut state, Vec::new());
        let active2_pos = after_fast
            .iter()
            .find(|(t, _)| t == "Options · 2")
            .map(|(_, pos)| *pos)
            .expect("pill label should update to Options · 2");
        assert!(
            after_fast.iter().all(|(t, _)| t != "Ultrafast"),
            "picking a Select choice should close the Options menu"
        );
        let controls = state.agents["agent-speed"].snapshot.effective_controls();
        let options = state.agents["agent-speed"].snapshot.effective_options();
        let summary_pill = options_menu_pill(
            &state.palette,
            "codex",
            "gpt-6.2-sol",
            &controls,
            &options,
        )
        .unwrap();
        assert_eq!(summary_pill.text.as_ref(), "Options · 2");
        assert!(
            summary_pill.tooltip.contains("Speed: Fast · 2×"),
            "tooltip: {}",
            summary_pill.tooltip
        );
        assert!(
            summary_pill.tooltip.contains("Plan: On"),
            "tooltip: {}",
            summary_pill.tooltip
        );
        drop(summary_pill);
        drop(controls);
        drop(options);

        // Re-open Options menu and select "Ultrafast": emits SetOption("service_tier", "ultrafast").
        let _ = click_at(&ctx, &mut state, active2_pos);
        let menu_texts2 = run_frame(&ctx, &mut state, Vec::new());
        let ultra_pos = menu_texts2
            .iter()
            .find(|(t, _)| t == "Ultrafast")
            .map(|(_, pos)| *pos)
            .expect("Ultrafast row in Options menu");
        let _ = click_at(&ctx, &mut state, ultra_pos);
        match cmd_rx.try_recv().expect("Ultrafast RPC") {
            UiCommand::SetOption {
                agent_id,
                key,
                value,
                ..
            } => {
                assert_eq!(agent_id, "agent-speed");
                assert_eq!(key, "service_tier");
                assert_eq!(value, json!("ultrafast"));
            }
            other => panic!("expected SetOption for ultrafast, got {other:?}"),
        }
        let controls = state.agents["agent-speed"].snapshot.effective_controls();
        let options = state.agents["agent-speed"].snapshot.effective_options();
        let ultra_pill = options_menu_pill(
            &state.palette,
            "codex",
            "gpt-6.2-sol",
            &controls,
            &options,
        )
        .unwrap();
        assert!(
            ultra_pill.tooltip.contains("Speed: Ultrafast · 6× included"),
            "tooltip: {}",
            ultra_pill.tooltip
        );
    }

    #[test]
    fn composer_option_controls_cover_claude_cursor_grok_opencode_omp_factory_and_copilot() {
        let (_, state) = crate::ui::tests::test_ctx_and_state();
        let p = &state.palette;

        // 1. Claude: fast_mode toggle + ultracode toggle with PascalCase "Workflow" icon.
        let claude_fast: AgentOptionControl = serde_json::from_value(json!({
            "type": "toggle",
            "key": "fast_mode",
            "label": "Fast",
            "icon": "zap"
        }))
        .unwrap();
        let claude_ultracode: AgentOptionControl = serde_json::from_value(json!({
            "type": "toggle",
            "key": "ultracode",
            "label": "Ultracode",
            "icon": "Workflow"
        }))
        .unwrap();
        let opts = json!({ "fast_mode": true, "ultracode": true }).as_object().unwrap().clone();
        let fast_pill = option_control_pill(p, "claude", "claude-opus-5-5", &claude_fast, &opts).unwrap();
        assert_eq!(fast_pill.icon, Icon::Zap);
        assert!(fast_pill.tooltip.contains("2× · credits only"), "tooltip: {}", fast_pill.tooltip);
        assert!(fast_pill.tint.is_some());
        let ultra_pill = option_control_pill(p, "claude", "claude-opus-5-5", &claude_ultracode, &opts).unwrap();
        assert_eq!(ultra_pill.icon, Icon::Waypoints);
        assert_eq!(ultra_pill.tint, Some(p.accent_bright));

        // 2. Cursor ACP: fast select without defaultValue ("off" inactive, "on" active + rate detail).
        let cursor_fast: AgentOptionControl = serde_json::from_value(json!({
            "type": "select",
            "key": "fast",
            "label": "Fast",
            "icon": "zap",
            "choices": [
                { "value": "off", "label": "Off" },
                { "value": "on", "label": "On" }
            ]
        }))
        .unwrap();
        let off_opts = json!({ "fast": "off" }).as_object().unwrap().clone();
        let off_pill = option_control_pill(p, "cursor", "grok-4.7-500k", &cursor_fast, &off_opts).unwrap();
        assert_eq!(off_pill.text.as_ref(), "Fast: Off");
        assert!(off_pill.tint.is_none(), "Cursor Fast=off must not highlight as active");
        let on_opts = json!({ "fast": "on" }).as_object().unwrap().clone();
        let on_pill = option_control_pill(p, "cursor", "grok-4.7-500k", &cursor_fast, &on_opts).unwrap();
        assert_eq!(on_pill.text.as_ref(), "Fast: On");
        assert!(on_pill.tint.is_some(), "Cursor Fast=on must highlight as active");
        assert!(on_pill.tooltip.contains("1.5× vs 500K"), "tooltip: {}", on_pill.tooltip);

        // 3. Grok Build & Factory & OpenCode & OMP speed/auto_accept controls.
        let grok_speed: AgentOptionControl = serde_json::from_value(json!({
            "type": "select",
            "key": "service_tier",
            "label": "Speed",
            "defaultValue": "default",
            "choices": [
                { "value": "default", "label": "Standard" },
                { "value": "fast", "label": "Fast" }
            ]
        }))
        .unwrap();
        let fast_tier = json!({ "service_tier": "fast" }).as_object().unwrap().clone();
        let grok_pill = option_control_pill(p, "grok", "grok-4.5", &grok_speed, &fast_tier).unwrap();
        assert!(grok_pill.tooltip.contains("2× in · 3× out"), "tooltip: {}", grok_pill.tooltip);

        let factory_speed: AgentOptionControl = serde_json::from_value(json!({
            "type": "select",
            "key": "service_tier",
            "label": "Speed",
            "defaultValue": "default",
            "choices": [
                { "value": "default", "label": "Standard" },
                { "value": "ultrafast", "label": "Ultrafast" }
            ]
        }))
        .unwrap();
        let ultra_tier = json!({ "service_tier": "ultrafast" }).as_object().unwrap().clone();
        let factory_pill = option_control_pill(p, "factory-droid", "gpt-6.2-sol", &factory_speed, &ultra_tier).unwrap();
        assert!(factory_pill.tooltip.contains("3×"), "tooltip: {}", factory_pill.tooltip);

        let omp_pill = option_control_pill(p, "omp", "openai/gpt-6-astra", &claude_fast, &opts).unwrap();
        assert!(omp_pill.tooltip.contains("2×"), "tooltip: {}", omp_pill.tooltip);

        let opencode_auto: AgentOptionControl = serde_json::from_value(json!({
            "type": "toggle",
            "key": "auto_accept",
            "label": "Auto Accept",
            "icon": "shield-check"
        }))
        .unwrap();
        let auto_opts = json!({ "auto_accept": true }).as_object().unwrap().clone();
        let auto_pill = option_control_pill(p, "opencode", "openai/gpt-6.2-sol", &opencode_auto, &auto_opts).unwrap();
        assert_eq!(auto_pill.icon, Icon::CircleCheck);
        assert_eq!(auto_pill.tint, Some(p.status_text(p.status_success, p.surface1)));

        // 4. Copilot ACP: agent select without defaultValue treats ""="Default" as inactive.
        let copilot_agent: AgentOptionControl = serde_json::from_value(json!({
            "type": "select",
            "key": "agent",
            "label": "Agent",
            "choices": [
                { "value": "", "label": "Default" },
                { "value": "reviewer", "label": "Reviewer" }
            ]
        }))
        .unwrap();
        let def_agent = json!({ "agent": "" }).as_object().unwrap().clone();
        let def_pill = option_control_pill(p, "copilot", "claude-opus-4.8", &copilot_agent, &def_agent).unwrap();
        assert_eq!(def_pill.icon, Icon::Bot);
        assert_eq!(def_pill.text.as_ref(), "Agent: Default");
        assert!(def_pill.tint.is_none());
    }

    #[test]
    fn glm_permission_mode_and_auto_accept_share_pill_geometry_with_distinct_icons() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (_event_tx, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        let mut info = crate::protocol::ServerInfo::default();
        info.features.provider_option_controls = true;
        info.features.agent_config_apply = true;
        state.connection = ConnectionState::Connected(info);

        let mut snap: crate::protocol::AgentSnapshot = serde_json::from_value(json!({
            "id": "agent-glm",
            "provider": "glm",
            "cwd": "/repo",
            "status": "idle",
            "currentModeId": "ask",
            "availableModes": [
                { "id": "ask", "label": "Ask for permission", "description": "Prompts before edits and commands", "icon": "Shield", "permissionTier": "safe" },
                { "id": "full-access", "label": "Full access", "description": "Runs tools without asking", "icon": "ShieldOff", "permissionTier": "dangerous", "colorTier": "dangerous", "isUnattended": true }
            ],
            "controls": [
                {
                    "type": "toggle",
                    "key": "auto_accept",
                    "label": "Auto Accept",
                    "description": "Automatically approves permission prompts.",
                    "icon": "shield-check",
                    "defaultValue": false
                }
            ],
            "options": {
                "auto_accept": false
            }
        }))
        .unwrap();
        snap.normalize_option_controls();
        let mode_pill = permission_mode_pill(
            &state.palette,
            snap.available_modes.as_deref().unwrap(),
            snap.current_mode_id.as_deref(),
        );
        let controls = snap.effective_controls();
        let opts = snap.effective_options();
        let auto_pill = option_control_pill(&state.palette, "glm", "", &controls[0], &opts).unwrap();
        assert_eq!(mode_pill.icon, Icon::ShieldCheck);
        assert_eq!(auto_pill.icon, Icon::CircleCheck);
        assert_ne!(mode_pill.icon, auto_pill.icon, "Auto Accept must not duplicate mode shield icon");
        assert!(mode_pill.tooltip.contains("Prompts before edits and commands"));
        assert!(auto_pill.tooltip.contains("Auto Accept: Off"));
        drop(auto_pill);
        drop(controls);
        drop(opts);

        state.agents.insert(
            "agent-glm".into(),
            crate::state::AgentEntry::from_snapshot(snap, None),
        );
        state.selected_agent_id = Some("agent-glm".into());

        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 500.0));
        let run_frame = |ctx: &egui::Context, state: &mut AppState, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                egui::Panel::bottom("test_glm_composer").show(ui, |ui| {
                    show_composer(ui, state);
                });
            });
            out.textures_delta.clear();
            out
        };

        let _ = run_frame(&ctx, &mut state, Vec::new());
        let out = run_frame(&ctx, &mut state, Vec::new());
        let find_text = |out: &egui::FullOutput, label: &str| {
            out.shapes.iter().find_map(|item| match &item.shape {
                egui::Shape::Text(text) if text.galley.text() == label => Some((
                    text.pos + text.galley.size() * 0.5,
                    Rect::from_min_size(text.pos, text.galley.size()),
                )),
                _ => None,
            })
        };
        let (mode_pos, mode_rect) = find_text(&out, "Ask for permission").expect("mode pill");
        let (options_pos, options_rect) = find_text(&out, "Options").expect("normalized Options pill");
        assert!(
            find_text(&out, "Auto Accept").is_none(),
            "Auto Accept must fold inside Options menu rather than occupying its own pill slot"
        );
        // Both pills sit on the exact same vertical midline inside the toolbar.
        assert!((mode_pos.y - options_pos.y).abs() < 1.0, "mode_pos={mode_pos:?} options_pos={options_pos:?}");
        assert!(options_rect.left() > mode_rect.right());

        // Open Options menu and click Auto Accept toggle row -> emits SetOption("auto_accept", true).
        let _ = run_frame(
            &ctx,
            &mut state,
            vec![
                egui::Event::PointerMoved(options_pos),
                egui::Event::PointerButton {
                    pos: options_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        let _ = run_frame(
            &ctx,
            &mut state,
            vec![
                egui::Event::PointerMoved(options_pos),
                egui::Event::PointerButton {
                    pos: options_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        let menu_out = run_frame(&ctx, &mut state, Vec::new());
        let (auto_pos, _) = find_text(&menu_out, "Auto Accept").expect("Auto Accept row in menu");
        assert!(
            find_text(&menu_out, "Off").is_some(),
            "Auto Accept toggle row should show Off state text"
        );
        let _ = run_frame(
            &ctx,
            &mut state,
            vec![
                egui::Event::PointerMoved(auto_pos),
                egui::Event::PointerButton {
                    pos: auto_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        let _ = run_frame(
            &ctx,
            &mut state,
            vec![
                egui::Event::PointerMoved(auto_pos),
                egui::Event::PointerButton {
                    pos: auto_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        match cmd_rx.try_recv().expect("auto_accept RPC") {
            UiCommand::SetOption { key, value, .. } => {
                assert_eq!(key, "auto_accept");
                assert_eq!(value, json!(true));
            }
            other => panic!("expected SetOption for auto_accept, got {other:?}"),
        }
        let active_out = run_frame(&ctx, &mut state, Vec::new());
        assert!(
            find_text(&active_out, "Options · 1").is_some(),
            "Options pill should show active count 1 after enabling Auto Accept"
        );
        assert!(
            find_text(&active_out, "On").is_some(),
            "Auto Accept toggle row should show On state text while menu remains open"
        );
        let expected_success = state
            .palette
            .status_text(state.palette.status_success, state.palette.surface1);
        assert!(
            active_out.shapes.iter().any(|item| match &item.shape {
                egui::Shape::Text(t) => {
                    t.galley.text() == "Options · 1" && t.override_text_color == Some(expected_success)
                }
                _ => false,
            }),
            "active Options pill for Auto Accept should use Palette success text tint"
        );
    }

    #[test]
    fn antigravity_composer_renders_full_access_pill_and_all_five_menu_rows() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let snap: crate::protocol::AgentSnapshot = serde_json::from_value(json!({
            "id": "agent-agy",
            "provider": "antigravity",
            "cwd": "/repo",
            "status": "idle",
            "currentModeId": "full-access",
            "availableModes": [
                { "id": "default", "label": "Default", "description": "Ask before edits", "icon": "Shield", "permissionTier": "safe" },
                { "id": "accept-edits", "label": "Accept edits", "description": "Approve workspace edits", "icon": "ShieldPlus", "permissionTier": "moderate" },
                { "id": "auto", "label": "Auto", "description": "Can write outside workspace", "icon": "ShieldAlert", "permissionTier": "dangerous", "isUnattended": false },
                { "id": "plan", "label": "Plan", "description": "Plan before acting", "icon": "ShieldEllipsis", "permissionTier": "safe" },
                { "id": "full-access", "label": "Full access", "description": "Approve tool requests without asking", "icon": "ShieldOff", "permissionTier": "dangerous", "colorTier": "dangerous", "isUnattended": true }
            ]
        }))
        .unwrap();
        let pill = permission_mode_pill(
            &state.palette,
            snap.available_modes.as_deref().unwrap(),
            snap.current_mode_id.as_deref(),
        );
        assert_eq!(pill.icon, Icon::KeyRound);
        assert_eq!(
            pill.tint,
            Some(state.palette.status_text(state.palette.status_danger, state.palette.surface1))
        );
        assert!(pill.tooltip.contains("Approve tool requests without asking"));

        state.agents.insert(
            "agent-agy".into(),
            crate::state::AgentEntry::from_snapshot(snap, None),
        );
        state.selected_agent_id = Some("agent-agy".into());

        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 500.0));
        let run_frame = |ctx: &egui::Context, state: &mut AppState, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                egui::Panel::bottom("test_agy_composer").show(ui, |ui| {
                    show_composer(ui, state);
                });
            });
            out.textures_delta.clear();
            out
        };
        let _ = run_frame(&ctx, &mut state, Vec::new());
        let settled = run_frame(&ctx, &mut state, Vec::new());
        let pill_pos = settled
            .shapes
            .iter()
            .find_map(|item| match &item.shape {
                egui::Shape::Text(text) if text.galley.text() == "Full access" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("Full access mode pill should render");

        let _ = run_frame(
            &ctx,
            &mut state,
            vec![
                egui::Event::PointerMoved(pill_pos),
                egui::Event::PointerButton {
                    pos: pill_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        let _ = run_frame(
            &ctx,
            &mut state,
            vec![
                egui::Event::PointerMoved(pill_pos),
                egui::Event::PointerButton {
                    pos: pill_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        let menu_out = run_frame(&ctx, &mut state, Vec::new());
        let texts: Vec<_> = menu_out
            .shapes
            .iter()
            .filter_map(|item| match &item.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        for expected in ["Default", "Accept edits", "Auto", "Plan", "Full access"] {
            assert!(
                texts.iter().any(|t| t == expected),
                "missing mode row {expected:?} in Antigravity menu: {texts:?}"
            );
        }
    }

    #[test]
    fn option_toggle_pill_reports_checkbox_widget_info_and_exact_height() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        let pill = Pill {
            icon: Icon::CircleCheck,
            brand: None,
            text: std::borrow::Cow::Borrowed("Auto Accept"),
            tooltip: "Auto Accept: On".into(),
            tint: Some(state.palette.status_text(state.palette.status_success, state.palette.surface1)),
            gauge: None,
        };
        let mut rect = egui::Rect::NOTHING;
        let mut widget_id = egui::Id::NULL;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 120.0))),
                ..Default::default()
            },
            |ui| {
                let resp = option_toggle_pill(ui, &state.palette, &pill, 160.0, true);
                rect = resp.rect;
                widget_id = resp.id;
            },
        );
        output.textures_delta.clear();
        assert!((rect.height() - ui_row(CONTROL_HEIGHT)).abs() < 0.5);
        let update = output
            .platform_output
            .accesskit_update
            .expect("accesskit update");
        let node = update
            .nodes
            .iter()
            .find_map(|(id, node)| (*id == widget_id.accesskit_id()).then_some(node))
            .expect("checkbox node");
        assert_eq!(node.role(), egui::Role::CheckBox);
        assert_eq!(node.label(), Some("Auto Accept: On"));
        assert_eq!(node.toggled(), Some(egui::accesskit::Toggled::True));
    }

    #[test]
    fn options_menu_pill_hides_when_empty_tracks_active_count_and_summarizes_all_controls() {
        let (_, state) = crate::ui::tests::test_ctx_and_state();
        let p = &state.palette;
        let empty = serde_json::Map::new();
        assert!(options_menu_pill(p, "pi", "pi-1", &[], &empty).is_none());

        let unknown_only = vec![AgentOptionControl::Unknown];
        assert!(options_menu_pill(p, "pi", "pi-1", &unknown_only, &empty).is_none());

        let empty_select: AgentOptionControl = serde_json::from_value(json!({
            "type": "select",
            "key": "empty",
            "label": "Empty",
            "choices": []
        }))
        .unwrap();
        assert!(options_menu_pill(p, "pi", "pi-1", &[empty_select], &empty).is_none());

        let claude_controls: Vec<AgentOptionControl> = serde_json::from_value(json!([
            { "type": "toggle", "key": "fast_mode", "label": "Fast", "icon": "zap" },
            { "type": "toggle", "key": "ultracode", "label": "Ultracode", "icon": "Workflow" }
        ]))
        .unwrap();

        let off_pill = options_menu_pill(p, "claude", "claude-opus-5-5", &claude_controls, &empty).unwrap();
        assert_eq!(off_pill.icon, Icon::SlidersHorizontal);
        assert_eq!(off_pill.text.as_ref(), "Options");
        assert!(off_pill.tint.is_none());
        assert_eq!(off_pill.tooltip, "Options\nFast: Off\nUltracode: Off");

        let one_on = json!({ "ultracode": true }).as_object().unwrap().clone();
        let one_pill = options_menu_pill(p, "claude", "claude-opus-5-5", &claude_controls, &one_on).unwrap();
        assert_eq!(one_pill.text.as_ref(), "Options · 1");
        assert_eq!(one_pill.tint, Some(p.status_text(p.accent_bright, p.surface1)));
        assert_eq!(one_pill.tooltip, "Options · 1 active\nFast: Off\nUltracode: On");

        let fast_only = json!({ "fast_mode": true }).as_object().unwrap().clone();
        let fast_pill = options_menu_pill(p, "claude", "claude-opus-5-5", &claude_controls, &fast_only).unwrap();
        assert_eq!(fast_pill.text.as_ref(), "Options · 1");
        assert_eq!(fast_pill.tint, Some(p.status_text(p.status_warning, p.surface1)));
        assert!(fast_pill.tooltip.contains("Fast: On · 2× · credits only"), "tooltip: {}", fast_pill.tooltip);

        let both_on = json!({ "fast_mode": true, "ultracode": true }).as_object().unwrap().clone();
        let both_pill = options_menu_pill(p, "claude", "claude-opus-5-5", &claude_controls, &both_on).unwrap();
        assert_eq!(both_pill.text.as_ref(), "Options · 2");
        assert_eq!(both_pill.tint, Some(p.accent_text()));
        assert!(both_pill.tooltip.contains("Options · 2 active"));
        assert!(both_pill.tooltip.contains("Ultracode: On"));
    }

    #[test]
    fn options_menu_toggle_row_and_narrow_pill_expose_accesskit_and_avoid_overlap() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        let controls: Vec<AgentOptionControl> = serde_json::from_value(json!([
            {
                "type": "toggle",
                "key": "ultracode",
                "label": "Ultracode",
                "description": "Plan workflows for substantive tasks",
                "icon": "Workflow"
            }
        ]))
        .unwrap();
        let opts = json!({ "ultracode": true }).as_object().unwrap().clone();
        let pill = options_menu_pill(&state.palette, "claude", "claude-opus-5-5", &controls, &opts).unwrap();

        // Toggle row reports Role::CheckBox with description and Toggled::True.
        let mut row_id = egui::Id::NULL;
        let mut row_out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 200.0))),
                ..Default::default()
            },
            |ui| {
                ui.set_width(300.0);
                let resp = option_menu_toggle_row(ui, &state.palette, "claude", "claude-opus-5-5", &controls[0], true);
                row_id = resp.id;
            },
        );
        row_out.textures_delta.clear();
        let update = row_out.platform_output.accesskit_update.expect("accesskit update");
        let node = update
            .nodes
            .iter()
            .find_map(|(id, n)| (*id == row_id.accesskit_id()).then_some(n))
            .expect("toggle row checkbox node");
        assert_eq!(node.role(), egui::Role::CheckBox);
        assert_eq!(node.toggled(), Some(egui::accesskit::Toggled::True));
        assert!(
            node.label().is_some_and(|l| l.contains("Ultracode: On") && l.contains("Plan workflows")),
            "label: {:?}",
            node.label()
        );

        // Narrow composer renders icon-only Options pill with summary tooltip as accessible label and no overlap.
        let mut snap: crate::protocol::AgentSnapshot = serde_json::from_value(json!({
            "id": "agent-narrow",
            "provider": "claude",
            "cwd": "/repo",
            "model": "claude-opus-5-5",
            "status": "idle",
            "controls": [
                { "type": "toggle", "key": "fast_mode", "label": "Fast", "icon": "zap" },
                { "type": "toggle", "key": "ultracode", "label": "Ultracode", "icon": "Workflow" }
            ],
            "options": { "fast_mode": false, "ultracode": true }
        }))
        .unwrap();
        snap.normalize_option_controls();
        state.agents.insert(
            "agent-narrow".into(),
            crate::state::AgentEntry::from_snapshot(snap, None),
        );
        state.selected_agent_id = Some("agent-narrow".into());
        let narrow = Rect::from_min_size(Pos2::ZERO, Vec2::new(340.0, 400.0));
        let mut narrow_out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(narrow),
                ..Default::default()
            },
            |ui| {
                egui::Panel::bottom("test_narrow_composer").show(ui, |ui| {
                    show_composer(ui, &mut state);
                });
            },
        );
        narrow_out.textures_delta.clear();
        let narrow_update = narrow_out.platform_output.accesskit_update.expect("narrow accesskit");
        let combo = narrow_update
            .nodes
            .iter()
            .find_map(|(_, n)| {
                (n.role() == egui::Role::ComboBox
                    && n.label().is_some_and(|l| l.contains("Options · 1 active")))
                .then_some(n)
            })
            .expect("narrow Options ComboBox should expose full summary in accessible label");
        assert!(
            combo.label().is_some_and(|l| l.contains("Ultracode: On") && l.contains("Fast: Off")),
            "combo label: {:?}",
            combo.label()
        );
        let bounds = combo.bounds().expect("bounds");
        assert!(
            bounds.x1 <= 340.0 + 0.5,
            "narrow Options pill must stay within viewport: {bounds:?}"
        );
        drop(pill);
    }

    #[test]
    fn composer_hides_options_pill_when_provider_has_no_extra_options() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let snap: crate::protocol::AgentSnapshot = serde_json::from_value(json!({
            "id": "agent-plain",
            "provider": "pi",
            "cwd": "/repo",
            "status": "idle",
            "controls": [],
            "options": {}
        }))
        .unwrap();
        state.agents.insert(
            "agent-plain".into(),
            crate::state::AgentEntry::from_snapshot(snap, None),
        );
        state.selected_agent_id = Some("agent-plain".into());
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 400.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                egui::Panel::bottom("test_plain_composer").show(ui, |ui| {
                    show_composer(ui, &mut state);
                });
            },
        );
        out.textures_delta.clear();
        assert!(
            out.shapes.iter().all(|item| match &item.shape {
                egui::Shape::Text(t) => !t.galley.text().starts_with("Options"),
                _ => true,
            }),
            "Options pill must stay hidden when provider has no extra controls"
        );
    }

    #[test]
    fn option_controls_render_cleanly_in_every_theme() {
        let (ctx, _) = crate::ui::tests::test_ctx_and_state();
        let control: AgentOptionControl = serde_json::from_value(json!({
            "type": "toggle",
            "key": "ultracode",
            "label": "Ultracode",
            "description": "Plan workflows for substantive tasks",
            "icon": "Workflow"
        }))
        .unwrap();
        let opts = json!({ "ultracode": true }).as_object().unwrap().clone();
        for kind in crate::theme::ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            let pill = option_control_pill(&p, "claude", "claude-opus-5-5", &control, &opts).unwrap();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 200.0))),
                    ..Default::default()
                },
                |ui| {
                    ui.set_width(300.0);
                    option_toggle_pill(ui, &p, &pill, 160.0, true);
                    option_menu_toggle_row(ui, &p, "claude", "claude-opus-5-5", &control, true);
                },
            );
            out.textures_delta.clear();
            assert!(
                out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Ultracode")),
                "missing Ultracode text in theme {kind:?}"
            );
        }
    }
}
