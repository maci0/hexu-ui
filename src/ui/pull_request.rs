//! The pull request of a workspace: the pill above the composer with its checks, and the mark in
//! the sidebar.

use crate::clipboard::write_clipboard_text;
use crate::icons::Icon;
use crate::protocol::{PullRequest, PullRequestCheck, PullRequestState};
use crate::state::AppState;
use crate::theme::{Palette, icon_px, ui_font, ui_row};
use crate::ui::subagents::{Mark, pill};
use crate::ui::widgets::{
    menu_row_height, MenuRow, cached_no_wrap_galley, menu_row, menu_separator, neutral_fill,
    paint_hover, paint_icon, row_galley_top, segmented_control, text_tooltip, tooltip,
    truncated_galley, wrapped_galley,
};
use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Ui, Vec2};
use fastframe_fonts::Weight;

const MENU_WIDTH: f32 = 360.0;
/// Height of the checks before they scroll.
const CHECKS_HEIGHT: f32 = 240.0;
const CHECK_FILTER_KEY: &str = "pull_request_check_filter";

pub fn state_icon(state: PullRequestState, p: &Palette) -> (Icon, Color32) {
    match state {
        PullRequestState::Draft => (Icon::GitPullRequestDraft, p.foreground_muted),
        PullRequestState::Open => (Icon::GitPullRequest, p.status_success),
        PullRequestState::Merged => (Icon::GitMerge, p.status_merged),
        PullRequestState::Closed => (Icon::GitPullRequestClosed, p.status_danger),
    }
}

/// The checks in a few words: what failed, else what still runs, else that all is well. Without a
/// list there is nothing to count.
fn tally_mark(pull: &PullRequest, p: &Palette) -> Option<(Icon, Color32, String)> {
    let tally = pull.tally();
    let counted = |count: usize, word: &str| match pull.checks.as_deref() {
        Some([_, ..]) => format!("{count} {word}"),
        _ => format!("Checks {word}"),
    };
    if tally.failed > 0 {
        Some((Icon::CircleX, p.status_danger, counted(tally.failed, "failed")))
    } else if tally.running > 0 {
        Some((Icon::Clock, p.status_warning, counted(tally.running, "running")))
    } else if tally.passed > 0 {
        Some((Icon::CircleCheck, p.status_success, "Passed".to_owned()))
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CheckGroup {
    Failed,
    Running,
    Passed,
    Skipped,
}

impl CheckGroup {
    const ALL: [Self; 4] = [Self::Failed, Self::Running, Self::Passed, Self::Skipped];

    fn of(check: &PullRequestCheck) -> Self {
        match check.status.to_ascii_lowercase().as_str() {
            "failure" => Self::Failed,
            "success" => Self::Passed,
            "skipped" | "cancelled" | "canceled" => Self::Skipped,
            _ => Self::Running,
        }
    }

    fn appearance(self, p: &Palette) -> (&'static str, Icon, Color32) {
        match self {
            Self::Failed => ("failed", Icon::CircleX, p.status_danger),
            Self::Running => ("running", Icon::Clock, p.status_warning),
            Self::Passed => ("passed", Icon::CircleCheck, p.status_success),
            Self::Skipped => ("skipped", Icon::SquareSlash, p.foreground_muted),
        }
    }
}

/// Shows how many checks are in each state, and lets the user pick one state. Checks that all have
/// the same state need neither.
fn show_check_summary(
    ui: &mut Ui,
    p: &Palette,
    checks: &[&PullRequestCheck],
    pull_url: &str,
) -> Option<CheckGroup> {
    let groups = CheckGroup::ALL.map(|group| {
        let count = checks
            .iter()
            .filter(|check| CheckGroup::of(check) == group)
            .count();
        (group, count)
    });
    let filter_id = egui::Id::new(CHECK_FILTER_KEY);
    if groups.iter().filter(|(_, count)| *count > 0).count() < 2 {
        return None;
    }
    ui.add_space(4.0);
    let mut selected = ui
        .ctx()
        .data(|data| data.get_temp::<(String, CheckGroup)>(filter_id))
        .and_then(|(url, group)| (url == pull_url).then_some(group));
    selected = selected.filter(|selected| {
        groups
            .iter()
            .any(|&(group, count)| group == *selected && count > 0)
    });

    let (slot, track_resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 9.0), Sense::hover());
    let track = slot.shrink2(Vec2::new(8.0, 2.0));
    let bar_radius = if p.win2k || p.macos9 || p.nextstep { 0 } else { 3 };
    if track.width() > 0.0 {
        ui.painter()
            .rect_filled(track, CornerRadius::same(bar_radius), neutral_fill(p));
    }
    let mut seen = 0;
    let mut cursor_x = track.left();
    let min_seg = if track.width() >= 16.0 { 2.0 } else { 0.0 };
    let mut summary_parts = Vec::new();
    for (group, count) in groups {
        if count > 0 {
            let first = seen == 0;
            seen += count;
            let last = seen == checks.len();
            let natural_right = track.left() + track.width() * seen as f32 / checks.len() as f32;
            let right = if last {
                track.right()
            } else {
                natural_right.max(cursor_x + min_seg).min(track.right())
            };
            let segment = Rect::from_min_max(
                Pos2::new(cursor_x, track.top()),
                Pos2::new(right, track.bottom()),
            );
            cursor_x = right;
            let radius = CornerRadius {
                nw: if first { bar_radius } else { 0 },
                sw: if first { bar_radius } else { 0 },
                ne: if last { bar_radius } else { 0 },
                se: if last { bar_radius } else { 0 },
            };
            let (label, _, tint) = group.appearance(p);
            if track.width() > 0.0 && segment.width() > 0.0 {
                ui.painter()
                    .rect_filled(segment, radius, p.status_text(tint, p.surface1));
            }
            summary_parts.push(format!("{count} {label}"));
        }
    }
    if !summary_parts.is_empty() {
        let summary_text = summary_parts.join(", ");
        track_resp.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Label, true, &summary_text)
        });
        tooltip(track_resp, p, &summary_text, None);
    }

    ui.add_space(6.0);
    let mut choices = vec![(None, format!("All {}", checks.len()))];
    choices.extend(groups.into_iter().filter(|&(_, count)| count > 0).map(|(group, count)| {
        let (label, _, _) = group.appearance(p);
        (Some(group), format!("{count} {label}"))
    }));
    let choices: Vec<_> = choices.iter().map(|(group, label)| (*group, label.as_str())).collect();
    egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 0)).show(ui, |ui| {
        if let Some(picked) = segmented_control(ui, p, &choices, selected) {
            selected = picked;
        }
    });
    if let Some(group) = selected {
        ui.ctx()
            .data_mut(|data| data.insert_temp(filter_id, (pull_url.to_owned(), group)));
    } else {
        ui.ctx()
            .data_mut(|data| data.remove::<(String, CheckGroup)>(filter_id));
    }
    ui.add_space(4.0);
    selected
}

/// Shows the pull request of the selected workspace, with its checks in a menu.
pub fn show_pill(ui: &mut Ui, state: &AppState, p: &Palette) {
    let workspace = state.selected_workspace_id.as_ref().and_then(|id| state.workspaces.get(id));
    let Some((workspace, pull)) = workspace.and_then(|w| Some((w, w.pull_request()?))) else {
        return;
    };
    let pull_state = pull.state();
    let name = pull.name();
    let (icon, tint) = state_icon(pull_state, p);
    let label = match pull_state {
        PullRequestState::Merged | PullRequestState::Closed => format!("{name} {}", pull_state.label().to_lowercase()),
        _ => name.clone(),
    };
    let mut parts = vec![(Mark::Tinted(icon, tint), label)];
    // The checks of a finished pull request no longer matter.
    let checks = tally_mark(pull, p).filter(|_| pull_state.is_unfinished());
    let checks_spoken = checks.as_ref().map(|(_, _, text)| text.clone());
    if let Some((icon, tint, text)) = checks {
        parts.push((Mark::Tinted(icon, tint), text));
    }
    let popup_id = ui.make_persistent_id("composer_pull_request");
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let chevron = if open { Icon::ChevronDown } else { Icon::ChevronUp };
    parts.push((Mark::Icon(chevron), String::new()));
    let resp = pill(ui, state, p, &parts, open);
    let spoken = match checks_spoken {
        Some(text) => format!("{} {name}, {}, {text}", pull.noun(), pull_state.label().to_lowercase()),
        None => format!("{} {name}, {}", pull.noun(), pull_state.label().to_lowercase()),
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, &spoken));
    egui::Popup::menu(&resp)
        .id(popup_id)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .gap(4.0)
        .align(egui::RectAlign::TOP_START)
        .show(|ui| {
            let available = (ui.ctx().content_rect().width() - 24.0).max(1.0);
            ui.set_width(ui_row(MENU_WIDTH).min(available));
            ui.spacing_mut().item_spacing.y = 0.0;
            show_menu(ui, p, pull, workspace.forge_name());
        });
    if !open {
        let title = pull.title.trim();
        let fallback;
        let tip = if title.is_empty() {
            fallback = format!("{} {name}", pull.noun());
            fallback.as_str()
        } else {
            title
        };
        crate::render_cache::record_tooltip_rect(resp.interact_rect);
        text_tooltip(resp, p, tip, ui_font(Weight::Regular, 12.0));
    }
}

fn show_menu(ui: &mut Ui, p: &Palette, pull: &PullRequest, forge: &str) {
    show_heading(ui, p, pull);
    let pull_state = pull.state();
    if pull_state.is_unfinished() {
        let review = pull
            .review_decision
            .as_deref()
            .map(str::to_ascii_lowercase)
            .and_then(|decision| match decision.as_str() {
                "approved" => Some((Icon::CircleCheck, p.status_success, "Approved")),
                "changes_requested" => Some((Icon::CircleAlert, p.status_danger, "Changes requested")),
                "pending" | "review_required" => {
                    Some((Icon::Clock, p.foreground_muted, "Waiting for a review"))
                }
                _ => None,
            });
        let conflict = pull
            .mergeable
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("CONFLICTING"));
        let base_ref = pull.base_ref_name.trim();
        let conflict_text = if base_ref.is_empty() {
            "Has merge conflicts".to_owned()
        } else {
            format!("Conflicts with {base_ref}")
        };
        let conflict = conflict.then_some((Icon::TriangleAlert, p.status_warning, conflict_text.as_str()));
        for (icon, tint, text) in review.into_iter().chain(conflict) {
            show_line(ui, p, icon, tint, text, "", false);
        }
    }
    let checks = pull.sorted_checks();
    if !checks.is_empty() {
        menu_separator(ui, p);
        let selected = show_check_summary(ui, p, &checks, &pull.url);
        let row_h = menu_row_height();
        let max_h = (ui.ctx().content_rect().height() - ui_row(220.0))
            .clamp(row_h * 2.0, ui_row(CHECKS_HEIGHT));
        let height = (checks.len() as f32 * row_h).min(max_h);
        let visible_checks: Vec<&PullRequestCheck> = checks
            .into_iter()
            .filter(|check| selected.is_none_or(|group| group == CheckGroup::of(check)))
            .collect();
        egui::ScrollArea::vertical()
            .id_salt((CHECK_FILTER_KEY, selected.map(|group| group as u8)))
            .max_height(height)
            // One or two checks are lower than the least height that egui gives a list.
            .min_scrolled_height(height)
            // The menu grows upwards: fewer rows would move the choice away from the pointer.
            .auto_shrink(false)
            .show_rows(ui, row_h, visible_checks.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for check in &visible_checks[range] {
                    let (_, icon, tint) = CheckGroup::of(check).appearance(p);
                    let url = check.url.as_deref().filter(|url| is_web_link(url));
                    let note = match check.status.to_ascii_lowercase().as_str() {
                        "skipped" => "Skipped",
                        "cancelled" | "canceled" => "Canceled",
                        _ => check.duration.as_deref().map(str::trim).unwrap_or_default(),
                    };
                    if show_line(ui, p, icon, tint, &check.name, note, url.is_some())
                        && let Some(url) = url
                    {
                        ui.close();
                        if let Err(err) = crate::browser::open_external_url(url) {
                            log::warn!("failed to open check link: {err}");
                            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                        }
                    }
                }
            });
    } else if pull_state.is_unfinished()
        && let Some((icon, tint, label)) = tally_mark(pull, p)
    {
        menu_separator(ui, p);
        let line_label = if label == "Passed" { "Checks passed" } else { label.as_str() };
        show_line(ui, p, icon, tint, line_label, "", false);
    }
    if !is_web_link(&pull.url) {
        return;
    }
    menu_separator(ui, p);
    let forge = forge.trim();
    let label = if forge.is_empty() {
        "Open in browser".to_owned()
    } else {
        format!("Open on {forge}")
    };
    let open_row = MenuRow { icon: Some(Icon::ExternalLink), label: &label, ..Default::default() };
    if menu_row(ui, p, open_row).clicked() {
        ui.close();
        if let Err(err) = crate::browser::open_external_url(&pull.url) {
            log::warn!("failed to open pull request link: {err}");
            ui.ctx().open_url(egui::OpenUrl::new_tab(&pull.url));
        }
    }
    let copy_row = MenuRow { icon: Some(Icon::Link), label: "Copy link", ..Default::default() };
    if menu_row(ui, p, copy_row).clicked() {
        write_clipboard_text(ui.ctx(), &pull.url);
        crate::browser::request_toast(ui.ctx(), crate::toast::Toast::done("Copied link"));
        ui.close();
    }
}

/// The title with the number, the state and the branches below it.
fn show_heading(ui: &mut Ui, p: &Palette, pull: &PullRequest) {
    let pad = Vec2::new(8.0, 6.0);
    let width = (ui.available_width() - 2.0 * pad.x).max(0.0);
    let raw_title = pull.title.trim();
    let fallback_title;
    let title_text = if raw_title.is_empty() {
        fallback_title = format!("{} {}", pull.noun(), pull.name());
        fallback_title.as_str()
    } else {
        raw_title
    };
    let title = wrapped_galley(ui, title_text, ui_font(Weight::Medium, 13.0), p.foreground, width);
    let gap = 2.0;
    let line = ui_row(18.0);
    let size = Vec2::new(ui.available_width(), (2.0 * pad.y + title.size().y + gap + line).ceil());
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let at = rect.min + pad;
    let cy = at.y + title.size().y + gap + line * 0.5;
    ui.painter().galley(at, title, p.foreground);

    let pull_state = pull.state();
    let (icon, tint) = state_icon(pull_state, p);
    paint_icon(ui, icon, Pos2::new(at.x + 7.0, cy), 14.0, p.status_text(tint, p.surface1));
    let font = ui_font(Weight::Regular, 12.0);
    let text = format!("{} {}", pull.name(), pull_state.label().to_lowercase());
    let mut left = at.x + 22.0;
    let status_room = (rect.right() - pad.x - left).max(0.0);
    let galley = truncated_galley(ui.painter(), &text, font.clone(), Color32::PLACEHOLDER, status_room);
    let status_elided = galley.elided || status_room <= 8.0;
    let top = row_galley_top(ui.painter(), cy, &galley);
    let taken = galley.size().x;
    if status_room > 8.0 {
        ui.painter().galley(Pos2::new(left, top), galley, p.foreground_muted);
    }
    left += taken + 12.0;
    let head_ref = pull.head_ref_name.trim();
    let base_ref = pull.base_ref_name.trim();
    if !head_ref.is_empty() && !base_ref.is_empty() {
        // A long branch is cut before the one it goes into.
        let color = p.foreground_extra_muted;
        let base_text = format!(" into {base_ref}");
        let base = truncated_galley(ui.painter(), &base_text, font.clone(), Color32::PLACEHOLDER, width * 0.4);
        let room = (rect.right() - pad.x - left - base.size().x).max(0.0);
        let mut elided = base.elided;
        if room > 16.0 {
            let head = truncated_galley(
                ui.painter(),
                head_ref,
                font.clone(),
                Color32::PLACEHOLDER,
                room,
            );
            elided |= head.elided;
            let shown = head.size().x;
            let head_at = Pos2::new(left, row_galley_top(ui.painter(), cy, &head));
            ui.painter().galley(head_at, head, color);
            let base_at = Pos2::new(left + shown, row_galley_top(ui.painter(), cy, &base));
            ui.painter().galley(base_at, base, color);
        } else {
            elided = true;
        }
        if elided || status_elided {
            crate::render_cache::record_tooltip_rect(resp.interact_rect);
            let tip = if status_elided {
                format!("{text} · {head_ref} into {base_ref}")
            } else {
                format!("{head_ref} into {base_ref}")
            };
            text_tooltip(resp, p, &tip, font);
        }
    } else if status_elided {
        crate::render_cache::record_tooltip_rect(resp.interact_rect);
        text_tooltip(resp, p, &text, font);
    }
}

/// A line of the menu with a coloured icon and a short note at its end. Returns whether it was
/// clicked, which only a line with a link can be.
fn show_line(ui: &mut Ui, p: &Palette, icon: Icon, tint: Color32, text: &str, note: &str, link: bool) -> bool {
    let size = Vec2::new(ui.available_width(), menu_row_height());
    let sense = if link { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    if link {
        crate::render_cache::record_widget(&resp);
    }
    let resp = if link {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    };
    let radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(3)
    } else {
        CornerRadius::same(5)
    };
    let hot = link && (resp.hovered() || resp.has_focus());
    if link {
        paint_hover(ui, p, resp.id, rect, radius, hot);
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rect.shrink(1.0),
                radius,
                egui::Stroke::new(1.0, p.border_focus),
                egui::StrokeKind::Inside,
            );
        }
    }
    let cy = rect.center().y;
    paint_icon(ui, icon, Pos2::new(rect.left() + 15.0, cy), 14.0, p.status_text(tint, p.surface1));
    let left = rect.left() + 30.0;
    let mut right = rect.right() - 8.0;
    if link {
        let color = if hot { p.foreground } else { p.foreground_muted };
        paint_icon(ui, Icon::ExternalLink, Pos2::new(right - 7.0, cy), 14.0, color);
        right -= 23.0;
    }
    let mut note_hidden = false;
    if !note.is_empty() {
        let galley = cached_no_wrap_galley(ui.painter(), note, ui_font(Weight::Regular, 12.0), Color32::PLACEHOLDER);
        if right - left >= galley.size().x + ui_row(48.0) {
            right -= galley.size().x;
            let at = Pos2::new(right, row_galley_top(ui.painter(), cy, &galley));
            ui.painter().galley(at, galley, p.foreground_extra_muted);
            right -= 10.0;
        } else {
            note_hidden = true;
        }
    }
    let font = ui_font(Weight::Regular, 13.0);
    let room = (right - left).max(0.0);
    let galley = truncated_galley(ui.painter(), text, font.clone(), Color32::PLACEHOLDER, room);
    let elided = galley.elided || room <= 8.0;
    if room > 8.0 && !text.is_empty() {
        let at = Pos2::new(left, row_galley_top(ui.painter(), cy, &galley));
        ui.painter().galley(at, galley, p.foreground);
    }
    resp.widget_info(|| {
        let role = if link { egui::Role::Link } else { egui::Role::Label };
        let label = if note.is_empty() { text.to_owned() } else { format!("{text}, {note}") };
        egui::WidgetInfo::labeled(role, true, label)
    });
    let clicked = resp.clicked();
    if (elided || note_hidden) && !text.is_empty() {
        crate::render_cache::record_tooltip_rect(resp.interact_rect);
        let tip = if note_hidden {
            format!("{text} ({note})")
        } else {
            text.to_owned()
        };
        text_tooltip(resp, p, &tip, font);
    }
    clicked
}

/// Links come from the forge, so only those a browser opens are followed.
pub fn is_web_link(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

/// The pull request in a sidebar row, `size` wide around `center`, with a dot while a check fails.
pub fn paint_sidebar_mark(ui: &Ui, p: &Palette, pull: &PullRequest, center: Pos2, size: f32, behind: Color32) {
    let (icon, tint) = state_icon(pull.state(), p);
    paint_icon(ui, icon, center, size, p.status_text(tint, behind));
    if pull.state().is_unfinished() && pull.tally().failed > 0 {
        let scaled = icon_px(size);
        let at = center + Vec2::new(scaled * 0.5 - 1.0, -scaled * 0.5 + 1.0);
        ui.painter().circle_filled(at, 4.0, behind);
        let danger = p.status_text(p.dot_danger, behind);
        if p.has_shaped_states() || p.high_contrast {
            let stroke = egui::Stroke::new(1.5, if p.has_shaped_states() { p.foreground } else { danger });
            for reach in [Vec2::splat(2.0), Vec2::new(2.0, -2.0)] {
                ui.painter().line_segment([at - reach, at + reach], stroke);
            }
        } else {
            ui.painter().circle_filled(at, 2.5, danger);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{CheckTally, WorkspaceDescriptor};
    use serde_json::{Value, json};

    fn pull(value: Value) -> PullRequest {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_workspace_carries_the_pull_request_of_its_branch() {
        let workspace: WorkspaceDescriptor = serde_json::from_value(json!({
            "id": "w",
            "forge": "gitlab",
            "githubRuntime": { "pullRequest": {
                "url": "https://gitlab.com/a/b/-/merge_requests/7", "title": "T", "state": "open", "isMerged": false
            } }
        }))
        .unwrap();
        let pull = workspace.pull_request().unwrap();
        assert_eq!(("!7", "Merge request"), (pull.name().as_str(), pull.noun()));
        assert_eq!("GitLab", workspace.forge_name());
        let none: WorkspaceDescriptor =
            serde_json::from_value(json!({ "id": "w", "githubRuntime": { "pullRequest": null } })).unwrap();
        assert!(none.pull_request().is_none());
    }

    #[test]
    fn the_state_tells_drafts_and_merges_apart() {
        let state = |state: &str, merged: bool, draft: bool| {
            pull(json!({ "url": "u", "state": state, "isMerged": merged, "isDraft": draft })).state()
        };
        assert_eq!(PullRequestState::Open, state("OPEN", false, false));
        assert_eq!(PullRequestState::Draft, state("open", false, true));
        assert_eq!(PullRequestState::Merged, state("closed", true, true));
        assert_eq!(PullRequestState::Closed, state("closed", false, true));
    }

    #[test]
    fn the_menu_is_as_high_as_its_checks() {
        let ctx = egui::Context::default();
        let fonts = fastframe_fonts::FontSetup::default().primary(fastframe_fonts::Primary::Inter);
        ctx.set_fonts(fonts.definitions());
        let height = |checks: usize| {
            let checks: Vec<_> = (0..checks).map(|i| json!({ "name": format!("c{i}"), "status": "success" })).collect();
            let pull = pull(json!({ "url": "https://github.com/a/b/pull/1", "title": "T", "state": "open", "checks": checks }));
            let mut height = 0.0;
            for _ in 0..2 {
                ctx.run_ui(egui::RawInput::default(), |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let p = Palette::for_theme(crate::theme::ThemeKind::Light);
                    height = ui.scope(|ui| show_menu(ui, &p, &pull, "GitHub")).response.rect.height();
                })
                .drop_without_applying_deltas();
            }
            height
        };
        let row = menu_row_height();
        assert_eq!((row, row), (height(2) - height(1), height(3) - height(2)));
    }

    #[test]
    fn failed_checks_come_first_and_skipped_ones_do_not_count() {
        let pull = pull(json!({ "url": "https://github.com/a/b/pull/12", "checksStatus": "success", "checks": [
            { "name": "a", "status": "success" }, { "name": "b", "status": "skipped" },
            { "name": "c", "status": "pending" }, { "name": "d", "status": "failure" }
        ] }));
        assert_eq!(CheckTally { passed: 1, failed: 1, running: 1 }, pull.tally());
        let order: Vec<_> = pull.sorted_checks().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(["d", "c", "a", "b"], order.as_slice());
        assert_eq!("#12", pull.name());
    }

    #[test]
    fn a_forge_without_a_list_reports_one_status() {
        let tally = |status: &str| pull(json!({ "url": "u", "checksStatus": status })).tally();
        assert_eq!(1, tally("failure").failed);
        assert_eq!(1, tally("pending").running);
        assert_eq!(CheckTally::default(), tally("none"));
    }

    #[test]
    fn only_web_links_open() {
        assert!(is_web_link("https://github.com/a/b/pull/1"));
        assert!(!is_web_link("file:///etc/passwd"));
        assert!(!is_web_link("javascript:alert(1)"));
    }

    #[test]
    fn large_check_lists_scale_with_visible_rows_and_narrow_menus_do_not_overflow() {
        let ctx = egui::Context::default();
        let fonts = fastframe_fonts::FontSetup::default().primary(fastframe_fonts::Primary::Inter);
        ctx.set_fonts(fonts.definitions());
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let checks: Vec<_> = (0..200)
            .map(|i| json!({
                "name": format!("ci-check-{i:03}"),
                "status": if i % 10 == 0 { "failure" } else { "success" },
                "url": format!("https://github.com/a/b/runs/{i}")
            }))
            .collect();
        let pr = pull(json!({
            "url": "https://github.com/a/b/pull/42",
            "title": "",
            "state": "open",
            "headRefName": "feature/very-long-branch-name-that-truncates",
            "baseRefName": "main",
            "checks": checks
        }));
        let mut painted = 0;
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(220.0, 500.0))),
                    ..Default::default()
                },
                |ui| {
                    ui.set_width(180.0);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    show_menu(ui, &p, &pr, "GitHub");
                },
            );
            painted = out
                .shapes
                .iter()
                .filter(|clipped| matches!(&clipped.shape, egui::Shape::Text(t) if t.galley.text().starts_with("ci-check-")))
                .count();
            out.textures_delta.clear();
        }
        assert!(painted > 0 && painted < 25, "painted {painted} of 200 checks");
    }

    #[test]
    fn menu_handles_uppercase_decisions_missing_base_ref_and_canceled_checks() {
        let ctx = egui::Context::default();
        let fonts = fastframe_fonts::FontSetup::default().primary(fastframe_fonts::Primary::Inter);
        ctx.set_fonts(fonts.definitions());
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let pr = pull(json!({
            "url": "https://github.com/a/b/pull/9",
            "title": "Fix race",
            "state": "OPEN",
            "reviewDecision": "REVIEW_REQUIRED",
            "mergeable": "conflicting",
            "baseRefName": "",
            "checks": [
                { "name": "lint", "status": "FAILURE" },
                { "name": "build", "status": "canceled" },
                { "name": "test", "status": "SUCCESS" }
            ]
        }));
        assert_eq!(CheckGroup::of(&pr.checks.as_ref().unwrap()[0]), CheckGroup::Failed);
        assert_eq!(CheckGroup::of(&pr.checks.as_ref().unwrap()[1]), CheckGroup::Skipped);
        assert_eq!(CheckGroup::of(&pr.checks.as_ref().unwrap()[2]), CheckGroup::Passed);

        let mut texts = Vec::new();
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 500.0))),
                    ..Default::default()
                },
                |ui| {
                    ui.set_width(360.0);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    show_menu(ui, &p, &pr, "");
                },
            );
            texts = out
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
            out.textures_delta.clear();
        }
        assert!(texts.iter().any(|t| t == "Waiting for a review"), "texts={texts:?}");
        assert!(texts.iter().any(|t| t == "Has merge conflicts"), "texts={texts:?}");
        assert!(texts.iter().any(|t| t == "Canceled"), "texts={texts:?}");
        assert!(texts.iter().any(|t| t == "Open in browser"), "texts={texts:?}");
    }

    #[test]
    fn check_filter_state_is_bounded_and_resets_across_pull_requests() {
        let ctx = egui::Context::default();
        let fonts = fastframe_fonts::FontSetup::default().primary(fastframe_fonts::Primary::Inter);
        ctx.set_fonts(fonts.definitions());
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let pr_a = pull(json!({
            "url": "https://github.com/a/b/pull/1",
            "title": "PR A",
            "state": "open",
            "checks": [
                { "name": "lint", "status": "failure" },
                { "name": "test", "status": "success" }
            ]
        }));
        let pr_b = pull(json!({
            "url": "https://github.com/a/b/pull/2",
            "title": "PR B",
            "state": "open",
            "checks": [
                { "name": "lint", "status": "failure" },
                { "name": "test", "status": "success" }
            ]
        }));
        let filter_id = egui::Id::new(CHECK_FILTER_KEY);
        ctx.data_mut(|d| d.insert_temp(filter_id, (pr_a.url.clone(), CheckGroup::Failed)));

        let mut picked_a = None;
        let mut picked_b = None;
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let checks_a = pr_a.sorted_checks();
            picked_a = show_check_summary(ui, &p, &checks_a, &pr_a.url);
        })
        .drop_without_applying_deltas();
        assert_eq!(picked_a, Some(CheckGroup::Failed));

        ctx.run_ui(egui::RawInput::default(), |ui| {
            let checks_b = pr_b.sorted_checks();
            picked_b = show_check_summary(ui, &p, &checks_b, &pr_b.url);
        })
        .drop_without_applying_deltas();
        assert_eq!(picked_b, None);
    }

    #[test]
    fn sidebar_mark_renders_cleanly_on_eink_and_high_contrast() {
        let ctx = egui::Context::default();
        let pr = pull(json!({
            "url": "https://github.com/a/b/pull/7",
            "state": "open",
            "checksStatus": "failure"
        }));
        for kind in [
            crate::theme::ThemeKind::EInk,
            crate::theme::ThemeKind::HighContrastDark,
            crate::theme::ThemeKind::PaseoDark,
        ] {
            let p = Palette::for_theme(kind);
            ctx.run_ui(egui::RawInput::default(), |ui| {
                paint_sidebar_mark(ui, &p, &pr, Pos2::new(20.0, 20.0), 14.0, p.surface_sidebar);
            })
            .drop_without_applying_deltas();
        }
    }
}
