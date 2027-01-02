//! Review idle workspaces without visiting them or changing their order.

use crate::display::{plural, relative_time};
use crate::icons::Icon;
use crate::navigate::{DAY, WEEK};
use crate::pane;
use crate::protocol::WorkspaceDescriptor;
use crate::state::{AppState, ConnectionState};
use crate::theme::{Palette, icon_px, identity_color, ui_font, ui_mono, ui_row};
use crate::ui::plugins::{list_card, opening_row};
use crate::ui::timeline::show_unconnected;
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, TextButton, Tone, badge, card, clicked_alone, empty_state, hairline, key_cap,
    lines_tooltip, muted, notice, page, page_header, paint_hairline, paint_icon, paint_meter, paint_path,
    paint_project_icon, paint_truncated_text, tool_chip, tooltip, tooltip_text,
};
use egui::{Align, CornerRadius, Key, Layout, Modifiers, Pos2, RichText, Sense, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;
use std::collections::HashSet;
use std::fmt::Write;

const KEEP: i64 = 90 * DAY;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Filter {
    #[default]
    All,
    Clean,
    Changed,
    Empty,
}

fn dirty(ws: &WorkspaceDescriptor) -> Option<bool> {
    // The line totals also include committed changes against the base branch.
    ws.git_runtime.as_ref()?.get("isDirty")?.as_bool()
}

impl Filter {
    fn matches(self, state: &AppState, id: &str) -> bool {
        match self {
            Self::All => true,
            Self::Clean => state.workspaces.get(id).and_then(dirty) == Some(false),
            Self::Changed => state.workspaces.get(id).and_then(dirty) == Some(true),
            Self::Empty => state.agents_in(id).is_empty(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Keep,
    Snooze,
    Archive,
    ArchiveMatching,
    Open,
    Skip,
    Previous,
    Undo,
    Jump(usize),
    Filter(Filter),
}

struct Decision {
    id: String,
    previous: Option<i64>,
    kept: bool,
}

#[derive(Default)]
pub struct Sweep {
    key: Option<(u64, u64, i64, u64, Filter)>,
    filter: Filter,
    left: usize,
    queue: Vec<(String, Option<i64>)>,
    at: usize,
    reveal: Option<String>,
    agent: Option<String>,
    undo: Vec<Decision>,
    kept: usize,
    archived: usize,
    pub(crate) bulk: super::bulk_archive::BulkArchive,
    pub(crate) confirming: Option<String>,
    pending: HashSet<String>,
    reset_scroll: bool,
    row_text: String,
}

impl Sweep {
    fn current(&self) -> Option<&str> {
        self.queue.get(self.at).map(|entry| entry.0.as_str())
    }

    fn reviewed(&self) -> usize {
        self.undo.len() + self.archived
    }

    pub(crate) fn answer_archive(&mut self, id: &str, yes: bool) {
        if let Some(id) = self.confirming.take_if(|asked| asked == id) && yes {
            self.pending.insert(id);
        }
    }

    /// Forces the quiet-workspace queue to rebuild on the next frame.
    pub(crate) fn refresh(&mut self) {
        self.key = None;
    }

    pub(crate) fn note_bulk_archived(&mut self, count: usize) {
        self.archived += count;
        self.refresh();
    }

    pub(crate) fn note_bulk_restored(&mut self, count: usize) {
        self.archived = self.archived.saturating_sub(count);
        self.refresh();
    }

    pub(crate) fn finish_archive(&mut self, id: &str, success: bool) {
        if self.pending.remove(id) && success {
            self.archived += 1;
        }
    }
}

fn refresh(state: &mut AppState) {
    let filter = state.sweep.filter;
    let minute = state.frame_now_secs.div_euclid(60);
    pane::changes_in(60 - state.frame_now_secs.rem_euclid(60));
    let key = (state.agents_version, state.workspaces_version, minute, state.sweep_version, filter);
    let rebuild = state.sweep.key != Some(key);
    if rebuild {
        let mut queue = state.quiet_workspaces();
        let left = queue.len();
        if filter != Filter::All {
            queue.retain(|(id, _)| filter.matches(state, id));
        }
        let sweep = &mut state.sweep;
        let reveal = sweep.reveal.take();
        let target = reveal.as_deref().or_else(|| sweep.current());
        // Keep the same card across live updates. A decision advances to its successor.
        let at = target.and_then(|id| queue.iter().position(|item| item.0 == id));
        let same_filter = sweep.key.is_some_and(|key| key.4 == filter);
        sweep.at = at.unwrap_or(if same_filter && sweep.at < queue.len() { sweep.at } else { 0 });
        sweep.left = left;
        sweep.queue = queue;
        sweep.key = Some(key);
    }
    if rebuild || state.sweep.reset_scroll {
        let agent = state.sweep.current().and_then(|id| {
            state.agents_in(id).iter().filter_map(|id| state.agents.get(id)).max_by_key(|a| a.updated_secs)
        });
        let agent = agent.map(|a| a.snapshot.id.clone());
        if let Some(id) = &agent {
            state.load_preview(id);
        }
        state.sweep.agent = agent;
    }
}

pub(crate) fn decide(state: &mut AppState, id: &str, decision: &str) -> bool {
    let action = match decision {
        "keep" => Action::Keep,
        "snooze" => Action::Snooze,
        "archive" => Action::Archive,
        "open_workspace" => Action::Open,
        _ => return false,
    };
    if state.sweep.confirming.is_some() || state.loss_question.is_some() {
        return false;
    }
    state.sweep.filter = Filter::All;
    refresh(state);
    let Some(at) = state.sweep.queue.iter().position(|item| item.0 == id) else {
        return false;
    };
    state.sweep.at = at;
    apply(state, action);
    true
}

fn apply(state: &mut AppState, action: Action) {
    let sweep = &mut state.sweep;
    match action {
        Action::Filter(filter) => sweep.filter = filter,
        Action::Undo => {
            let Some(last) = sweep.undo.pop() else { return };
            sweep.kept -= usize::from(last.kept);
            if let Some(until) = last.previous {
                state.sweep_later.insert(last.id.clone(), until);
            } else {
                state.sweep_later.remove(&last.id);
            }
            state.sweep_version = state.sweep_version.wrapping_add(1);
            if !state.sweep.filter.matches(state, &last.id) {
                state.sweep.filter = Filter::All;
            }
            state.sweep.reveal = Some(last.id);
        }
        _ if sweep.queue.is_empty() => return,
        Action::Jump(index) => sweep.at = index,
        Action::Skip => sweep.at = (sweep.at + 1) % sweep.queue.len(),
        Action::Previous => sweep.at = (sweep.at + sweep.queue.len() - 1) % sweep.queue.len(),
        Action::Keep | Action::Snooze => {
            let id = sweep.queue[sweep.at].0.clone();
            let previous = state.sweep_later.get(&id).copied();
            let kept = action == Action::Keep;
            sweep.kept += usize::from(kept);
            sweep.undo.push(Decision { id: id.clone(), previous, kept });
            state.put_off_sweep(id, if kept { KEEP } else { WEEK });
        }
        Action::ArchiveMatching => {
            let ids: Vec<_> = sweep.queue.iter().map(|(id, _)| id.clone()).collect();
            let preview = super::bulk_archive::Preview::new(state, ids);
            state.ask_to_archive_batch(preview);
        }
        Action::Archive => {
            let id = sweep.queue[sweep.at].0.clone();
            sweep.confirming = Some(id.clone());
            state.ask_to_archive_workspace(id);
            if state.loss_question.is_none() {
                state.sweep.confirming = None;
            }
        }
        Action::Open => state.select_workspace(state.sweep.queue[state.sweep.at].0.clone()),
    }
    state.sweep.reset_scroll = true;
    state.changes.pane(pane::Pane::Conversation);
}

fn shortcut(ui: &Ui, state: &AppState) -> Option<Action> {
    if state.command_center.open || state.switcher.is_some()
        || ui.ctx().text_edit_focused() || ui.ctx().memory(|m| m.top_modal_layer().is_some())
        || egui::Popup::is_any_open(ui.ctx())
    {
        return None;
    }
    ui.input_mut(|input| {
        let mut action = None;
        input.events.retain(|event| {
            let egui::Event::Key { key, pressed: true, repeat, modifiers: Modifiers::NONE, .. } = event else {
                return true;
            };
            let choice = match key {
                Key::K => Action::Keep,
                Key::S => Action::Snooze,
                Key::A => Action::Archive,
                Key::O => Action::Open,
                Key::N | Key::ArrowRight => Action::Skip,
                Key::P | Key::ArrowLeft => Action::Previous,
                Key::Z => Action::Undo,
                _ => return true,
            };
            if !repeat {
                action.get_or_insert(choice);
            }
            false
        });
        action
    })
}

pub fn show(ui: &mut Ui, state: &mut AppState) {
    refresh(state);
    let p = state.palette;
    let mut action = None;
    let mut row_text = std::mem::take(&mut state.sweep.row_text);
    page(ui, "sweep", 1120.0, |ui| {
        page_header(ui, &p, "Sweep", "Review workspaces quiet for at least a week.", |ui| {
            let connected = matches!(state.connection, ConnectionState::Connected(_));
            let can_archive_matching = state.sweep.queue.len() > 1 && !state.sweep.bulk.busy() && connected;
            let archive = TextButton::new(ButtonKind::Secondary, "Archive matching")
                .enabled(can_archive_matching)
                .show(ui, &p);
            if clicked_alone(&archive) {
                action = Some(Action::ArchiveMatching);
            }
            if can_archive_matching {
                tooltip(archive, &p, "Review and archive all matching workspaces", None);
            } else {
                let reason = if !connected {
                    "Connect to a daemon to archive workspaces"
                } else if state.sweep.bulk.busy() {
                    "Bulk archive is already in progress"
                } else {
                    "Requires at least two matching workspaces"
                };
                archive.on_disabled_hover_ui(|ui| tooltip_text(ui, &p, reason, None));
            }
            ui.add_space(4.0);
            let can_undo = !state.sweep.undo.is_empty();
            let undo_btn = TextButton::new(ButtonKind::Ghost, "Undo").icon(Icon::Undo2).enabled(can_undo);
            let undo_size = Vec2::new(
                undo_btn.width(ui) + 4.0 + super::widgets::badge_width(ui, "Z"),
                ui_row(CONTROL_HEIGHT),
            );
            ui.allocate_ui_with_layout(undo_size, Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let undo = undo_btn.show(ui, &p);
                if clicked_alone(&undo) {
                    action = Some(Action::Undo);
                }
                if can_undo {
                    tooltip(undo, &p, "Undo the last Keep or Snooze", None);
                } else {
                    undo.on_disabled_hover_ui(|ui| tooltip_text(ui, &p, "Nothing to undo yet", None));
                }
                key_cap(ui, &p, "Z");
            });
        });
        if state.sweep.left == 0 && show_unconnected(ui, state, &p) {
            return;
        }
        let sweep = &state.sweep;
        if sweep.left + sweep.reviewed() + sweep.pending.len() > 0 {
            progress(ui, &p, sweep);
        }
        if sweep.left == 0 {
            let (icon, title, detail) = if !sweep.pending.is_empty() {
                (Icon::Hourglass, "Archiving", "Waiting for the daemon to confirm.")
            } else if sweep.reviewed() > 0 {
                (Icon::CircleCheck, "All caught up!", "You've reviewed every quiet workspace.")
            } else {
                (Icon::CircleCheck, "Nothing to sweep", "Pinned workspaces never come here.")
            };
            empty_state(ui, &p, icon, title, detail, None);
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for (filter, label, tip) in [
                (Filter::All, "All", "All quiet workspaces"),
                (Filter::Clean, "Clean", "No uncommitted changes"),
                (Filter::Changed, "Has changes", "Uncommitted changes"),
                (Filter::Empty, "No agents", "Workspaces without agents"),
            ] {
                let btn = tool_chip(ui, &p, None, label, sweep.filter == filter, tip);
                if clicked_alone(&btn) {
                    action = Some(Action::Filter(filter));
                }
            }
        });
        ui.add_space(10.0);
        let Some(id) = sweep.current() else {
            if empty_state(ui, &p, Icon::ListFilter, "No matches", "Other quiet workspaces are still waiting.",
                Some(TextButton::new(ButtonKind::Secondary, "Show all"))) {
                action = Some(Action::Filter(Filter::All));
            }
            return;
        };
        let width = ui.available_width();
        let top = ui.next_widget_position();
        if width >= ui_row(900.0) && sweep.queue.len() > 1 {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 20.0;
                ui.vertical(|ui| {
                    ui.set_width((width * 0.6).floor());
                    workspace(ui, state, id, &mut action);
                });
                ui.vertical(|ui| up_next(ui, state, &mut action, &mut row_text, true));
            });
        } else {
            workspace(ui, state, id, &mut action);
            if sweep.queue.len() > 1 {
                ui.add_space(16.0);
                up_next(ui, state, &mut action, &mut row_text, false);
            }
        }
        if sweep.reset_scroll && top.y < ui.clip_rect().top() {
            let animation = if crate::motion::is_on() { ui.style().scroll_animation } else { egui::style::ScrollAnimation::none() };
            ui.scroll_to_rect_animation(egui::Rect::from_min_size(top, Vec2::ZERO), Some(Align::Min), animation);
        }
    });
    state.sweep.row_text = row_text;
    state.sweep.reset_scroll = false;
    if state.loss_question.is_none() && let Some(action) = action.or_else(|| shortcut(ui, state)) {
        apply(state, action);
        ui.ctx().request_repaint();
    }
}

fn progress(ui: &mut Ui, p: &Palette, sweep: &Sweep) {
    let reviewed = sweep.reviewed();
    let left = sweep.left + sweep.pending.len();
    let summary = RichText::new(format!("{reviewed} reviewed · {left} left"))
        .font(ui_font(Weight::SemiBold, 13.0))
        .color(p.foreground);
    let counts = muted(p, format!("{} kept · {} snoozed · {} archived", sweep.kept, sweep.undo.len().saturating_sub(sweep.kept), sweep.archived));
    if ui.available_width() < ui_row(410.0) {
        ui.label(summary);
        ui.label(counts);
    } else {
        ui.horizontal(|ui| {
            ui.label(summary);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(counts));
        });
    }
    let (track, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 7.0), Sense::hover());
    paint_meter(ui, p, track, reviewed as f32 / (reviewed + left) as f32, p.meter());
    ui.add_space(14.0);
}

fn project_icon(ui: &Ui, state: &AppState, ws: &WorkspaceDescriptor, center: Pos2, size: f32) {
    let image = ws.project_id.as_deref().and_then(|id| state.project_icon_for_project_id(id));
    let name = ws.effective_project_name();
    let fallback = (identity_color(name), crate::sidebar_tree::identity_initial(name));
    paint_project_icon(ui, center, size, image, fallback);
}

fn age(state: &AppState, touched: Option<i64>) -> String {
    touched.map_or_else(|| "Quiet".into(), |at| format!("{}d quiet", (state.frame_now_secs - at) / DAY))
}

fn workspace(ui: &mut Ui, state: &AppState, id: &str, action: &mut Option<Action>) {
    let p = &state.palette;
    let Some(ws) = state.workspaces.get(id) else {
        return;
    };
    card(ui, p, |ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        let icon_size = icon_px(38.0);
        let (head, slot) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(48.0).max(icon_size + 6.0)), Sense::hover());
        project_icon(ui, state, ws, head.left_center() + Vec2::new((icon_size * 0.5).max(20.0), 0.0), 38.0);
        let left = head.left() + icon_size + 14.0;
        let label = age(state, state.sweep.queue[state.sweep.at].1);
        let mut tags = ui.new_child(egui::UiBuilder::new().max_rect(head).layout(Layout::right_to_left(Align::Center)));
        let tag = badge(&mut tags, p, Tone::Accent, &label);
        let width = (tag.rect.left() - left - 8.0).max(0.0);
        let y = head.center().y;
        paint_truncated_text(ui.painter(), left, y - ui_row(10.0), width, ws.title_across_projects(),
            ui_font(Weight::SemiBold, 18.0), p.foreground);
        let subtitle = ws.name_beside_title();
        paint_truncated_text(ui.painter(), left, y + ui_row(12.0), width, subtitle,
            ui_font(Weight::Regular, 13.0), p.foreground_muted);
        if slot.hovered() {
            let mut tip = vec![(ws.title_across_projects().to_owned(), false)];
            if !subtitle.is_empty() {
                tip.push((subtitle.to_owned(), false));
            }
            lines_tooltip(slot, p, &tip);
        }

        ui.add_space(4.0);
        let (line, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(21.0)), Sense::hover());
        paint_icon(ui, Icon::Folder, line.left_center() + Vec2::new(8.0, 0.0), 14.0, p.foreground_muted);
        let host = match &state.connection {
            ConnectionState::Connected(info) if !info.hostname.is_empty() => info.hostname.as_str(),
            _ if state.is_local_host() => "Local",
            _ => "Remote",
        };
        let kind = if ws.is_worktree() { "worktree" } else { "directory" };
        let label = format!("{host} · {kind}");
        let text = ui_font(Weight::Regular, 12.0);
        let w = paint_truncated_text(ui.painter(), line.left() + 21.0, line.center().y, line.width() * 0.46,
            &label, text.clone(), p.foreground_muted);
        let start = line.left() + w + 32.0;
        paint_path(ui.painter(), start, line.center().y, (line.right() - start).max(0.0), ws.directory(), text, p.foreground_muted);
        tooltip(resp, p, ws.directory(), None);
        ui.horizontal_wrapped(|ui| {
            if let Some(branch) = ws.branch.as_deref().filter(|branch| !branch.is_empty()) {
                let font = ui_font(Weight::Medium, 12.0);
                let galley = super::widgets::cached_no_wrap_galley(ui.painter(), branch, font.clone(), p.foreground);
                let size = Vec2::new((galley.size().x + 36.0).ceil().min(ui.available_width()), ui_row(24.0));
                let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
                let fill = Tone::Neutral.badge_fill(p);
                if p.win2k {
                    ui.painter().rect(
                        rect,
                        CornerRadius::ZERO,
                        crate::win2k::FACE,
                        Stroke::new(1.0, crate::win2k::SHADOW),
                        StrokeKind::Inside,
                    );
                } else if p.macos9 || p.nextstep {
                    ui.painter().rect(
                        rect,
                        CornerRadius::ZERO,
                        fill,
                        Stroke::new(1.0, p.border),
                        StrokeKind::Inside,
                    );
                } else if let Some(g) = p.glass
                    && g.kind == crate::theme::GlassKind::LiquidGlass
                {
                    let r = (rect.height() * 0.5).round() as u8;
                    ui.painter().rect(
                        rect,
                        CornerRadius::same(r),
                        fill,
                        Stroke::new(1.0, g.bevel_outer),
                        StrokeKind::Inside,
                    );
                    super::glass::paint_top_specular_rim(
                        ui.painter(),
                        rect,
                        f32::from(r),
                        g.rim_top.gamma_multiply(0.70),
                    );
                } else {
                    let r = if p.winxp { 3 } else { 5 };
                    if p.high_contrast {
                        ui.painter().rect(
                            rect,
                            CornerRadius::same(r),
                            fill,
                            Stroke::new(1.0, p.border),
                            StrokeKind::Inside,
                        );
                    } else {
                        ui.painter().rect_filled(rect, CornerRadius::same(r), fill);
                    }
                    if let Some(g) = p.glass {
                        super::glass::paint_top_specular_rim(
                            ui.painter(),
                            rect,
                            f32::from(r),
                            g.rim_top.gamma_multiply(0.55),
                        );
                    }
                }
                paint_icon(ui, Icon::GitBranch, rect.left_center() + Vec2::new(14.0, 0.0), 14.0, p.foreground_muted);
                paint_truncated_text(ui.painter(), rect.left() + 26.0, rect.center().y, (rect.width() - 34.0).max(0.0), branch, font, p.foreground);
                tooltip(resp, p, branch, None);
            }
            let (status, tone, _) = git_status(ws);
            badge(ui, p, tone, status);
            if let Some(stat) = ws.diff_stat.filter(|s| s.additions > 0 || s.deletions > 0) {
                ui.add_space(4.0);
                ui.label(muted(p, "Diff"));
                ui.label(RichText::new(format!("+{}", stat.additions)).font(ui_mono(12.0)).color(p.diff_add_text));
                ui.label(RichText::new(format!("−{}", stat.deletions)).font(ui_mono(12.0)).color(p.diff_del_text));
            }
        });
        ui.add_space(6.0);
        hairline(ui, p);
        ui.add_space(6.0);
        signals(ui, state, ws);
        ui.add_space(6.0);
        hairline(ui, p);
        ui.add_space(6.0);
        actions(ui, p, state.sweep.queue.len() > 1, action);
    });
}

fn git_status(ws: &WorkspaceDescriptor) -> (&'static str, Tone, Icon) {
    match dirty(ws) {
        Some(true) => ("Uncommitted changes", Tone::Warning, Icon::TriangleAlert),
        Some(false) => ("Clean working tree", Tone::Success, Icon::CircleCheck),
        None => ("Git status unknown", Tone::Neutral, Icon::CircleQuestionMark),
    }
}

fn signals(ui: &mut Ui, state: &AppState, ws: &WorkspaceDescriptor) {
    let p = &state.palette;
    let changes = dirty(ws);
    let (_, tone, icon) = git_status(ws);
    let owned = ws.git_runtime.as_ref().and_then(|v| v["isPaseoOwnedWorktree"].as_bool()).unwrap_or(ws.is_worktree());
    let ahead = ws.git_runtime.as_ref().and_then(|v| v["aheadBehind"]["ahead"].as_u64());
    let message = match (owned, changes, ahead) {
        (false, _, _) if ws.workspace_kind == "local" => "Archiving leaves this directory on disk.",
        (false, _, _) => "Review the directory before archiving.",
        (_, Some(true), _) => "Archiving can delete your uncommitted work.",
        (_, None, _) => "Review this worktree before archiving. Its changes are unknown.",
        (_, _, Some(0)) => "No edits or commits ahead of the base branch.",
        (_, _, Some(_)) => "Review commits ahead of the base branch before archiving.",
        (_, _, None) => "No local edits. Check for unmerged commits before archiving.",
    };
    let caution = owned && (changes != Some(false) || ahead != Some(0));
    let (icon, tone) = if caution { (Icon::TriangleAlert, Tone::Warning) } else { (icon, tone) };
    notice(ui, p, icon, tone, message);
    ui.add_space(8.0);
    let agents = state.agents_in(&ws.id);
    ui.horizontal_wrapped(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(18.0, ui_row(20.0)), Sense::hover());
        paint_icon(ui, Icon::Bot, rect.center(), 16.0, p.foreground_muted);
        if agents.is_empty() {
            ui.label(muted(p, "No agents"));
        } else {
            ui.label(RichText::new(plural(agents.len(), "agent")).font(ui_font(Weight::SemiBold, 13.0)).color(p.foreground));
            // Only idle workspaces enter Sweep.
            badge(ui, p, Tone::Neutral, if agents.len() == 1 { "Idle" } else { "All idle" });
        }
    });
    if let Some(agent) = state.sweep.agent.as_ref().and_then(|id| state.agents.get(id)) {
        let a = &agent.snapshot;
        let mut detail = agent.updated_secs.map(|secs| relative_time(secs, state.frame_now_secs)).unwrap_or_default();
        if !detail.is_empty() && detail != "now" {
            detail.push_str(" ago");
        }
        let role = a.labels.as_ref().and_then(|labels| labels.get("role")).map(String::as_str);
        let model = a.model.as_deref().unwrap_or(&a.provider);
        for part in [role.or(a.current_mode_id.as_deref()), Some(model)].into_iter().flatten().filter(|s| !s.is_empty()) {
            if !detail.is_empty() {
                detail.push_str(" · ");
            }
            detail.push_str(part);
        }
        let (line, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(22.0)), Sense::hover());
        let w = paint_truncated_text(ui.painter(), line.left(), line.center().y, line.width() * 0.6, a.display_title(),
            ui_font(Weight::Medium, 13.0), p.foreground);
        paint_truncated_text(ui.painter(), line.left() + w + 10.0, line.center().y, (line.width() - w - 10.0).max(0.0),
            &detail, ui_font(Weight::Regular, 12.0), p.foreground_muted);
        if resp.hovered() {
            let mut lines = vec![(a.display_title().to_owned(), false)];
            if !detail.is_empty() {
                lines.push((detail, false));
            }
            lines_tooltip(resp, p, &lines);
        }
        let (body, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(56.0)), Sense::hover());
        super::switcher::paint_message(ui, p, body, state.agent_message(&a.id, 360, true));
    }
}

fn actions(ui: &mut Ui, p: &Palette, can_skip: bool, action: &mut Option<Action>) {
    use ButtonKind::{Danger, Ghost, Primary, Secondary};
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(12.0, 8.0);
        for (choice, label, key, icon, kind, tip) in [
            (Action::Keep, "Keep 90d", "K", Icon::Check, Primary, "Leave out of Sweep for 90 days"),
            (Action::Snooze, "Snooze 1w", "S", Icon::Clock, Secondary, "Return in one week"),
            (Action::Archive, "Archive", "A", Icon::Archive, Danger, "Review before archiving"),
            (Action::Open, "Open", "O", Icon::ExternalLink, Ghost, "Open this workspace"),
            (Action::Skip, "Skip", "N", Icon::ArrowRight, Ghost, "Browse with the left and right arrow keys"),
        ] {
            if choice == Action::Open && ui.available_rect_before_wrap().width() < ui_row(205.0) {
                ui.end_row();
            }
            let enabled = choice != Action::Skip || can_skip;
            let button = TextButton::new(kind, label).icon(icon).enabled(enabled);
            let size = Vec2::new(button.width(ui) + 4.0 + super::widgets::badge_width(ui, key), ui_row(CONTROL_HEIGHT));
            ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let btn = button.show(ui, p);
                if clicked_alone(&btn) {
                    *action = Some(choice);
                }
                if enabled {
                    tooltip(btn, p, tip, None);
                } else {
                    btn.on_disabled_hover_ui(|ui| {
                        tooltip_text(ui, p, "No other workspaces in this queue", None);
                    });
                }
                key_cap(ui, p, key);
            });
        }
    });
}

fn up_next(ui: &mut Ui, state: &AppState, action: &mut Option<Action>, text: &mut String, beside: bool) {
    let p = &state.palette;
    let sweep = &state.sweep;
    let count = sweep.queue.len() - 1;
    list_card(ui, p, |ui| {
        let head = Vec2::new(ui.available_width(), ui_row(42.0));
        ui.allocate_ui_with_layout(head, Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add_space(14.0);
            ui.label(RichText::new("Up next").font(ui_font(Weight::SemiBold, 14.0)).color(p.foreground));
            badge(ui, p, Tone::Neutral, &count.to_string());
        });
        hairline(ui, p);
        let height = ui_row(56.0);
        let card_bottom = if p.win2k || p.macos9 || p.nextstep {
            0
        } else if p.winxp {
            3
        } else {
            7
        };
        let mut rows = |ui: &mut Ui| {
            let size = Vec2::new(ui.available_width(), height * count as f32);
            let (block, _) = ui.allocate_exact_size(size, Sense::hover());
            let clip = ui.clip_rect();
            let first = ((clip.top() - block.top()) / height).floor().max(0.0) as usize;
            let end = ((clip.bottom() - block.top()) / height).ceil().max(0.0) as usize;
            for n in first..end.min(count) {
                let index = (sweep.at + 1 + n) % sweep.queue.len();
                let (id, touched) = &sweep.queue[index];
                let Some(ws) = state.workspaces.get(id) else {
                    continue;
                };
                let top = block.top() + height * n as f32;
                let row = egui::Rect::from_x_y_ranges(block.x_range(), top..=top + height);
                if n > 0 {
                    paint_hairline(ui, p, row);
                }
                let name = ws.title_across_projects();
                let (status, color) = match dirty(ws) {
                    Some(false) => ("Clean", p.status_success),
                    Some(true) => ("Changes", p.status_warning),
                    None => ("Unknown", p.foreground_muted),
                };
                let agents_count = state.agents_in(id).len();
                text.clear();
                write!(text, "Review {name}, {status}, ").unwrap();
                let start = text.len();
                if let Some(at) = touched {
                    write!(text, "{}d quiet · ", (state.frame_now_secs - at) / DAY).unwrap();
                }
                match agents_count {
                    0 => text.push_str("No agents"),
                    1 => text.push_str("1 agent"),
                    n => write!(text, "{n} agents").unwrap(),
                }
                let bottom = if n + 1 == count { card_bottom } else { 0 };
                let radius = CornerRadius { nw: 0, ne: 0, sw: bottom, se: bottom };
                let resp = opening_row(ui, p, row, ui.scope_id().with(id), text, radius);
                let detail = &text[start..];
                if clicked_alone(&resp) {
                    *action = Some(Action::Jump(index));
                }
                if resp.hovered() {
                    lines_tooltip(resp, p, &[(name.to_owned(), false), (format!("{status} · {detail}"), false)]);
                }
                project_icon(ui, state, ws, row.left_center() + Vec2::new(26.0, 0.0), 26.0);
                let x = row.left() + 50.0;
                let y = row.center().y;
                let width = (row.right() - x - 30.0).max(0.0);
                paint_truncated_text(ui.painter(), x, y - ui_row(10.0), width, name, ui_font(Weight::Medium, 13.0), p.foreground);
                let font = ui_font(Weight::Regular, 12.0);
                let w = paint_truncated_text(ui.painter(), x, y + ui_row(10.0), width, status, font.clone(),
                    p.status_text(color, p.surface1));
                paint_truncated_text(ui.painter(), x + w + 10.0, y + ui_row(10.0), (width - w - 10.0).max(0.0),
                    detail, font, p.foreground_muted);
            }
        };
        if beside {
            let room = (ui.available_height() / height).floor().clamp(3.0, 12.0) * height;
            let mut area = egui::ScrollArea::vertical().id_salt("sweep_queue")
                .max_height(room).min_scrolled_height(room).auto_shrink([false, true]);
            if sweep.reset_scroll {
                area = area.vertical_scroll_offset(0.0);
            }
            let output = area.show(ui, rows);
            if output.content_size.y > output.inner_rect.height() {
                pane::wheel(output.inner_rect, [false, true]);
            }
        } else {
            rows(ui);
        }
    });
}

#[cfg(test)]
mod tests;
