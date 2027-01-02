//! YOLO mode control room: live status, pending queue, and auto-approval audit feed.

use crate::display::relative_time;
use crate::icons::Icon;
use crate::protocol::{AgentPermissionRequest, PermissionAnswer, ToolCallDetail};
use crate::session::{recall, remember};
use crate::state::{AppState, YoloAuditEntry};
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::plugins::{PAGE_WIDTH, list_card, section_title};
use crate::ui::question::{asked, title as request_title};
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, TextButton, Tone, cached_no_wrap_galley, card, confirm_removal,
    hairline, lines_tooltip, muted, neutral_fill, notice, page, page_header, paint_focus_ring,
    paint_hover, paint_icon, paint_truncated_text, pulse_phase, row_galley_top, segmented_control,
    text_tooltip, tooltip, truncated_galley, until_next_second,
};
use egui::emath::GuiRounding as _;
use egui::{
    Align, Color32, CornerRadius, Layout, Margin, Pos2, Rect, RichText, Role, Sense, Stroke,
    StrokeKind, Ui, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;
use serde::{Deserialize, Serialize};

/// Space between a card's edge and the icons and text of its rows.
const ROW_PAD: f32 = 16.0;
const ROW_ICON: f32 = 26.0;

fn radius_for(p: &Palette, modern: u8) -> CornerRadius {
    if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(modern.min(4))
    } else {
        CornerRadius::same(modern)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum AuditFilter {
    #[default]
    All,
    Tool,
    Plan,
    Other,
}

impl AuditFilter {
    const CHOICES: [(Self, &'static str); 4] = [
        (Self::All, "All"),
        (Self::Tool, "Tools"),
        (Self::Plan, "Plans"),
        (Self::Other, "Other"),
    ];

    fn matches(self, kind: &str) -> bool {
        match self {
            Self::All => true,
            Self::Tool => kind == "tool",
            Self::Plan => kind == "plan",
            Self::Other => kind != "tool" && kind != "plan",
        }
    }

    const fn empty_noun(self) -> &'static str {
        match self {
            Self::All => "auto-approvals",
            Self::Tool => "tool auto-approvals",
            Self::Plan => "plan auto-approvals",
            Self::Other => "other auto-approvals",
        }
    }
}

enum YoloPageAction {
    OpenAgent(String),
    RespondPermission {
        agent_id: String,
        request_id: String,
        answer: PermissionAnswer,
    },
    ClearLog,
    StopPlugin,
}

/// Time left until `until`, as `14:32` or `1:04:05`.
fn countdown(until: i64, now: i64) -> String {
    let left = (until - now).max(0);
    let (hours, minutes, seconds) = (left / 3600, left / 60 % 60, left % 60);
    match hours {
        0 => format!("{minutes:02}:{seconds:02}"),
        _ => format!("{hours}:{minutes:02}:{seconds:02}"),
    }
}

pub fn show_yolo_screen(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    let enabled = state.yolo_mode;
    let now_secs = if state.frame_now_secs > 0 {
        state.frame_now_secs
    } else {
        jiff::Timestamp::now().as_second()
    };
    let mut filter: AuditFilter = recall("yolo/audit_filter").unwrap_or_default();
    let mut action: Option<YoloPageAction> = None;

    page(ui, "hexu_yolo_screen", PAGE_WIDTH, |ui| {
        let subtitle = "Choose whether agents ask before they run commands or change files.";
        page_header(ui, &p, "YOLO mode", subtitle, |_| {});
        if let Some(plugin) = state.yolo_plugin.as_ref().filter(|plugin| plugin.enabled) {
            let end = match plugin.expires_at {
                Some(at) => {
                    ui.ctx().request_repaint_after(until_next_second());
                    format!(" It stops in {}.", countdown(at / 1000, now_secs))
                }
                None => String::new(),
            };
            let text = format!(
                "The yolo plugin approves requests of every agent on this daemon, for all apps.{end}"
            );
            notice(ui, &p, Icon::Zap, Tone::Warning, &text);
            ui.add_space(8.0);
            if TextButton::new(ButtonKind::Danger, "Turn off in the plugin").show(ui, &p).clicked() {
                action = Some(YoloPageAction::StopPlugin);
            }
            ui.add_space(16.0);
        }
        show_hero_card(ui, state, &p, enabled, now_secs);

        // Waiting approvals and questions across all agents.
        let waiting = collect_waiting_requests(state);
        if !waiting.is_empty() {
            ui.add_space(20.0);
            show_waiting_section(ui, &p, &waiting, &mut action);
        }

        // Live auto-approval audit feed (or policy summary while empty).
        ui.add_space(20.0);
        show_audit_section(ui, state, &p, now_secs, &mut filter, &mut action);
    });

    remember("yolo/audit_filter", filter);

    match action {
        Some(YoloPageAction::OpenAgent(agent_id)) => {
            if state.agents.contains_key(&agent_id) {
                state.select_agent(agent_id);
            }
        }
        Some(YoloPageAction::RespondPermission {
            agent_id,
            request_id,
            answer,
        }) => {
            state.respond_permission(&agent_id, &request_id, answer);
        }
        Some(YoloPageAction::ClearLog) => {
            state.clear_yolo_audit_log();
        }
        Some(YoloPageAction::StopPlugin) => state.ask_yolo_plugin("yolo.disable"),
        None => {}
    }
}

fn show_hero_card(ui: &mut Ui, state: &mut AppState, p: &Palette, enabled: bool, now: i64) {
    let pulse = if enabled && crate::motion::effect(crate::motion::Effect::StatusMotion) {
        crate::render_cache::mark_dynamic_animation();
        Some(pulse_phase(ui.input(|i| i.time)))
    } else {
        None
    };
    let (icon, tone, title, detail, kind, action_label) = if enabled {
        (
            Icon::Zap,
            Tone::Warning,
            "Auto-approval is on",
            "Agents can run commands and change files without asking for permission.",
            ButtonKind::Danger,
            "Turn off auto-approval",
        )
    } else {
        (
            Icon::ShieldCheck,
            Tone::Neutral,
            "Manual approval",
            "You decide whether to allow each agent permission request.",
            ButtonKind::Secondary,
            "Enable YOLO mode",
        )
    };
    let tint = tone.color(p);
    let border = match pulse {
        Some(phase) => p.dot_warning.gamma_multiply(0.32 + 0.36 * phase),
        None if enabled => p.dot_warning,
        None => p.border,
    };

    let auto_approved = state.yolo_total_approved;
    let waiting_approvals = state.pending_approvable_permission_count();
    let waiting_questions = state.pending_question_count();
    let running_agents = state
        .agents
        .values()
        .filter(|a| a.snapshot.is_running())
        .count();

    let card_fill = if p.win2k || p.nextstep {
        Color32::TRANSPARENT
    } else if p.glass.is_some() {
        Color32::from_rgba_unmultiplied(p.surface1.r(), p.surface1.g(), p.surface1.b(), 212)
    } else {
        p.surface1
    };
    let card_radius = radius_for(p, 8);
    let shown = egui::Frame::new()
        .fill(card_fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(card_radius)
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                let (mark, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
                let center = mark.center();
                if let Some(phase) = pulse {
                    ui.painter().circle_stroke(
                        center,
                        21.0 + 3.0 * phase,
                        Stroke::new(1.5, p.dot_warning.gamma_multiply(0.45 * (1.0 - phase * 0.65))),
                    );
                    ui.painter().circle_filled(
                        center,
                        21.0,
                        p.dot_warning.gamma_multiply(0.12 + 0.14 * phase),
                    );
                    let dim = p.status_warning.gamma_multiply(0.65);
                    let bright = if p.dark {
                        p.dot_warning.lerp_to_gamma(p.foreground, 0.25)
                    } else {
                        p.dot_warning
                    };
                    paint_icon(ui, icon, center, 21.0, dim.lerp_to_gamma(bright, phase));
                } else {
                    let icon_fill = tint.gamma_multiply(0.14);
                    ui.painter().circle_filled(center, 21.0, icon_fill);
                    let icon_tint = p.status_text(tint, p.surface1.blend(icon_fill));
                    paint_icon(ui, icon, center, 21.0, icon_tint);
                }

                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add(
                        egui::Label::new(
                            RichText::new(title)
                                .font(ui_font(Weight::SemiBold, 19.0))
                                .color(p.foreground),
                        )
                        .wrap(),
                    );
                    ui.add(egui::Label::new(muted(p, detail)).wrap());
                });
            });

            ui.add_space(14.0);
            let mut button = TextButton::new(kind, action_label);
            if !enabled {
                button = button.icon(Icon::Zap);
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                if button.show(ui, p).clicked() {
                    state.request_toggle_yolo_mode();
                }
                if !enabled {
                    return;
                }
                let ctrl_h = ui_row(CONTROL_HEIGHT);
                let Some(until) = state.yolo_until else {
                    ui.allocate_ui_with_layout(
                        Vec2::new(0.0, ctrl_h),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.add(egui::Label::new(muted(p, "Stays on until you turn it off")).wrap());
                        },
                    );
                    return;
                };
                if TextButton::new(ButtonKind::Secondary, "Add 15 min").show(ui, p).clicked() {
                    state.extend_yolo_mode(15);
                }
                let keep_resp = TextButton::new(ButtonKind::Secondary, "Keep on").show(ui, p);
                if tooltip(
                    keep_resp,
                    p,
                    "Remove the timer so auto-approval stays on until you turn it off",
                    None,
                )
                .clicked()
                {
                    state.yolo_until = None;
                }
                ui.allocate_ui_with_layout(
                    Vec2::new(0.0, ctrl_h),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(muted(p, format!("Turns off in {}", countdown(until, now))))
                                .wrap(),
                        );
                    },
                );
            });
            if enabled && state.yolo_until.is_some() {
                ui.ctx().request_repaint_after(until_next_second());
            }

            ui.add_space(16.0);
            hairline(ui, p);
            ui.add_space(12.0);

            let warn_stat = p.status_text(Tone::Warning.color(p), p.surface1);
            let accent_stat = p.status_text(Tone::Accent.color(p), p.surface1);
            let stats = [
                (
                    "Auto-approved",
                    auto_approved,
                    if auto_approved > 0 { warn_stat } else { p.foreground },
                ),
                (
                    "Waiting approvals",
                    waiting_approvals,
                    if waiting_approvals > 0 { warn_stat } else { p.foreground },
                ),
                (
                    "Waiting questions",
                    waiting_questions,
                    if waiting_questions > 0 { accent_stat } else { p.foreground },
                ),
                ("Running agents", running_agents, p.foreground),
            ];
            let avail = ui.available_width();
            let cols = if avail >= ui_row(480.0) {
                4.0
            } else if avail >= ui_row(240.0) {
                2.0
            } else {
                1.0
            };
            let col_w = ((avail - 12.0 * (cols - 1.0)) / cols).floor().min(avail).max(1.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(12.0, 8.0);
                for (label, value, color) in stats {
                    ui.allocate_ui_with_layout(
                        Vec2::new(col_w, ui_row(40.0)),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_min_width(col_w);
                            ui.set_max_width(col_w);
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.label(
                                RichText::new(value.to_string())
                                    .font(ui_font(Weight::SemiBold, 18.0))
                                    .color(color),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(label)
                                        .font(ui_font(Weight::Regular, 11.5))
                                        .color(p.foreground_muted),
                                )
                                .truncate(),
                            );
                        },
                    );
                }
            });
        });
    if let Some(g) = p.glass {
        super::glass::paint_glass_overlay_chrome(
            ui.painter(),
            shown.response.rect,
            f32::from(card_radius.nw),
            g,
            0.78,
        );
    }
}

struct WaitingRequest {
    agent_id: String,
    agent_title: String,
    provider: String,
    request: AgentPermissionRequest,
}

fn collect_waiting_requests(state: &AppState) -> Vec<WaitingRequest> {
    let mut out = Vec::new();
    for id in &state.sorted_agent_ids {
        let Some(entry) = state.agents.get(id) else {
            continue;
        };
        let Some(perms) = entry.snapshot.pending_permissions.as_deref() else {
            continue;
        };
        for req in perms {
            out.push(WaitingRequest {
                agent_id: id.clone(),
                agent_title: entry.snapshot.display_title().to_owned(),
                provider: entry.snapshot.provider.clone(),
                request: req.clone(),
            });
        }
    }
    // Include any agents not yet in `sorted_agent_ids` (e.g. direct test fixtures).
    if out.is_empty() {
        let mut keys: Vec<&String> = state.agents.keys().collect();
        keys.sort();
        for id in keys {
            let entry = &state.agents[id];
            if let Some(perms) = entry.snapshot.pending_permissions.as_deref() {
                for req in perms {
                    out.push(WaitingRequest {
                        agent_id: id.clone(),
                        agent_title: entry.snapshot.display_title().to_owned(),
                        provider: entry.snapshot.provider.clone(),
                        request: req.clone(),
                    });
                }
            }
        }
    }
    out
}

fn show_waiting_section(
    ui: &mut Ui,
    p: &Palette,
    waiting: &[WaitingRequest],
    action: &mut Option<YoloPageAction>,
) {
    section_title(ui, p, "Waiting right now", Some(waiting.len()));

    list_card(ui, p, |ui| {
        let wide = ui.available_width() >= ui_row(440.0);
        let row_h = if wide {
            ui_row(34.0) + 20.0
        } else {
            ui_row(34.0) + ui_row(CONTROL_HEIGHT) + 28.0
        };
        let top_y = ui.cursor().top();
        let view = ui.clip_rect();
        let count = waiting.len();
        let first = ((view.top() - top_y) / row_h).floor().max(0.0) as usize;
        let last = (((view.bottom() - top_y) / row_h).ceil().max(0.0) as usize).min(count);
        let skipped_top = first.min(count);
        if skipped_top > 0 {
            ui.add_space(skipped_top as f32 * row_h);
        }
        for (offset, item) in waiting[first.min(last)..last].iter().enumerate() {
            let idx = first + offset;
            show_waiting_row(ui, p, item, idx > 0, wide, row_h, action);
        }
        let rendered_end = last.max(skipped_top);
        if rendered_end < count {
            ui.add_space((count - rendered_end) as f32 * row_h);
        }
    });
}

fn show_waiting_row(
    ui: &mut Ui,
    p: &Palette,
    item: &WaitingRequest,
    draw_top_rule: bool,
    wide: bool,
    row_h: f32,
    action: &mut Option<YoloPageAction>,
) {
    let is_question = item.request.kind == "question";
    let approve_answer = item.request.auto_approve_answer();
    let title = if is_question {
        asked(&item.request)
    } else {
        request_title(&item.request)
    };
    let subtitle = if is_question {
        format!("Question · {}", item.agent_title)
    } else {
        let detail = item
            .request
            .detail
            .as_ref()
            .and_then(ToolCallDetail::primary_summary)
            .or(item.request.description.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != title);
        match detail {
            Some(detail) => format!("{detail} · {}", item.agent_title),
            None => item.agent_title.clone(),
        }
    };

    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::hover());
    if draw_top_rule {
        ui.painter()
            .hline(row_rect.x_range(), row_rect.top(), Stroke::new(1.0, p.border));
    }
    let inner = row_rect.shrink2(Vec2::new(ROW_PAD, 10.0));
    let mut row_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::top_down(Align::Min)),
    );
    row_ui.spacing_mut().item_spacing = Vec2::new(10.0, 8.0);
    let hit_radius = radius_for(p, 6);
    let icon_radius = radius_for(p, 6);

    let allow_label = item.request.allow_label();
    let buttons_w = if is_question || approve_answer.is_none() {
        let label = if is_question { "Answer" } else { "Open" };
        TextButton::new(ButtonKind::Secondary, label).width(&row_ui)
    } else {
        TextButton::new(ButtonKind::Danger, "Deny").width(&row_ui)
            + TextButton::new(ButtonKind::Primary, allow_label).width(&row_ui)
            + 6.0
    };

    // Laid out right-to-left so the primary action sits rightmost, matching card & dialog bars.
    let render_buttons = |ui: &mut Ui, action: &mut Option<YoloPageAction>| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if is_question || approve_answer.is_none() {
            let label = if is_question { "Answer" } else { "Open" };
            if TextButton::new(ButtonKind::Secondary, label).show(ui, p).clicked() {
                *action = Some(YoloPageAction::OpenAgent(item.agent_id.clone()));
            }
        } else if let Some(allow_answer) = approve_answer.clone() {
            if TextButton::new(ButtonKind::Primary, allow_label).show(ui, p).clicked() {
                *action = Some(YoloPageAction::RespondPermission {
                    agent_id: item.agent_id.clone(),
                    request_id: item.request.id.clone(),
                    answer: allow_answer,
                });
            }
            if TextButton::new(ButtonKind::Danger, "Deny").show(ui, p).clicked() {
                *action = Some(YoloPageAction::RespondPermission {
                    agent_id: item.agent_id.clone(),
                    request_id: item.request.id.clone(),
                    answer: PermissionAnswer::Deny {
                        action_id: None,
                        message: None,
                    },
                });
            }
        }
    };

    row_ui.horizontal(|ui| {
        ui.set_min_height(ui_row(34.0));
        ui.spacing_mut().item_spacing.x = 10.0;
        let (icon_box, _) = ui.allocate_exact_size(Vec2::splat(ROW_ICON), Sense::hover());
        let (icon, raw_tint) = if is_question {
            (Icon::MessageCircleQuestionMark, p.accent_bright)
        } else {
            (Icon::for_provider(&item.provider), p.status_warning)
        };
        let icon_fill = raw_tint.gamma_multiply(0.14);
        ui.painter().rect_filled(icon_box, icon_radius, icon_fill);
        let icon_tint = p.status_text(raw_tint, p.surface1.blend(icon_fill));
        paint_icon(ui, icon, icon_box.center(), 14.0, icon_tint);

        let text_w = if wide {
            (ui.available_width() - buttons_w - 10.0).max(0.0)
        } else {
            ui.available_width().max(0.0)
        };
        let (text_rect, resp) =
            ui.allocate_exact_size(Vec2::new(text_w, ui_row(34.0)), Sense::click());
        crate::render_cache::record_widget(&resp);
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        resp.widget_info(|| {
            WidgetInfo::labeled(Role::Button, true, format!("Open {title}. {subtitle}"))
        });
        let hit_rect = text_rect.expand2(Vec2::new(4.0, 2.0));
        let hot = resp.hovered() || resp.has_focus();
        paint_hover(ui, p, resp.id, hit_rect, hit_radius, hot);
        paint_focus_ring(ui, p, hit_rect, &resp);
        let cy = text_rect.center().y;
        let title_galley = truncated_galley(
            ui.painter(),
            &title,
            ui_font(Weight::Medium, 13.0),
            Color32::PLACEHOLDER,
            text_w,
        );
        let sub_galley = truncated_galley(
            ui.painter(),
            &subtitle,
            ui_font(Weight::Regular, 12.0),
            Color32::PLACEHOLDER,
            text_w,
        );
        let elided = title_galley.elided || sub_galley.elided || text_w <= 8.0;
        if text_w > 8.0 {
            let title_y = row_galley_top(ui.painter(), cy - ui_row(8.5), &title_galley);
            let sub_y = row_galley_top(ui.painter(), cy + ui_row(8.5), &sub_galley);
            ui.painter()
                .galley(Pos2::new(text_rect.left(), title_y), title_galley, p.foreground);
            ui.painter()
                .galley(Pos2::new(text_rect.left(), sub_y), sub_galley, p.foreground_muted);
        }
        if resp.clicked() {
            *action = Some(YoloPageAction::OpenAgent(item.agent_id.clone()));
        }
        if elided {
            text_tooltip(resp, p, &format!("{title}\n{subtitle}"), ui_font(Weight::Regular, 12.0));
        }

        if wide {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                render_buttons(ui, action);
            });
        }
    });

    if !wide {
        row_ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            render_buttons(ui, action);
        });
    }
}

fn show_audit_section(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    now_secs: i64,
    filter: &mut AuditFilter,
    action: &mut Option<YoloPageAction>,
) {
    let confirm_id = ui.make_persistent_id("yolo_confirm_clear_log");
    let total = state.yolo_audit_log.len();
    if total == 0 {
        ui.ctx().data_mut(|d| d.remove::<bool>(confirm_id));
        show_policy_card(ui, p);
        return;
    }

    let mut confirming = ui.ctx().data(|d| d.get_temp::<bool>(confirm_id)).unwrap_or(false);
    let filtered: Vec<&YoloAuditEntry> = state
        .yolo_audit_log
        .iter()
        .filter(|entry| filter.matches(&entry.kind))
        .collect();

    let single_line = ui.available_width() >= ui_row(if confirming { 580.0 } else { 520.0 });
    ui.horizontal(|ui| {
        ui.set_min_height(ui_row(CONTROL_HEIGHT));
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            RichText::new("Recent auto-approvals")
                .font(ui_font(Weight::SemiBold, 13.0))
                .color(p.foreground),
        );
        let count_label = if *filter == AuditFilter::All {
            filtered.len().to_string()
        } else {
            format!("{} of {total}", filtered.len())
        };
        ui.label(muted(p, count_label));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if confirming {
                if let Some(confirmed) = confirm_removal(ui, p, "Clear") {
                    confirming = false;
                    if confirmed {
                        *action = Some(YoloPageAction::ClearLog);
                    }
                }
            } else {
                let clear_resp = TextButton::new(ButtonKind::Ghost, "Clear").show(ui, p);
                if tooltip(clear_resp, p, "Clear auto-approval history", None).clicked() {
                    confirming = true;
                }
            }
            if single_line
                && let Some(picked) = segmented_control(ui, p, &AuditFilter::CHOICES, *filter)
            {
                *filter = picked;
            }
        });
    });
    if !single_line {
        ui.add_space(6.0);
        if let Some(picked) = segmented_control(ui, p, &AuditFilter::CHOICES, *filter) {
            *filter = picked;
        }
    }
    if confirming {
        ui.ctx().data_mut(|d| d.insert_temp(confirm_id, true));
    } else {
        ui.ctx().data_mut(|d| d.remove::<bool>(confirm_id));
    }
    ui.add_space(6.0);

    if filtered.is_empty() {
        list_card(ui, p, |ui| {
            egui::Frame::new()
                .inner_margin(Margin::symmetric(16, 18))
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(muted(
                            p,
                            format!("No {} recorded yet.", filter.empty_noun()),
                        ))
                        .wrap(),
                    );
                });
        });
        return;
    }

    list_card(ui, p, |ui| {
        let top_y = ui.cursor().top();
        let view = ui.clip_rect();
        let end = filtered.len() - 1;
        let classic = p.win2k || p.macos9 || p.nextstep;
        let end_radius = if classic { 0 } else if p.winxp { 3 } else { 7 };
        let mut y = top_y;
        let mut skipped_top = 0.0_f32;
        let mut skipped_bot = 0.0_f32;
        let mut rendered_any = false;
        for (i, entry) in filtered.iter().enumerate() {
            let row_h = ui_row(if entry.detail.is_empty() { 38.0 } else { 52.0 });
            if y + row_h < view.top() {
                skipped_top += row_h;
            } else if y > view.bottom() {
                skipped_bot += row_h;
            } else {
                if !rendered_any && skipped_top > 0.0 {
                    ui.add_space(skipped_top);
                }
                rendered_any = true;
                let corners = (
                    if i == 0 { end_radius } else { 0 },
                    if i == end { end_radius } else { 0 },
                );
                let can_open = state.agents.contains_key(&entry.agent_id);
                show_audit_row(ui, p, entry, now_secs, can_open, corners, i > 0, action);
            }
            y += row_h;
        }
        if !rendered_any && skipped_top > 0.0 {
            ui.add_space(skipped_top);
        }
        if skipped_bot > 0.0 {
            ui.add_space(skipped_bot);
        }
    });
}

#[expect(clippy::too_many_arguments, reason = "one call site")]
fn show_audit_row(
    ui: &mut Ui,
    p: &Palette,
    entry: &YoloAuditEntry,
    now_secs: i64,
    can_open: bool,
    (top, bottom): (u8, u8),
    draw_top_rule: bool,
    action: &mut Option<YoloPageAction>,
) {
    let has_detail = !entry.detail.is_empty();
    let row_h = ui_row(if has_detail { 52.0 } else { 38.0 });
    let (rect, mut resp) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), row_h),
        if can_open { Sense::click() } else { Sense::hover() },
    );
    if draw_top_rule {
        ui.painter()
            .hline(rect.x_range(), rect.top(), Stroke::new(1.0, p.border));
    }
    if can_open {
        crate::render_cache::record_widget(&resp);
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        let name = format!("Open {}. {}, {}", entry.agent_title, entry.title, entry.action_label);
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
    } else {
        let name = format!("{}, {}, {}", entry.agent_title, entry.title, entry.action_label);
        resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &name));
    }
    let hovered = can_open && (resp.hovered() || resp.has_focus());
    let radius = CornerRadius { nw: top, ne: top, sw: bottom, se: bottom };
    paint_hover(ui, p, resp.id, rect, radius, hovered);
    if can_open {
        paint_focus_ring(ui, p, rect, &resp);
    }

    let badge_radius = radius_for(p, 5);
    let icon_radius = radius_for(p, 6);

    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.left() + ROW_PAD + ROW_ICON * 0.5, rect.center().y),
        Vec2::splat(ROW_ICON),
    );
    let icon_fill = p.dot_warning.gamma_multiply(0.14);
    ui.painter().rect_filled(icon_rect, icon_radius, icon_fill);
    let icon_tint = p.status_text(p.status_warning, p.surface1.blend(icon_fill));
    paint_icon(
        ui,
        Icon::for_provider(&entry.provider),
        icon_rect.center(),
        14.0,
        icon_tint,
    );

    let ago = relative_time(entry.timestamp_secs, now_secs);
    let time_galley = cached_no_wrap_galley(
        ui.painter(),
        &ago,
        ui_font(Weight::Regular, 11.5),
        Color32::PLACEHOLDER,
    );
    let badge_fill = Tone::Warning.badge_fill(p);
    let badge_fg = p.status_text(Tone::Warning.color(p), p.surface1.blend(badge_fill));
    let action_galley = cached_no_wrap_galley(
        ui.painter(),
        &entry.action_label,
        ui_font(Weight::Medium, 11.0),
        Color32::PLACEHOLDER,
    );
    let pill_w = (action_galley.size().x + 12.0).ceil();
    let pill_h = ui_row(18.0);
    let right_x = rect.right() - ROW_PAD;
    let text_left = icon_rect.right() + 10.0;
    let top_y = if has_detail {
        rect.center().y - ui_row(9.5)
    } else {
        rect.center().y
    };

    // Right: timestamp + action badge on top line (action badge hides on ultra-narrow rows).
    let time_left = right_x - time_galley.size().x;
    let mut top_right = right_x;
    if time_left >= text_left + ui_row(48.0) {
        ui.painter().galley(
            Pos2::new(time_left, row_galley_top(ui.painter(), top_y, &time_galley)),
            time_galley,
            p.foreground_extra_muted,
        );
        top_right = time_left - 8.0;
    }
    let paint_pill_rect = |rect: Rect, fill: Color32| {
        if p.win2k || p.high_contrast {
            ui.painter()
                .rect(rect, badge_radius, fill, Stroke::new(1.0, p.border), StrokeKind::Inside);
        } else {
            ui.painter().rect_filled(rect, badge_radius, fill);
        }
    };
    let show_action_pill = top_right - text_left >= pill_w + ui_row(56.0);
    let pill_top = (top_y - pill_h * 0.5).round_to_pixels(ui.pixels_per_point());
    if show_action_pill {
        let pill_rect = Rect::from_min_size(
            Pos2::new(top_right - pill_w, pill_top),
            Vec2::new(pill_w, pill_h),
        );
        paint_pill_rect(pill_rect, badge_fill);
        let text_x = pill_rect.center().x - action_galley.size().x * 0.5;
        let text_y = row_galley_top(ui.painter(), pill_rect.center().y, &action_galley);
        ui.painter().galley(Pos2::new(text_x, text_y), action_galley, badge_fg);
        top_right = pill_rect.left() - 10.0;
    } else {
        top_right = (top_right - 2.0).max(text_left);
    }

    // Left: title + kind pill on top line, monospace detail + agent title on second line.
    let kind_label = match entry.kind.as_str() {
        "tool" => "Tool",
        "plan" => "Plan",
        "mode" => "Mode",
        _ => "Approval",
    };
    let kind_galley = cached_no_wrap_galley(
        ui.painter(),
        kind_label,
        ui_font(Weight::Medium, 10.5),
        Color32::PLACEHOLDER,
    );
    let kind_w = (kind_galley.size().x + 10.0).ceil();
    let avail_for_title = (top_right - text_left).max(0.0);
    let show_kind = avail_for_title >= kind_w + ui_row(48.0);
    let max_title_w = if show_kind {
        (avail_for_title - kind_w - 8.0).max(0.0)
    } else {
        avail_for_title
    };
    let title_galley = truncated_galley(
        ui.painter(),
        &entry.title,
        ui_font(Weight::Medium, 13.0),
        Color32::PLACEHOLDER,
        max_title_w,
    );
    let title_elided = title_galley.elided || max_title_w <= 8.0;
    let title_w = if max_title_w > 8.0 && !entry.title.is_empty() {
        let w = title_galley.size().x;
        let y = row_galley_top(ui.painter(), top_y, &title_galley);
        ui.painter().galley(Pos2::new(text_left, y), title_galley, p.foreground);
        w
    } else {
        0.0
    };
    let mut top_cursor = text_left + title_w + 8.0;
    let kind_rect = Rect::from_min_size(Pos2::new(top_cursor, pill_top), Vec2::new(kind_w, pill_h));
    if show_kind && kind_rect.right() <= top_right {
        paint_pill_rect(kind_rect, neutral_fill(p));
        let text_x = kind_rect.center().x - kind_galley.size().x * 0.5;
        let text_y = row_galley_top(ui.painter(), kind_rect.center().y, &kind_galley);
        ui.painter()
            .galley(Pos2::new(text_x, text_y), kind_galley, p.foreground_muted);
        top_cursor = kind_rect.right() + 8.0;
    }
    if !has_detail && !entry.agent_title.is_empty() {
        let agent_room = (top_right - top_cursor).max(0.0);
        if agent_room >= ui_row(72.0) {
            paint_truncated_text(
                ui.painter(),
                top_cursor,
                top_y,
                agent_room,
                &entry.agent_title,
                ui_font(Weight::Regular, 12.0),
                p.foreground_muted,
            );
        }
    }

    if has_detail {
        let bot_y = rect.center().y + ui_row(10.0);
        let bot_room = (right_x - text_left).max(0.0);
        let detail_w = if !entry.agent_title.is_empty() && bot_room >= ui_row(160.0) {
            let agent_font = ui_font(Weight::Regular, 11.5);
            let max_agent_w = (bot_room * 0.4).max(0.0).min(180.0);
            let agent_galley = truncated_galley(
                ui.painter(),
                &entry.agent_title,
                agent_font,
                Color32::PLACEHOLDER,
                max_agent_w,
            );
            let agent_w = agent_galley.size().x;
            let agent_left = right_x - agent_w;
            let agent_top = row_galley_top(ui.painter(), bot_y, &agent_galley);
            ui.painter()
                .galley(Pos2::new(agent_left, agent_top), agent_galley, p.foreground_muted);
            (agent_left - 12.0 - text_left).max(0.0)
        } else {
            bot_room
        };
        paint_truncated_text(
            ui.painter(),
            text_left,
            bot_y,
            detail_w,
            &entry.detail,
            ui_mono(11.5),
            p.foreground_muted,
        );
    }

    if can_open && resp.clicked() {
        *action = Some(YoloPageAction::OpenAgent(entry.agent_id.clone()));
    }
    crate::render_cache::record_tooltip_rect(rect);
    if has_detail {
        let header = if entry.agent_title.is_empty() {
            format!("{} ({})", entry.title, entry.action_label)
        } else {
            format!("{} · {} ({})", entry.agent_title, entry.title, entry.action_label)
        };
        lines_tooltip(resp, p, &[(header, false), (entry.detail.clone(), true)]);
    } else if !entry.agent_title.is_empty() {
        tooltip(
            resp,
            p,
            &format!("{} · {} ({})", entry.agent_title, entry.title, entry.action_label),
            None,
        );
    } else if title_elided {
        tooltip(
            resp,
            p,
            &format!("{} ({})", entry.title, entry.action_label),
            None,
        );
    }
}

fn show_policy_card(ui: &mut Ui, p: &Palette) {
    section_title(ui, p, "What YOLO covers", None);

    let approved = [
        "Shell commands and file edits",
        "Tool calls and MCP actions",
        "Proposed plans and mode changes",
    ];
    let guarded = [
        "Questions from agents",
        "Requests that can only be denied",
        "Everything after you switch hosts",
    ];

    card(ui, p, |ui| {
        let beside = ui.available_width() >= ui_row(520.0);
        let width = if beside {
            ((ui.available_width() - 24.0) * 0.5).floor().max(0.0)
        } else {
            ui.available_width().max(0.0)
        };
        let columns = |ui: &mut Ui| {
            ui.spacing_mut().item_spacing = Vec2::new(24.0, 16.0);
            let tint = p.status_text(p.status_warning, p.surface1);
            policy_column(ui, p, width, "Approved for you", Icon::Zap, tint, &approved);
            let tint = p.foreground_muted;
            policy_column(ui, p, width, "Still up to you", Icon::ShieldCheck, tint, &guarded);
        };
        if beside {
            ui.horizontal_top(columns);
        } else {
            ui.vertical(columns);
        }
    });
}

fn policy_column(
    ui: &mut Ui,
    p: &Palette,
    width: f32,
    heading: &str,
    icon: Icon,
    tint: Color32,
    items: &[&str],
) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, 0.0),
        Layout::top_down(Align::Min),
        |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.add(
                egui::Label::new(
                    RichText::new(heading)
                        .font(ui_font(Weight::SemiBold, 13.0))
                        .color(p.foreground),
                )
                .wrap(),
            );
            for line in items {
                let (row, resp) =
                    ui.allocate_exact_size(Vec2::new(width, ui_row(20.0)), Sense::hover());
                let cy = row.center().y;
                paint_icon(ui, icon, Pos2::new(row.left() + 7.0, cy), 14.0, tint);
                let room = (width - 22.0).max(0.0);
                let galley = truncated_galley(
                    ui.painter(),
                    line,
                    ui_font(Weight::Regular, 12.5),
                    Color32::PLACEHOLDER,
                    room,
                );
                let elided = galley.elided || room <= 8.0;
                if room > 8.0 {
                    let top = row_galley_top(ui.painter(), cy, &galley);
                    ui.painter()
                        .galley(Pos2::new(row.left() + 22.0, top), galley, p.foreground_muted);
                }
                if elided {
                    tooltip(resp, p, line, None);
                }
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{DaemonClientHandle, DaemonEvent, UiCommand};
    use crate::config::AppConfig;
    use crate::protocol::{AgentPermissionRequest, AgentSnapshot};
    use crate::state::{AgentEntry, OnAgents};
    use crate::theme::ThemeKind;
    use serde_json::json;

    #[test]
    fn audit_log_records_auto_approvals_and_clears_on_host_switch() {
        let ctx = egui::Context::default();
        let (cmd_tx, _sent) = tokio::sync::mpsc::unbounded_channel::<UiCommand>();
        let (events, event_rx) = crossbeam_channel::unbounded();
        let mut state = AppState::new(
            "ws://host-a/ws".into(),
            None,
            ThemeKind::PaseoDark,
            fastframe_text::detect(),
            Some(DaemonClientHandle { cmd_tx, event_rx }),
            AppConfig::default(),
        );
        state.on_agents = OnAgents::Nothing;
        state.agents.insert(
            "a1".into(),
            AgentEntry::from_snapshot(
                AgentSnapshot {
                    id: "a1".into(),
                    provider: "claude".into(),
                    title: Some("Fix build".into()),
                    ..Default::default()
                },
                None,
            ),
        );
        state.enable_yolo_mode();

        let req: AgentPermissionRequest = serde_json::from_value(json!({
            "id": "p1",
            "kind": "tool",
            "name": "Bash",
            "title": "Run shell command",
            "detail": { "type": "shell", "command": "cargo test" },
            "actions": [
                { "id": "deny", "label": "Deny", "behavior": "deny", "variant": "danger" },
                { "id": "allow_once", "label": "Allow once", "behavior": "allow", "variant": "primary" }
            ]
        }))
        .unwrap();
        events
            .send(DaemonEvent::PermissionRequested {
                agent_id: "a1".into(),
                request: req,
            })
            .unwrap();
        state.drain_daemon_events(&ctx);

        assert_eq!(state.yolo_total_approved, 1);
        assert_eq!(state.yolo_audit_log.len(), 1);
        let entry = &state.yolo_audit_log[0];
        assert_eq!(entry.agent_id, "a1");
        assert_eq!(entry.agent_title, "Fix build");
        assert_eq!(entry.kind, "tool");
        assert_eq!(entry.title, "Run shell command");
        assert_eq!(entry.detail, "cargo test");
        assert_eq!(entry.action_label, "Allow once");

        state.clear_host_state();
        assert_eq!(state.yolo_total_approved, 0);
        assert!(state.yolo_audit_log.is_empty());
    }

    #[test]
    fn yolo_control_room_renders_empty_waiting_and_audit_states() {
        let ctx = egui::Context::default();
        let fonts = fastframe_fonts::FontSetup::default().primary(fastframe_fonts::Primary::Inter);
        ctx.set_fonts(fonts.definitions());
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            ThemeKind::PaseoDark,
            fastframe_text::detect(),
            None,
            AppConfig::default(),
        );
        let req: AgentPermissionRequest = serde_json::from_value(json!({
            "id": "p1",
            "kind": "tool",
            "name": "Bash",
            "detail": { "type": "shell", "command": "git status" }
        }))
        .unwrap();
        let q: AgentPermissionRequest = serde_json::from_value(json!({
            "id": "q1",
            "kind": "question",
            "input": { "questions": [{ "question": "Deploy now?", "header": "Deploy", "options": [] }] }
        }))
        .unwrap();
        state.agents.insert(
            "a1".into(),
            AgentEntry::from_snapshot(
                AgentSnapshot {
                    id: "a1".into(),
                    provider: "claude".into(),
                    title: Some("Release agent".into()),
                    pending_permissions: Some(vec![req, q]),
                    ..Default::default()
                },
                None,
            ),
        );
        state.rebuild_sorted_agents();

        let render = |state: &mut AppState| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 720.0))),
                time: Some(2.0),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| show_yolo_screen(ui, state));
            });
            out.textures_delta.clear();
        };

        // OFF state with waiting approval + question + empty audit log (policy card).
        render(&mut state);
        assert_eq!(state.pending_approvable_permission_count(), 1);
        assert_eq!(state.pending_question_count(), 1);

        // Turn YOLO on -> approves p1, logs it in audit feed, leaves q1 waiting.
        state.enable_yolo_mode();
        assert_eq!(state.yolo_total_approved, 1);
        assert_eq!(state.yolo_audit_log.len(), 1);
        render(&mut state);
    }

    fn connected() -> (AppState, tokio::sync::mpsc::UnboundedReceiver<UiCommand>, crossbeam_channel::Sender<DaemonEvent>) {
        let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
        let (events, event_rx) = crossbeam_channel::unbounded();
        let mut state = crate::ui::tests::test_ctx_and_state().1;
        state.on_agents = OnAgents::Nothing;
        state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
        state.connection = crate::state::ConnectionState::Connected(Default::default());
        (state, sent, events)
    }

    fn ask_for_bash(id: &str) -> DaemonEvent {
        let request = json!({ "id": id, "kind": "tool", "name": "Bash" });
        DaemonEvent::PermissionRequested { agent_id: "agent-0".into(), request: serde_json::from_value(request).unwrap() }
    }

    #[test]
    fn a_request_after_the_time_is_over_waits_for_the_user() {
        let ctx = egui::Context::default();
        let (mut state, _sent, events) = connected();
        state.enable_yolo_mode_for(Some(15));
        events.send(ask_for_bash("p1")).unwrap();
        state.drain_daemon_events(&ctx);
        assert_eq!(state.yolo_total_approved, 1);

        // The time ends before a frame could notice.
        state.yolo_until = Some(jiff::Timestamp::now().as_second());
        events.send(ask_for_bash("p2")).unwrap();
        state.drain_daemon_events(&ctx);
        assert!(!state.yolo_mode && state.yolo_until.is_none());
        assert_eq!(state.yolo_total_approved, 1);
        assert_eq!(state.pending_approvable_permission_count(), 1);
    }

    #[test]
    fn more_time_ends_at_a_day_and_always_has_no_end() {
        let (mut state, _sent, _events) = connected();
        state.enable_yolo_mode_for(None);
        state.extend_yolo_mode(15);
        assert_eq!(state.yolo_until, None);
        state.expire_yolo_mode(i64::MAX);
        assert!(state.yolo_mode);

        state.enable_yolo_mode_for(Some(15));
        let before = state.yolo_until.unwrap();
        state.extend_yolo_mode(15);
        assert_eq!(state.yolo_until, Some(before + 900));
        state.extend_yolo_mode(100_000);
        assert!(state.yolo_until.unwrap() <= jiff::Timestamp::now().as_second() + 86_400);
        state.disable_yolo_mode();
        assert_eq!(state.yolo_until, None);
    }

    #[test]
    fn the_command_asks_first_and_turns_off_at_once() {
        let (mut state, _sent, _events) = connected();
        let run = |state: &mut AppState, text: &str| {
            state.composer_text = text.into();
            state.send_composer_message();
            state.composer_text.clone()
        };
        assert_eq!(run(&mut state, "/yolo"), "");
        assert!(state.yolo_confirm_open && !state.yolo_mode);
        state.enable_yolo_mode();
        assert_eq!(run(&mut state, "/yolo off"), "");
        assert!(!state.yolo_mode);
        assert_eq!(run(&mut state, "/yolo of"), "/yolo of", "a typo keeps the text");
        run(&mut state, "/yolo log");
        assert_eq!(state.active_view, crate::state::ActiveView::Yolo);
    }

    #[test]
    fn countdowns_have_hours_only_when_needed() {
        assert_eq!([countdown(872, 0), countdown(3_845, 0), countdown(0, 9)], ["14:32", "1:04:05", "00:00"]);
    }

    #[test]
    fn an_armed_plugin_is_shown_and_can_be_turned_off_here() {
        let ctx = egui::Context::default();
        let (mut state, mut sent, events) = connected();
        let plugin = json!({ "id": "paseo-yolo", "name": "YOLO", "path": "/p", "enabled": true, "status": "running" });
        state.plugins = vec![serde_json::from_value(plugin).unwrap()];
        let answer = |method: &str, enabled: bool| DaemonEvent::PluginRpcResponse {
            plugin_id: "paseo-yolo".into(),
            method: method.into(),
            refresh_usage: false,
            output: json!({ "enabled": enabled, "armedAt": 1, "expiresAt": null, "approvedCount": 0 }),
        };
        let texts = |state: &mut AppState| {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 720.0)));
            let mut out = ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| show_yolo_screen(ui, state));
            out.textures_delta.clear();
            let has = out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains("yolo plugin")));
            out.drop_without_applying_deltas();
            has
        };
        assert!(!texts(&mut state));
        events.send(answer("yolo.status", true)).unwrap();
        state.drain_daemon_events(&ctx);
        assert!(texts(&mut state));
        while sent.try_recv().is_ok() {}
        state.ask_yolo_plugin("yolo.disable");
        assert!(matches!(sent.try_recv(), Ok(UiCommand::PluginRpc { method, .. }) if method == "yolo.disable"));
        events.send(answer("yolo.disable", false)).unwrap();
        state.drain_daemon_events(&ctx);
        assert!(!texts(&mut state));
    }

    #[test]
    fn clearing_audit_log_requires_confirmation_and_long_lists_scale_with_visible_rows() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        for i in 0..300 {
            state.yolo_audit_log.push_back(YoloAuditEntry {
                timestamp_secs: 1_000 + i,
                agent_id: "agent-0".into(),
                agent_title: "Builder".into(),
                provider: "claude".into(),
                kind: "tool".into(),
                title: format!("Audit item {i:03}"),
                detail: format!("cargo check --item {i}"),
                action_label: "Allow once".into(),
            });
        }

        let mut t = 1.0;
        let mut click_text = |state: &mut AppState, label: &str| -> bool {
            let mut run = |events: Vec<egui::Event>| {
                t += 1.0;
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 640.0))),
                    time: Some(t),
                    events,
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    egui::CentralPanel::default().show(ui, |ui| show_yolo_screen(ui, state));
                });
                out.textures_delta.clear();
                out.shapes.into_iter().find_map(|clipped| match clipped.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        Some(t.visual_bounding_rect().center())
                    }
                    _ => None,
                })
            };
            let Some(at) = run(Vec::new()) else {
                return false;
            };
            let btn = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            run(vec![egui::Event::PointerMoved(at)]);
            run(vec![btn(true)]);
            run(vec![btn(false)]);
            true
        };

        // Only visible audit rows should be painted out of 300 entries.
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 640.0))),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| show_yolo_screen(ui, &mut state));
            },
        );
        out.textures_delta.clear();
        let painted: usize = out
            .shapes
            .iter()
            .filter(|clipped| matches!(&clipped.shape, egui::Shape::Text(t) if t.galley.text().starts_with("Audit item ")))
            .count();
        assert!(painted > 0 && painted < 30, "painted {painted} of 300 audit rows");

        // First click on Clear opens confirmation without wiping the log; Keep cancels.
        assert!(click_text(&mut state, "Clear"));
        assert_eq!(state.yolo_audit_log.len(), 300);
        assert!(click_text(&mut state, "Keep"));
        assert_eq!(state.yolo_audit_log.len(), 300);

        // Confirming Clear empties the log.
        assert!(click_text(&mut state, "Clear"));
        assert_eq!(state.yolo_audit_log.len(), 300);
        assert!(click_text(&mut state, "Clear"));
        assert!(state.yolo_audit_log.is_empty());
    }

    #[test]
    fn waiting_row_places_allow_right_of_deny_and_narrow_widths_do_not_panic() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let req: AgentPermissionRequest = serde_json::from_value(json!({
            "id": "p1",
            "kind": "tool",
            "name": "Bash",
            "detail": { "type": "shell", "command": "cargo test --locked" }
        }))
        .unwrap();
        state.agents.insert(
            "a1".into(),
            AgentEntry::from_snapshot(
                AgentSnapshot {
                    id: "a1".into(),
                    provider: "claude".into(),
                    title: Some("Worker".into()),
                    pending_permissions: Some(vec![req]),
                    ..Default::default()
                },
                None,
            ),
        );
        state.rebuild_sorted_agents();
        state.yolo_audit_log.push_back(YoloAuditEntry {
            timestamp_secs: 1_000,
            agent_id: "a1".into(),
            agent_title: "Worker".into(),
            provider: "claude".into(),
            kind: "tool".into(),
            title: "Run shell command".into(),
            detail: "cargo test --locked".into(),
            action_label: "Allow for this session".into(),
        });

        // Wide layout: Allow (primary) sits to the right of Deny.
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| show_yolo_screen(ui, &mut state));
            },
        );
        let mut allow_x = None;
        let mut deny_x = None;
        for clipped in &out.shapes {
            if let egui::Shape::Text(t) = &clipped.shape {
                match t.galley.text() {
                    "Allow" | "Allow once" => allow_x = Some(t.visual_bounding_rect().center().x),
                    "Deny" => deny_x = Some(t.visual_bounding_rect().center().x),
                    _ => {}
                }
            }
        }
        out.textures_delta.clear();
        let (allow_x, deny_x) = (allow_x.expect("allow button"), deny_x.expect("deny button"));
        assert!(allow_x > deny_x, "Allow ({allow_x}) should be right of Deny ({deny_x})");

        // Narrow layout across modern and classic themes renders cleanly without overflow or panic.
        for kind in [ThemeKind::Light, ThemeKind::Windows2000, ThemeKind::WinXp] {
            state.palette = Palette::for_theme(kind);
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(240.0, 600.0))),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| show_yolo_screen(ui, &mut state));
                },
            );
            out.textures_delta.clear();
        }
    }

    #[test]
    fn single_line_audit_row_displays_agent_title_and_filtered_count() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.yolo_audit_log.push_back(YoloAuditEntry {
            timestamp_secs: 1_000,
            agent_id: "a1".into(),
            agent_title: "Release bot".into(),
            provider: "claude".into(),
            kind: "plan".into(),
            title: "Approve plan".into(),
            detail: String::new(),
            action_label: "Allow once".into(),
        });
        state.yolo_audit_log.push_back(YoloAuditEntry {
            timestamp_secs: 1_001,
            agent_id: "a2".into(),
            agent_title: "Build bot".into(),
            provider: "claude".into(),
            kind: "tool".into(),
            title: "Run tests".into(),
            detail: "cargo test".into(),
            action_label: "Allow once".into(),
        });
        remember("yolo/audit_filter", AuditFilter::Plan);
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| show_yolo_screen(ui, &mut state));
            },
        );
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        out.textures_delta.clear();
        remember("yolo/audit_filter", AuditFilter::All);
        assert!(texts.iter().any(|t| t == "1 of 2"), "texts={texts:?}");
        assert!(texts.iter().any(|t| t == "Release bot"), "texts={texts:?}");
        assert!(!texts.iter().any(|t| t == "Build bot"), "texts={texts:?}");
    }
}
