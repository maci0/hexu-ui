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
    CONTROL_HEIGHT, ButtonKind, TextButton, Tone, card, hairline, hover_fill, muted, page, page_header,
    notice, paint_icon, paint_truncated_text, pulse_phase, segmented_control,
};
use egui::{
    Align, Color32, CornerRadius, Layout, Margin, Pos2, Rect, RichText, Role, Sense, Stroke, Ui, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;
use serde::{Deserialize, Serialize};

/// Space between a card's edge and the icons and text of its rows.
const ROW_PAD: f32 = 16.0;
const ROW_ICON: f32 = 26.0;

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
                Some(at) => format!(" It stops in {}.", countdown(at / 1000, now_secs)),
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

    egui::Frame::new()
        .fill(p.surface1)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(8))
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
                        p.dot_warning.lerp_to_gamma(Color32::WHITE, 0.25)
                    } else {
                        p.dot_warning
                    };
                    paint_icon(ui, icon, center, 21.0, dim.lerp_to_gamma(bright, phase));
                } else {
                    ui.painter()
                        .circle_filled(center, 21.0, tint.gamma_multiply(0.14));
                    paint_icon(ui, icon, center, 21.0, tint);
                }

                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(
                        RichText::new(title)
                            .font(ui_font(Weight::SemiBold, 19.0))
                            .color(p.foreground),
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
                ui.spacing_mut().item_spacing.x = 8.0;
                if button.show(ui, p).clicked() {
                    state.request_toggle_yolo_mode();
                }
                if !enabled {
                    return;
                }
                let Some(until) = state.yolo_until else {
                    ui.label(muted(p, "Stays on until you turn it off"));
                    return;
                };
                if TextButton::new(ButtonKind::Secondary, "Add 15 min").show(ui, p).clicked() {
                    state.extend_yolo_mode(15);
                }
                if TextButton::new(ButtonKind::Secondary, "Keep on").show(ui, p).clicked() {
                    state.yolo_until = None;
                }
                ui.label(muted(p, format!("Turns off in {}", countdown(until, now))));
            });
            if enabled && state.yolo_until.is_some() {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
            }

            ui.add_space(16.0);
            hairline(ui, p);
            ui.add_space(12.0);

            let stats = [
                (
                    "Auto-approved",
                    auto_approved,
                    if auto_approved > 0 {
                        Tone::Warning.color(p)
                    } else {
                        p.foreground
                    },
                ),
                (
                    "Waiting approvals",
                    waiting_approvals,
                    if waiting_approvals > 0 {
                        Tone::Warning.color(p)
                    } else {
                        p.foreground
                    },
                ),
                (
                    "Waiting questions",
                    waiting_questions,
                    if waiting_questions > 0 {
                        Tone::Accent.color(p)
                    } else {
                        p.foreground
                    },
                ),
                ("Running agents", running_agents, p.foreground),
            ];
            let col_w = ((ui.available_width() - 36.0) / 4.0).floor().max(110.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(12.0, 8.0);
                for (label, value, color) in stats {
                    ui.allocate_ui_with_layout(
                        Vec2::new(col_w, ui_row(38.0)),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_min_width(col_w);
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.label(
                                RichText::new(value.to_string())
                                    .font(ui_font(Weight::SemiBold, 18.0))
                                    .color(color),
                            );
                            ui.label(
                                RichText::new(label)
                                    .font(ui_font(Weight::Regular, 11.5))
                                    .color(p.foreground_muted),
                            );
                        },
                    );
                }
            });
        });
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
        for (i, item) in waiting.iter().enumerate() {
            if i > 0 {
                hairline(ui, p);
            }
            show_waiting_row(ui, p, item, action);
        }
    });
}

fn show_waiting_row(
    ui: &mut Ui,
    p: &Palette,
    item: &WaitingRequest,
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

    egui::Frame::new()
        .inner_margin(Margin::symmetric(ROW_PAD as i8, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.set_min_height(ui_row(34.0));
                ui.spacing_mut().item_spacing.x = 10.0;
                let (icon_box, _) = ui.allocate_exact_size(Vec2::splat(ROW_ICON), Sense::hover());
                let (icon, tint) = if is_question {
                    (Icon::MessageCircleQuestionMark, p.accent_bright)
                } else {
                    (Icon::for_provider(&item.provider), p.status_warning)
                };
                ui.painter().rect_filled(
                    icon_box,
                    CornerRadius::same(6),
                    tint.gamma_multiply(0.14),
                );
                paint_icon(ui, icon, icon_box.center(), 14.0, tint);

                let buttons_w = if is_question || approve_answer.is_none() {
                    84.0
                } else {
                    148.0
                };
                let text_w = (ui.available_width() - buttons_w - 8.0).max(80.0);
                let (text_rect, resp) =
                    ui.allocate_exact_size(Vec2::new(text_w, ui_row(34.0)), Sense::click());
                resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("Open {title}. {subtitle}")));
                if resp.hovered() || resp.has_focus() {
                    ui.painter()
                        .rect_filled(text_rect.expand2(Vec2::new(4.0, 2.0)), CornerRadius::same(6), hover_fill(p));
                }
                let cy = text_rect.center().y;
                paint_truncated_text(
                    ui.painter(),
                    text_rect.left(),
                    cy - ui_row(8.5),
                    text_w,
                    &title,
                    ui_font(Weight::Medium, 13.0),
                    p.foreground,
                );
                paint_truncated_text(
                    ui.painter(),
                    text_rect.left(),
                    cy + ui_row(8.5),
                    text_w,
                    &subtitle,
                    ui_font(Weight::Regular, 12.0),
                    p.foreground_muted,
                );
                if resp.clicked() {
                    *action = Some(YoloPageAction::OpenAgent(item.agent_id.clone()));
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if is_question || approve_answer.is_none() {
                        let label = if is_question { "Answer" } else { "Open" };
                        if TextButton::new(ButtonKind::Secondary, label).show(ui, p).clicked() {
                            *action = Some(YoloPageAction::OpenAgent(item.agent_id.clone()));
                        }
                    } else if let Some(allow_answer) = approve_answer {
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
                        if TextButton::new(ButtonKind::Primary, item.request.allow_label()).show(ui, p).clicked() {
                            *action = Some(YoloPageAction::RespondPermission {
                                agent_id: item.agent_id.clone(),
                                request_id: item.request.id.clone(),
                                answer: allow_answer,
                            });
                        }
                    }
                });
            });
        });
}

fn show_audit_section(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    now_secs: i64,
    filter: &mut AuditFilter,
    action: &mut Option<YoloPageAction>,
) {
    let total = state.yolo_audit_log.len();
    if total == 0 {
        show_policy_card(ui, p);
        return;
    }

    let filtered: Vec<&YoloAuditEntry> = state
        .yolo_audit_log
        .iter()
        .filter(|entry| filter.matches(&entry.kind))
        .collect();

    ui.horizontal(|ui| {
        ui.set_min_height(ui_row(CONTROL_HEIGHT));
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            RichText::new("Recent auto-approvals")
                .font(ui_font(Weight::SemiBold, 13.0))
                .color(p.foreground),
        );
        ui.label(muted(p, filtered.len().to_string()));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if TextButton::new(ButtonKind::Ghost, "Clear").show(ui, p).clicked() {
                *action = Some(YoloPageAction::ClearLog);
            }
            if let Some(picked) = segmented_control(ui, p, &AuditFilter::CHOICES, *filter) {
                *filter = picked;
            }
        });
    });
    ui.add_space(6.0);

    if filtered.is_empty() {
        list_card(ui, p, |ui| {
            egui::Frame::new()
                .inner_margin(Margin::symmetric(16, 18))
                .show(ui, |ui| {
                    ui.label(muted(p, format!("No {} recorded yet.", filter.empty_noun())));
                });
        });
        return;
    }

    list_card(ui, p, |ui| {
        for (i, entry) in filtered.iter().enumerate() {
            if i > 0 {
                hairline(ui, p);
            }
            let can_open = state.agents.contains_key(&entry.agent_id);
            show_audit_row(ui, p, entry, now_secs, can_open, action);
        }
    });
}

fn show_audit_row(
    ui: &mut Ui,
    p: &Palette,
    entry: &YoloAuditEntry,
    now_secs: i64,
    can_open: bool,
    action: &mut Option<YoloPageAction>,
) {
    let has_detail = !entry.detail.is_empty();
    let row_h = ui_row(if has_detail { 52.0 } else { 38.0 });
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), row_h),
        if can_open { Sense::click() } else { Sense::hover() },
    );
    if can_open {
        let name = format!("Open {}. {}, {}", entry.agent_title, entry.title, entry.action_label);
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
    }
    if can_open && (resp.hovered() || resp.has_focus()) {
        ui.painter()
            .rect_filled(rect, CornerRadius::ZERO, hover_fill(p));
    }

    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.left() + ROW_PAD + ROW_ICON * 0.5, rect.center().y),
        Vec2::splat(ROW_ICON),
    );
    ui.painter().rect_filled(
        icon_rect,
        CornerRadius::same(6),
        p.dot_warning.gamma_multiply(0.14),
    );
    paint_icon(
        ui,
        Icon::for_provider(&entry.provider),
        icon_rect.center(),
        14.0,
        p.status_warning,
    );

    let ago = relative_time(entry.timestamp_secs, now_secs);
    let time_galley = ui.painter().layout_no_wrap(
        ago,
        ui_font(Weight::Regular, 11.5),
        p.foreground_extra_muted,
    );
    let action_galley = ui.painter().layout_no_wrap(
        entry.action_label.clone(),
        ui_font(Weight::Medium, 11.0),
        Tone::Warning.color(p),
    );
    let pill_w = (action_galley.size().x + 12.0).ceil();
    let pill_h = ui_row(18.0);
    let right_x = rect.right() - ROW_PAD;
    let top_y = if has_detail {
        rect.center().y - ui_row(9.5)
    } else {
        rect.center().y
    };

    // Right: timestamp + action badge on top line.
    let time_left = right_x - time_galley.size().x;
    ui.painter().galley(
        Pos2::new(time_left, top_y - time_galley.size().y * 0.5),
        time_galley,
        p.foreground_extra_muted,
    );
    let pill_rect = Rect::from_min_size(
        Pos2::new(time_left - 8.0 - pill_w, top_y - pill_h * 0.5),
        Vec2::new(pill_w, pill_h),
    );
    ui.painter().rect_filled(
        pill_rect,
        CornerRadius::same(5),
        Tone::Warning.fill(p).gamma_multiply(0.14),
    );
    ui.painter().galley(
        pill_rect.center() - action_galley.size() * 0.5,
        action_galley,
        Tone::Warning.color(p),
    );

    // Left: title + kind pill on top line, monospace detail + agent title on second line.
    let text_left = icon_rect.right() + 10.0;
    let kind_label = match entry.kind.as_str() {
        "tool" => "Tool",
        "plan" => "Plan",
        "mode" => "Mode",
        _ => "Approval",
    };
    let kind_galley = ui.painter().layout_no_wrap(
        kind_label.to_owned(),
        ui_font(Weight::Medium, 10.5),
        p.foreground_muted,
    );
    let kind_w = (kind_galley.size().x + 10.0).ceil();
    let max_title_w = (pill_rect.left() - 10.0 - text_left - kind_w - 8.0).max(40.0);
    let title_w = paint_truncated_text(
        ui.painter(),
        text_left,
        top_y,
        max_title_w,
        &entry.title,
        ui_font(Weight::Medium, 13.0),
        p.foreground,
    );
    let kind_rect = Rect::from_min_size(
        Pos2::new(text_left + title_w + 8.0, top_y - pill_h * 0.5),
        Vec2::new(kind_w, pill_h),
    );
    ui.painter().rect_filled(
        kind_rect,
        CornerRadius::same(5),
        p.foreground.gamma_multiply(if p.dark { 0.07 } else { 0.06 }),
    );
    ui.painter().galley(
        kind_rect.center() - kind_galley.size() * 0.5,
        kind_galley,
        p.foreground_muted,
    );

    if has_detail {
        let bot_y = rect.center().y + ui_row(10.0);
        let agent_galley = ui.painter().layout_no_wrap(
            entry.agent_title.clone(),
            ui_font(Weight::Regular, 11.5),
            p.foreground_muted,
        );
        let agent_w = agent_galley.size().x.min(180.0);
        let agent_left = right_x - agent_w;
        paint_truncated_text(
            ui.painter(),
            agent_left,
            bot_y,
            agent_w,
            &entry.agent_title,
            ui_font(Weight::Regular, 11.5),
            p.foreground_muted,
        );
        let detail_w = (agent_left - 12.0 - text_left).max(40.0);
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
            ((ui.available_width() - 24.0) * 0.5).floor()
        } else {
            ui.available_width()
        };
        let columns = |ui: &mut Ui| {
            ui.spacing_mut().item_spacing = Vec2::new(24.0, 16.0);
            let tint = p.status_warning;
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
            ui.label(
                RichText::new(heading)
                    .font(ui_font(Weight::SemiBold, 13.0))
                    .color(p.foreground),
            );
            for line in items {
                let (row, _) =
                    ui.allocate_exact_size(Vec2::new(width, ui_row(20.0)), Sense::hover());
                let cy = row.center().y;
                paint_icon(ui, icon, Pos2::new(row.left() + 7.0, cy), 13.0, tint);
                paint_truncated_text(
                    ui.painter(),
                    row.left() + 22.0,
                    cy,
                    width - 22.0,
                    line,
                    ui_font(Weight::Regular, 12.5),
                    p.foreground_muted,
                );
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
            ThemeKind::HexuDark,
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
            ThemeKind::HexuDark,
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
}
