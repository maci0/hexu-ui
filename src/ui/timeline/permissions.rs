use super::details::has_diff;
use super::scroll::scrolling_body;
use super::{RowContext, has_known_detail, show_tool_detail, themed_radius};
use crate::icons::Icon;
use crate::protocol::{AgentPermissionRequest, PermissionAction, PermissionAnswer};
use crate::state::{TimelineRow, TimelineRowKind};
use crate::theme::ui_font;
use crate::ui::question::{short_title, show_question};
use crate::ui::widgets::{ButtonKind, TextButton, paint_icon, tooltip, wrapped_galley};
use egui::{Margin, Pos2, Sense, Stroke, Ui, Vec2};
use fastframe_fonts::Weight;

/// The id of a permission request and its answer.
type PermissionDecision = (String, PermissionAnswer);

/// How an action's button looks. Only one action is the obvious answer; other ways to allow stay
/// outlined.
fn action_kind(actions: &[PermissionAction], index: usize) -> ButtonKind {
    let action = &actions[index];
    if action.behavior == "deny" || action.variant.as_deref() == Some("danger") {
        return ButtonKind::Danger;
    }
    let has_primary = actions
        .iter()
        .any(|a| a.variant.as_deref() == Some("primary"));
    let is_primary = if has_primary {
        action.variant.as_deref() == Some("primary")
    } else {
        actions.iter().position(|a| a.behavior == "allow") == Some(index)
    };
    if is_primary {
        ButtonKind::Primary
    } else {
        ButtonKind::Secondary
    }
}

/// Prefix of `rows` before trailing calls awaiting `requests` (shown inside request cards).
pub(super) fn rows_before_requests(rows: &[TimelineRow], requests: &[AgentPermissionRequest]) -> usize {
    let waits = |row: &&TimelineRow| match &row.kind {
        TimelineRowKind::ToolCall { call_id, status, .. } => {
            status == "running" && requests.iter().any(|request| request.call_id() == Some(call_id.as_str()))
        }
        _ => false,
    };
    rows.len() - rows.iter().rev().take_while(waits).count()
}

/// The actions with their looks: the obvious answer first, and the ones that deny last.
fn ordered_actions(actions: &[PermissionAction]) -> Vec<(ButtonKind, &PermissionAction)> {
    let mut ordered: Vec<_> = (0..actions.len()).map(|i| (action_kind(actions, i), &actions[i])).collect();
    ordered.sort_by_key(|(kind, _)| match kind {
        ButtonKind::Primary => 0,
        ButtonKind::Danger => 2,
        _ => 1,
    });
    ordered
}

/// Minimum time on screen before keyboard input can answer a request, to prevent stray keypresses.
const LEAST_SEEN: f64 = 0.5;

/// Shows a request with its answers. The first card that takes a yes or a no takes `key`, which
/// holds the answer when one was given from the keyboard.
pub(super) fn show_permission(
    ui: &mut Ui,
    request: &AgentPermissionRequest,
    ctx: &RowContext<'_>,
    key: &mut Option<Option<bool>>,
) -> Option<PermissionDecision> {
    let p = ctx.p;
    if let Some(answer) = show_question(ui, p, request, ctx.md_style()) {
        return answer.map(|answer| (request.id.clone(), answer));
    }
    let mut decision = None;
    egui::Frame::new()
        .fill(p.surface1)
        .stroke(Stroke::new(1.0, p.border_accent))
        .corner_radius(themed_radius(p, 8))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            let width = ui.available_width();
            ui.set_width(width);
            let (icon, title) = match request.plan() {
                Some(_) => (Icon::ListChecks, "Plan".to_owned()),
                None => (Icon::ShieldQuestionMark, short_title(request)),
            };
            let font = ui_font(Weight::SemiBold, 14.0);
            let galley = if request.plan().is_some() {
                let mut job = egui::text::LayoutJob::default();
                job.wrap.max_width = (width - 24.0).max(1.0);
                job.append(&title, 0.0, egui::TextFormat::simple(font, p.foreground));
                job.append(
                    " · Waiting for approval",
                    0.0,
                    egui::TextFormat::simple(ui_font(Weight::Regular, 13.0), p.foreground_muted),
                );
                ui.painter().layout_job(job)
            } else {
                wrapped_galley(ui, &title, font, p.foreground, (width - 24.0).max(1.0))
            };
            let first_row = galley.rows.first().map_or(20.0, |row| row.size.y);
            let size = Vec2::new(width, galley.size().y);
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let icon_at = Pos2::new(rect.left() + 8.0, rect.top() + first_row * 0.5);
            paint_icon(
                ui,
                icon,
                icon_at,
                16.0,
                p.status_text(p.status_warning, p.surface1),
            );
            ui.painter()
                .galley(rect.min + Vec2::new(24.0, 0.0), galley, p.foreground);

            if let Some(text) = request.description.as_deref().filter(|s| !s.trim().is_empty()) {
                ui.add_space(4.0);
                let font = ui_font(Weight::Regular, 13.0);
                let galley = wrapped_galley(ui, text, font, p.foreground_muted, width.max(1.0));
                ui.add(egui::Label::new(galley).selectable(true));
            }
            if let Some(plan) = request.plan() {
                ui.add_space(8.0);
                let card_p = p.on_card();
                let plan_style = super::DetailStyle { p: &card_p, ..ctx.detail_style() };
                crate::ui::detail_render::show_markdown_block(ui, plan, plan_style);
            } else if let Some(detail) = request.detail.as_ref().filter(|detail| !has_diff(detail))
                && has_known_detail(Some(detail), None)
            {
                // The sections bring a margin of 12 px, which the card has already.
                ui.add_space(4.0);
                let card_p = p.on_card();
                let card_style = super::DetailStyle { p: &card_p, ..ctx.detail_style() };
                let area = ui.available_rect_before_wrap();
                let mut body = ui.new_child(egui::UiBuilder::new().max_rect(area.expand2(Vec2::new(12.0, 0.0))));
                scrolling_body(&mut body, &format!("permission/{}", request.id), |ui| {
                    show_tool_detail(ui, Some(detail), None, card_style);
                });
                ui.advance_cursor_after_rect(body.min_rect().intersect(area));
                ui.add_space(-6.0);
            } else if request.detail.as_ref().is_some_and(has_diff) {
                ui.add_space(10.0);
                egui::Frame::new()
                    .fill(p.surface0)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(themed_radius(p, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        scrolling_body(ui, &format!("permission/{}", request.id), |ui| {
                            show_tool_detail(ui, request.detail.as_ref(), None, ctx.detail_style());
                        });
                    });
            }
            ui.add_space(12.0);
            let choices = choices(request);
            let first = key.take();
            let allow = choices.iter().position(|c| c.kind == ButtonKind::Primary && c.behavior == "allow");
            let deny = choices.iter().position(|c| c.behavior == "deny");
            let mac = ui.ctx().os() == egui::os::OperatingSystem::Mac;
            let allow_shortcut = if mac { "Opt+Enter" } else { "Alt+Enter" };
            let deny_shortcut = if mac { "Opt+Shift+Backspace" } else { "Alt+Shift+Backspace" };
            let row = ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(8.0);
                for (index, choice) in choices.iter().enumerate() {
                    let mut resp = TextButton::new(choice.kind, choice.label).show(ui, p);
                    if first.is_some() && allow == Some(index) {
                        resp = tooltip(resp, p, choice.label, Some(allow_shortcut));
                    } else if first.is_some() && deny == Some(index) {
                        resp = tooltip(resp, p, choice.label, Some(deny_shortcut));
                    }
                    if resp.clicked() {
                        decision = Some((request.id.clone(), choice.answer()));
                    }
                }
            });
            let on_screen = ui.clip_rect().contains(row.response.rect.left_center());
            let now = ui.input(|i| i.time);
            let seen = ui.scope_id().with(("permission_seen", &request.id));
            let since = if on_screen { ui.data_mut(|data| *data.get_temp_mut_or(seen, now)) } else { now };
            if let Some(allows) = first.flatten() {
                match if allows { allow } else { deny }.map(|index| &choices[index]) {
                    Some(choice) if now - since >= LEAST_SEEN => decision = Some((request.id.clone(), choice.answer())),
                    _ => row.response.scroll_to_me(None),
                }
            }
        });
    decision
}

/// One answer a request offers.
struct Choice<'a> {
    kind: ButtonKind,
    label: &'a str,
    behavior: &'a str,
    action_id: Option<&'a str>,
}

impl Choice<'_> {
    fn answer(&self) -> PermissionAnswer {
        PermissionAnswer::from_behavior(self.behavior, self.action_id.map(ToOwned::to_owned))
    }
}

fn choices(request: &AgentPermissionRequest) -> Vec<Choice<'_>> {
    let Some(actions) = request.actions.as_deref().filter(|actions| !actions.is_empty()) else {
        let plain = |kind, label, behavior| Choice { kind, label, behavior, action_id: None };
        return vec![plain(ButtonKind::Primary, "Allow once", "allow"), plain(ButtonKind::Danger, "Deny", "deny")];
    };
    ordered_actions(actions)
        .into_iter()
        .map(|(kind, action)| Choice {
            kind,
            label: &action.label,
            behavior: &action.behavior,
            action_id: Some(&action.id),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn action(behavior: &str, variant: Option<&str>) -> PermissionAction {
        PermissionAction {
            behavior: behavior.to_owned(),
            variant: variant.map(ToOwned::to_owned),
            ..Default::default()
        }
    }

    #[test]
    fn one_permission_action_is_primary() {
        let kinds = |actions: &[PermissionAction]| -> Vec<ButtonKind> {
            (0..actions.len()).map(|i| action_kind(actions, i)).collect()
        };
        use ButtonKind::{Danger, Primary, Secondary};
        assert_eq!(
            kinds(&[
                action("allow", Some("primary")),
                action("allow", Some("secondary")),
                action("deny", Some("danger")),
            ]),
            [Primary, Secondary, Danger]
        );
        assert_eq!(
            kinds(&[action("deny", None), action("allow", None), action("allow", None)]),
            [Danger, Primary, Secondary]
        );
    }

    fn request(value: serde_json::Value) -> AgentPermissionRequest {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_call_that_waits_for_an_answer_is_only_in_the_card() {
        let row = |call_id: &str, status: &str| TimelineRow {
            id: 0,
            time: String::new(),
            ts_secs: None,
            turn_id: None,
            turn_metrics: Vec::new(),
            last_height: 0.0,
            kind: TimelineRowKind::ToolCall {
                call_id: call_id.to_owned(),
                name: String::new(),
                status: status.to_owned(),
                summary: String::new(),
                detail: None,
                error: None,
                timing: Default::default(),
                diff_stats: (0, 0),
                expanded: false,
            },
        };
        let asks = [
            request(json!({ "id": "1", "metadata": { "toolUseId": "b" } })),
            request(json!({ "id": "2", "metadata": { "itemId": "c" } })),
            request(json!({ "id": "3" })),
        ];
        let rows = [row("a", "completed"), row("b", "running"), row("c", "running")];
        assert_eq!(rows_before_requests(&rows, &asks), 1);
        assert_eq!(rows_before_requests(&rows, &[]), 3);
        assert_eq!(rows_before_requests(&[row("b", "completed")], &asks), 1);
        assert_eq!(rows_before_requests(&[row("b", "running"), row("d", "running")], &asks), 2);
        assert_eq!(rows_before_requests(&[row("", "running")], &asks), 1);
    }

    #[test]
    fn the_title_of_a_card_leaves_out_what_is_below_it() {
        let command = json!({ "type": "shell", "command": "cargo test" });
        let long = json!({ "name": "CodexBash", "title": "Run command: cargo test", "detail": command });
        assert_eq!(short_title(&request(long)), "Run command");
        let named = json!({ "name": "Bash", "title": "Test the parser", "detail": command });
        assert_eq!(short_title(&request(named)), "Test the parser");
        assert_eq!(short_title(&request(json!({ "name": "Bash", "detail": command }))), "Shell");
    }

    #[test]
    fn permission_actions_start_with_the_obvious_answer_and_end_with_a_denial() {
        let actions = [action("deny", Some("danger")), action("allow", Some("primary")), action("allow", None)];
        let kinds: Vec<_> = ordered_actions(&actions).into_iter().map(|(kind, _)| kind).collect();
        assert_eq!(kinds, [ButtonKind::Primary, ButtonKind::Secondary, ButtonKind::Danger]);
    }
}
