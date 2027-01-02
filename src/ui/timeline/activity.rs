use super::{ICON_X, LABEL_X, RowContext, TimelineAction, themed_radius};
use crate::display::format_duration_secs;
use crate::icons::Icon;
use crate::pane;
use crate::protocol::TodoItem;
use crate::state::QUIET_WORKING_THRESHOLD_SECS;
use crate::theme::{Palette, icon_px, ui_font, ui_row};
use crate::ui::widgets::{
    ButtonKind, TextButton, cached_no_wrap_galley, confirm_removal, label_at, muted, paint_icon,
    paint_shimmer_text, paint_spinner, paint_truncated_text, row_galley_top, tooltip, wrapped_galley,
};
use egui::text::LayoutJob;
use egui::{Align, Layout, Margin, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use fastframe_fonts::Weight;

/// Formats the live elapsed badge for an in-progress shell tool call card.
pub(crate) fn format_running_tool_badge(elapsed_secs: Option<i64>) -> String {
    match elapsed_secs.filter(|&s| s > 0) {
        Some(secs) => format!("Running · {}", format_duration_secs(secs)),
        None => "Running".to_owned(),
    }
}

/// Running/unfinished/failed counts for a tool group (empty when all done).
pub(super) fn tool_counts(running: usize, failed: usize, unfinished: usize) -> String {
    let mut parts = Vec::new();
    if running > 0 {
        parts.push(format!("{running} running"));
    }
    if unfinished > 0 {
        parts.push(format!("{unfinished} unfinished"));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    parts.join(", ")
}

fn format_working_label(elapsed_secs: Option<i64>, quiet_secs: Option<i64>) -> (String, Option<String>) {
    let base = match elapsed_secs.filter(|&s| s > 0) {
        Some(secs) => format!("Working · {}", format_duration_secs(secs)),
        None => "Working".to_owned(),
    };
    let quiet = quiet_secs
        .filter(|&s| s >= QUIET_WORKING_THRESHOLD_SECS)
        .map(|s| format!("quiet {}", format_duration_secs(s)));
    (base, quiet)
}

pub(super) fn show_working(
    ui: &mut Ui,
    ctx: &RowContext<'_>,
    elapsed_secs: Option<i64>,
    quiet_secs: Option<i64>,
) {
    let p = ctx.p;
    if elapsed_secs.is_some() || quiet_secs.is_some() {
        pane::changes_every_second();
    }
    let (base_label, quiet_tag) = format_working_label(elapsed_secs, quiet_secs);
    let is_quiet = quiet_tag.is_some();
    let row_h = if is_quiet { ui_row(28.0) } else { ui_row(20.0) };
    let size = Vec2::new(ui.available_width(), row_h);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let cy = rect.center().y;
    let icon_pos = Pos2::new(rect.left() + ICON_X, cy);
    let warn_color = p.status_text(p.status_warning, p.surface0);
    if is_quiet {
        paint_icon(ui, Icon::TriangleAlert, icon_pos, 16.0, warn_color);
    } else {
        paint_spinner(ui.painter(), icon_pos, 5.5, p.dot_running, ctx.anim_time);
    }
    let at = Pos2::new(rect.left() + LABEL_X, cy);
    let font = ui_font(Weight::Regular, 13.0);
    let confirm_id = ui.scope_id().with(("quiet_stop_confirm", ctx.agent_id));
    if let Some(ref quiet_text) = quiet_tag {
        let mut asking_stop =
            ctx.can_stop && ui.data(|d| d.get_temp::<bool>(confirm_id)).unwrap_or(false);
        let btn_reserve = if !ctx.can_stop {
            0.0
        } else if asking_stop {
            TextButton::new(ButtonKind::Danger, "Stop").width(ui)
                + 6.0
                + TextButton::new(ButtonKind::Secondary, "Keep").width(ui)
        } else {
            TextButton::new(ButtonKind::Secondary, "Stop").width(ui)
        };
        let min_text_reserve = if asking_stop { 16.0 } else { 48.0 };
        let show_btn = ctx.can_stop && rect.width() >= LABEL_X + btn_reserve + min_text_reserve;
        if !show_btn && asking_stop {
            asking_stop = false;
            ui.data_mut(|d| d.remove_temp::<bool>(confirm_id));
        }
        let text_right = if show_btn {
            (rect.right() - btn_reserve - 8.0).max(at.x)
        } else {
            rect.right()
        };
        let quiet_font = ui_font(Weight::Medium, 13.0);
        let quiet_spaced = format!(" {quiet_text}");
        let quiet_full_w =
            cached_no_wrap_galley(ui.painter(), &quiet_spaced, quiet_font.clone(), warn_color)
                .size()
                .x;
        let total_room = (text_right - at.x).max(0.0);
        let base_text = format!("{base_label} ·");
        let base_full_w =
            cached_no_wrap_galley(ui.painter(), &base_text, font.clone(), p.foreground_muted)
                .size()
                .x;
        let (quiet_x, quiet_w) = if base_full_w + quiet_full_w <= total_room {
            let base_w = paint_truncated_text(
                ui.painter(),
                at.x,
                cy,
                total_room,
                &base_text,
                font,
                p.foreground_muted,
            );
            let qx = at.x + base_w;
            let qw = paint_truncated_text(
                ui.painter(),
                qx,
                cy,
                (text_right - qx).max(0.0),
                &quiet_spaced,
                quiet_font,
                warn_color,
            );
            (qx, qw)
        } else if quiet_full_w + 32.0 <= total_room {
            let base_room = (total_room - quiet_full_w).max(0.0);
            let base_w = paint_truncated_text(
                ui.painter(),
                at.x,
                cy,
                base_room,
                &base_text,
                font,
                p.foreground_muted,
            );
            let qx = at.x + base_w;
            let qw = paint_truncated_text(
                ui.painter(),
                qx,
                cy,
                (text_right - qx).max(0.0),
                &quiet_spaced,
                quiet_font,
                warn_color,
            );
            (qx, qw)
        } else {
            let qw = paint_truncated_text(
                ui.painter(),
                at.x,
                cy,
                total_room,
                quiet_text,
                quiet_font,
                warn_color,
            );
            (at.x, qw)
        };
        if show_btn {
            let btn_left = (quiet_x + quiet_w + 10.0).min(rect.right() - btn_reserve).max(at.x);
            let btn_area = Rect::from_min_max(
                Pos2::new(btn_left, rect.top()),
                Pos2::new(rect.right(), rect.bottom()),
            );
            let mut btn_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(btn_area)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            if asking_stop {
                if let Some(confirmed) = confirm_removal(&mut btn_ui, p, "Stop") {
                    asking_stop = false;
                    if confirmed {
                        *ctx.action.borrow_mut() = Some(TimelineAction::StopAgent);
                    }
                }
            } else if TextButton::new(ButtonKind::Secondary, "Stop").show(&mut btn_ui, p).clicked() {
                asking_stop = true;
            }
            ui.data_mut(|d| d.insert_temp(confirm_id, asking_stop));
        }
        if let Some(secs) = quiet_secs {
            let tip = format!(
                "No activity for {}. The agent may be waiting for a slow command, or it has stalled.",
                format_duration_secs(secs)
            );
            let tip_rect = Rect::from_min_max(rect.min, Pos2::new(text_right, rect.bottom()));
            let tip_resp = ui.interact(tip_rect, resp.id.with("quiet_tip"), Sense::hover());
            tooltip(tip_resp, p, &tip, None);
        }
    } else {
        if ui.data(|d| d.get_temp::<bool>(confirm_id)) == Some(true) {
            ui.data_mut(|d| d.remove_temp::<bool>(confirm_id));
        }
        let max_w = (rect.right() - at.x).max(0.0);
        let full_w =
            cached_no_wrap_galley(ui.painter(), &base_label, font.clone(), p.foreground)
                .size()
                .x;
        if full_w <= max_w {
            let (base, bright) = (p.foreground_extra_muted, p.foreground);
            paint_shimmer_text(ui.painter(), at, base_label, font, base, bright, ctx.anim_time);
        } else {
            paint_truncated_text(
                ui.painter(),
                at.x,
                cy,
                max_w,
                &base_label,
                font,
                p.foreground_muted,
            );
            tooltip(resp, p, &base_label, None);
        }
    }
}

pub(super) fn show_todo(ui: &mut Ui, items: &[TodoItem], ctx: &RowContext<'_>) {
    let p = ctx.p;
    egui::Frame::new()
        .fill(p.surface1)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(themed_radius(p, 8))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(
                    egui::RichText::new("Tasks")
                        .font(ui_font(Weight::Medium, 13.0))
                        .color(p.foreground),
                );
                let finished = items.iter().filter(|item| item.is_done()).count();
                ui.add(egui::Label::new(muted(p, format!("{finished} of {} done", items.len()))).truncate());
            });
            ui.add_space(4.0);
            show_todo_items(ui, p, items, 16.0);
        });
}

/// The items of an agent's task list, each behind a mark for its state, `mark` wide like the icons
/// of the rows around the list.
pub fn show_todo_items(ui: &mut Ui, p: &Palette, items: &[TodoItem], mark: f32) {
    let mark_px = icon_px(mark);
    let label_x = mark_px + 8.0;
    let bg = ui.stack().bg_color();
    let done_tint = p.status_text(p.status_success, bg);
    let active_tint = p.status_text(p.dot_running, bg);
    for item in items {
        let (icon, tint, color) = if item.is_done() {
            (Icon::CircleCheck, done_tint, p.foreground_muted)
        } else if item.is_active() {
            (Icon::CircleDot, active_tint, p.foreground)
        } else {
            (Icon::Circle, p.foreground_extra_muted, p.foreground)
        };
        let font = ui_font(Weight::Regular, 13.0);
        let width = ui.available_width();
        let galley = wrapped_galley(ui, &item.text, font, color, (width - label_x).max(1.0));
        let first_row = galley.rows.first().map_or(18.0, |row| row.size.y);
        let size = Vec2::new(width, galley.size().y + 6.0);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let at = rect.min + Vec2::new(0.0, 3.0);
        let icon_at = Pos2::new(at.x + mark_px * 0.5, at.y + first_row * 0.5);
        paint_icon(ui, icon, icon_at, mark, tint);
        label_at(ui, at + Vec2::new(label_x, 0.0), galley);
    }
}

/// A centred note between two rules.
pub(super) fn show_marker(ui: &mut Ui, p: &Palette, icon: Icon, text: &str) {
    let width = ui.available_width();
    let mut job = LayoutJob::simple_singleline(
        text.to_owned(),
        ui_font(Weight::Regular, 12.0),
        p.foreground_muted,
    );
    let icon_size = icon_px(14.0);
    let text_offset = icon_size + 6.0;
    let max_text_w = if width > 140.0 {
        (width - 80.0).max(1.0)
    } else {
        (width - text_offset - 4.0).max(1.0)
    };
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_text_w);
    let galley = ui.painter().layout_job(job);
    let elided = galley.elided;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, ui_row(24.0)), Sense::hover());
    let cy = rect.center().y;
    let label_w = text_offset + galley.size().x;
    let left = (rect.center().x - label_w * 0.5).max(rect.left()).round();
    let stroke = Stroke::new(1.0, p.border);
    let rule_y = cy.floor() + 0.5;
    if left - 12.0 > rect.left() {
        ui.painter()
            .hline(rect.left()..=left - 12.0, rule_y, stroke);
    }
    if left + label_w + 12.0 < rect.right() {
        ui.painter()
            .hline(left + label_w + 12.0..=rect.right(), rule_y, stroke);
    }
    paint_icon(
        ui,
        icon,
        Pos2::new(left + icon_size * 0.5, cy),
        14.0,
        p.foreground_muted,
    );
    let at = Pos2::new(left + text_offset, row_galley_top(ui.painter(), cy, &galley));
    ui.painter().galley(at, galley, p.foreground_muted);
    if elided {
        tooltip(resp, p, text, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_working_label_flags_quiet_working_agent_after_threshold() {
        assert_eq!(
            format_working_label(Some(120), Some(QUIET_WORKING_THRESHOLD_SECS - 1)),
            ("Working · 2m".to_owned(), None),
        );
        assert_eq!(
            format_working_label(Some(720), Some(QUIET_WORKING_THRESHOLD_SECS)),
            ("Working · 12m".to_owned(), Some("quiet 3m".to_owned())),
        );
        assert_eq!(
            format_working_label(None, Some(300)),
            ("Working".to_owned(), Some("quiet 5m".to_owned())),
        );
    }

    #[test]
    fn tool_counts_distinguishes_live_running_from_unfinished_stale_tools() {
        assert_eq!(tool_counts(0, 0, 0), "");
        assert_eq!(tool_counts(2, 0, 0), "2 running");
        assert_eq!(tool_counts(0, 0, 2), "2 unfinished");
        assert_eq!(tool_counts(0, 1, 2), "2 unfinished, 1 failed");
    }

    #[test]
    fn quiet_working_row_stays_within_narrow_width() {
        use super::super::scroll::Anchor;
        use super::super::TimelineOpts;
        use crate::config::{AgentStepsLevel, ChatDisplay, ContentWidthPreset};
        use std::cell::{Cell, RefCell};
        use std::collections::HashMap;

        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 80.0));
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let agents = HashMap::new();
        let remote_images = HashMap::new();
        let toggled = Cell::new(false);
        let wanted_top = Cell::new(None);
        let first = Cell::new(None);
        let action = RefCell::new(None);
        let reqs = RefCell::new(Vec::new());
        let exec_sel = Cell::new(None);
        let exec_jump = Cell::new(None);
        let opts = TimelineOpts {
            content_width: ContentWidthPreset::Default,
            user_bubble_percent: 75,
            content_font_size: 14.0,
            code_font_size: 12.0,
            auto_expand_reasoning: false,
            display: ChatDisplay::Full,
            message_gap: 12.0,
            tool_gap: 4.0,
            agent_steps: Some(AgentStepsLevel::Detailed),
            tool_icons: true,
            open_failed_calls: false,
            block_details_panel: false,
            rich_turn_footer: false,
            quote_actions: false,
        };
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let anchor = Anchor::of(ui, egui::Id::unique("quiet_narrow_anchor"));
                let rctx = RowContext {
                    p: &p,
                    message_slot: &[],
                    agent_id: "quiet-agent",
                    agents: &agents,
                    provider_subagents: &[],
                    cwd: None,
                    providers: &[],
                    provider: None,
                    model: None,
                    thinking: None,
                    usage: None,
                    session_metrics: &[],
                    anim_time: 0.0,
                    now_secs: 1_000,
                    opts,
                    live: true,
                    can_stop: true,
                    quiet_secs: Some(QUIET_WORKING_THRESHOLD_SECS + 120),
                    toggled: &toggled,
                    wanted: None,
                    wanted_top: &wanted_top,
                    first: &first,
                    anchor: &anchor,
                    action: &action,
                    turn_navigation: false,
                    fork_turn: false,
                    remote_images: &remote_images,
                    remote_image_requests: &reqs,
                    find_active: false,
                    find_key: 0,
                    execution_selection: &exec_sel,
                    execution_jump: &exec_jump,
                };
                show_working(ui, &rctx, Some(720), Some(QUIET_WORKING_THRESHOLD_SECS + 120));
            },
        );
        out.textures_delta.clear();
        let mut saw_stop = false;
        for clipped in &out.shapes {
            if let egui::Shape::Text(text) = &clipped.shape {
                if text.galley.text() == "Stop" {
                    saw_stop = true;
                }
                let right = text.pos.x + text.galley.size().x;
                assert!(
                    right <= screen.right() + 1.0,
                    "quiet working text {:?} overflowed narrow row: right={right} > {}",
                    text.galley.text(),
                    screen.right()
                );
            }
        }
        assert!(saw_stop, "Stop button should remain visible in narrow quiet row");
    }

    #[test]
    fn quiet_working_row_omits_stop_when_disabled_and_avoids_dangling_dot() {
        use super::super::scroll::Anchor;
        use super::super::TimelineOpts;
        use crate::config::{AgentStepsLevel, ChatDisplay, ContentWidthPreset};
        use std::cell::{Cell, RefCell};
        use std::collections::HashMap;

        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(150.0, 80.0));
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let agents = HashMap::new();
        let remote_images = HashMap::new();
        let toggled = Cell::new(false);
        let wanted_top = Cell::new(None);
        let first = Cell::new(None);
        let action = RefCell::new(None);
        let reqs = RefCell::new(Vec::new());
        let exec_sel = Cell::new(None);
        let exec_jump = Cell::new(None);
        let opts = TimelineOpts {
            content_width: ContentWidthPreset::Default,
            user_bubble_percent: 75,
            content_font_size: 14.0,
            code_font_size: 12.0,
            auto_expand_reasoning: false,
            display: ChatDisplay::Full,
            message_gap: 12.0,
            tool_gap: 4.0,
            agent_steps: Some(AgentStepsLevel::Detailed),
            tool_icons: true,
            open_failed_calls: false,
            block_details_panel: false,
            rich_turn_footer: false,
            quote_actions: false,
        };
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let anchor = Anchor::of(ui, egui::Id::unique("quiet_no_stop_anchor"));
                let rctx = RowContext {
                    p: &p,
                    message_slot: &[],
                    agent_id: "subagent-quiet",
                    agents: &agents,
                    provider_subagents: &[],
                    cwd: None,
                    providers: &[],
                    provider: None,
                    model: None,
                    thinking: None,
                    usage: None,
                    session_metrics: &[],
                    anim_time: 0.0,
                    now_secs: 1_000,
                    opts,
                    live: true,
                    can_stop: false,
                    quiet_secs: Some(QUIET_WORKING_THRESHOLD_SECS + 120),
                    toggled: &toggled,
                    wanted: None,
                    wanted_top: &wanted_top,
                    first: &first,
                    anchor: &anchor,
                    action: &action,
                    turn_navigation: false,
                    fork_turn: false,
                    remote_images: &remote_images,
                    remote_image_requests: &reqs,
                    find_active: false,
                    find_key: 0,
                    execution_selection: &exec_sel,
                    execution_jump: &exec_jump,
                };
                show_working(ui, &rctx, Some(720), Some(QUIET_WORKING_THRESHOLD_SECS + 120));
            },
        );
        out.textures_delta.clear();
        let texts: Vec<&str> = out
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect();
        assert!(!texts.contains(&"Stop"), "Stop button must stay hidden when can_stop is false: {texts:?}");
        assert!(texts.iter().any(|t| t.contains("quiet 5m")), "quiet warning should remain visible: {texts:?}");
        assert!(
            !texts.iter().any(|t| t.trim_end().ends_with('·')),
            "must not leave a dangling separator dot: {texts:?}"
        );
    }

    #[test]
    fn quiet_working_stop_confirmation_stays_visible_on_narrow_width_and_clears_when_cramped() {
        use super::super::scroll::Anchor;
        use super::super::TimelineOpts;
        use crate::config::{AgentStepsLevel, ChatDisplay, ContentWidthPreset};
        use std::cell::{Cell, RefCell};
        use std::collections::HashMap;

        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let agents = HashMap::new();
        let remote_images = HashMap::new();
        let opts = TimelineOpts {
            content_width: ContentWidthPreset::Default,
            user_bubble_percent: 75,
            content_font_size: 14.0,
            code_font_size: 12.0,
            auto_expand_reasoning: false,
            display: ChatDisplay::Full,
            message_gap: 12.0,
            tool_gap: 4.0,
            agent_steps: Some(AgentStepsLevel::Detailed),
            tool_icons: true,
            open_failed_calls: false,
            block_details_panel: false,
            rich_turn_footer: false,
            quote_actions: false,
        };
        let run_frame = |width: f32, events: Vec<egui::Event>| {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 80.0));
            let toggled = Cell::new(false);
            let wanted_top = Cell::new(None);
            let first = Cell::new(None);
            let action = RefCell::new(None);
            let reqs = RefCell::new(Vec::new());
            let exec_sel = Cell::new(None);
            let exec_jump = Cell::new(None);
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let anchor = Anchor::of(ui, egui::Id::unique("quiet_confirm_anchor"));
                    let rctx = RowContext {
                        p: &p,
                        message_slot: &[],
                        agent_id: "quiet-confirm-agent",
                        agents: &agents,
                        provider_subagents: &[],
                        cwd: None,
                        providers: &[],
                        provider: None,
                        model: None,
                        thinking: None,
                        usage: None,
                        session_metrics: &[],
                        anim_time: 0.0,
                        now_secs: 1_000,
                        opts,
                        live: true,
                        can_stop: true,
                        quiet_secs: Some(QUIET_WORKING_THRESHOLD_SECS + 120),
                        toggled: &toggled,
                        wanted: None,
                        wanted_top: &wanted_top,
                        first: &first,
                        anchor: &anchor,
                        action: &action,
                        turn_navigation: false,
                        fork_turn: false,
                        remote_images: &remote_images,
                        remote_image_requests: &reqs,
                        find_active: false,
                        find_key: 0,
                        execution_selection: &exec_sel,
                        execution_jump: &exec_jump,
                    };
                    show_working(ui, &rctx, Some(720), Some(QUIET_WORKING_THRESHOLD_SECS + 120));
                },
            );
            out.textures_delta.clear();
            out.shapes
                .into_iter()
                .filter_map(|clipped| match clipped.shape {
                    egui::Shape::Text(text) => {
                        Some((text.galley.text().to_owned(), text.pos + text.galley.size() * 0.5))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        // At 180px width, "Stop" fits; clicking it must keep "Stop" + "Keep" visible.
        let initial = run_frame(180.0, Vec::new());
        let stop_center = initial
            .iter()
            .find(|(t, _)| t == "Stop")
            .map(|(_, c)| *c)
            .expect("Stop button visible at 180px");
        let _ = run_frame(
            180.0,
            vec![
                egui::Event::PointerMoved(stop_center),
                egui::Event::PointerButton {
                    pos: stop_center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: stop_center,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let confirming = run_frame(180.0, Vec::new());
        let labels: Vec<&str> = confirming.iter().map(|(t, _)| t.as_str()).collect();
        assert!(labels.contains(&"Stop") && labels.contains(&"Keep"), "expected Stop + Keep: {labels:?}");

        // Shrinking to 110px hides the buttons and resets confirmation so widening restores plain Stop.
        let cramped = run_frame(110.0, Vec::new());
        assert!(!cramped.iter().any(|(t, _)| t == "Keep"), "Keep must hide when cramped: {cramped:?}");
        let widened = run_frame(260.0, Vec::new());
        let wide_labels: Vec<&str> = widened.iter().map(|(t, _)| t.as_str()).collect();
        assert!(wide_labels.contains(&"Stop"), "Stop must reappear after widening: {wide_labels:?}");
        assert!(!wide_labels.contains(&"Keep"), "confirmation must reset when cramped: {wide_labels:?}");
    }
}
