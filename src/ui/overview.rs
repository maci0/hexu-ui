//! A card with the workspace's changes, the context used, the tasks and the subagents of the agent
//! on screen. The conversation makes room for it. In a view too narrow for that it stays closed until
//! it is asked for, and then floats at the top right.

use crate::compaction;
use crate::config::ContentWidthPreset;
use crate::display::{as_sentence, format_compact_count, format_duration_secs, relative_time};
use crate::icons::Icon;
use crate::pane::{self, Pane};
use crate::protocol::{AgentProgress, AgentSnapshot, AgentUsage};
use crate::session::kept_scroll;
use crate::state::{ActiveView, AgentGoal, AppState, ExplorerTab, GoalCommand, GoalPhase};
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::composer::{changed_lines, conversation_column, latest_todos, usage_tone};
use crate::ui::notifications::{note_galley, plain_markdown_text};
use crate::ui::subagents::{
    ARCHIVE_FINISHED, Link, child_row, provider_child_row_indented,
};
use crate::ui::timeline::{paint_diff_stats, show_todo_items};
use crate::ui::widgets::{
    FxHasher, IconButton, Tone, cached_no_wrap_galley, menu_row_height, menu_separator,
    open_question, paint_cached_text, paint_hover, paint_icon, paint_meter, paint_meter_mark,
    paint_truncated_text, row_galley_top, tooltip, truncated_galley,
};
use crate::win2k;
use egui::{Align2, CornerRadius, Pos2, Rect, Sense, Stroke, Ui, Vec2, WidgetInfo};
use fastframe_fonts::Weight;
use std::hash::{Hash, Hasher};
use std::time::Duration;

const WIDTH: f32 = 272.0;
const MARGIN: f32 = 12.0;
/// Room for the conversation at the left of a card.
const MIN_BESIDE: f32 = 64.0;
/// A compaction that is further away is only marked on the bar.
const SOON: Duration = Duration::from_secs(3600);
/// Tasks and subagents listed at once.
const LISTED: usize = 6;

/// Between the card and the right edge of the conversation, whose scroll bar takes room in the
/// classic Windows themes.
fn right_margin() -> f32 {
    if win2k::scroll_bar_room() > 0.0 { win2k::SCROLL_BAR + 4.0 } else { MARGIN }
}

/// What the card takes off the right of the conversation.
pub fn space() -> f32 {
    MARGIN + WIDTH + right_margin()
}

/// True if the card fits in conversation viewport `width`, beside the text or over it.
pub fn fits(width: f32) -> bool {
    width >= space() + MIN_BESIDE
}

/// True if the card covers a part of the conversation in viewport `width`.
fn floats(preset: ContentWidthPreset, width: f32) -> bool {
    let (left, column) = conversation_column(preset, width, true);
    left + column > width - space()
}

/// Takes the width of the conversation on screen. A card that was opened over it closes once there is
/// room beside it.
pub fn fit(state: &mut AppState, width: f32) {
    state.overview_floats = floats(state.config.content_width, width);
    state.overview_over &= state.overview_floats;
}

/// True if the card is open, over the conversation or beside it.
pub fn is_open(state: &AppState) -> bool {
    if state.overview_floats { state.overview_over } else { state.config.show_overview }
}

pub fn set_open(state: &mut AppState, open: bool) {
    if state.overview_floats {
        state.overview_over = open;
    } else {
        state.config.show_overview = open;
        state.config.save();
    }
}

/// True if card is visible at `width`.
pub fn is_shown(state: &AppState, width: f32) -> bool {
    let selected = state.selected_agent_id.as_ref();
    let open = if floats(state.config.content_width, width) { state.overview_over } else { state.config.show_overview };
    open && state.active_view == ActiveView::Conversation
        && state.block_details.is_none()
        && selected.is_some_and(|id| state.agents.contains_key(id))
        && fits(width)
}

enum Action {
    Close,
    ClearProgress,
    GoalCommand(GoalCommand),
    ClearGoal,
    Explorer(ExplorerTab),
    Browser,
    Desktop,
    Link(Link),
}

fn card_id() -> egui::Id {
    egui::Id::unique("overview_card")
}

/// Where the card may be in `view`, down to its longest.
fn card_area(view: Rect) -> Rect {
    let at = Pos2::new(view.right() - right_margin() - WIDTH, view.top() + MARGIN);
    Rect::from_min_size(at, Vec2::new(WIDTH, (view.height() - 2.0 * MARGIN).max(0.0)))
}

/// Takes the wheel while it turns over a card that scrolls, as the conversation is drawn first. The
/// caller gives it back before it draws the card.
pub fn hold_wheel(ui: &Ui, view: Rect) -> Vec2 {
    let scrolls = ui.data(|d| d.get_temp::<bool>(card_id().with("scrolls"))) == Some(true);
    if scrolls && ui.rect_contains_pointer(card_area(view)) {
        ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta))
    } else {
        Vec2::ZERO
    }
}

/// Draws card at top-right of `view`, beside the conversation or floating over it.
pub fn show_overview(ui: &mut Ui, state: &mut AppState, view: Rect) {
    let Some(agent_id) = state.selected_agent_id.clone() else {
        return;
    };
    let p = state.palette;
    let floating = floats(state.config.content_width, view.width());
    let area = card_area(view);
    let mut action = None;
    // The conversation is painted in each frame while it scrolls, and the card stays where it is.
    let id = card_id();
    let height_id = id.with("height");
    let prev_height = ui.data(|d| d.get_temp::<f32>(height_id)).unwrap_or(0.0);
    let mut key = FxHasher::default();
    agent_id.hash(&mut key);
    floating.hash(&mut key);
    prev_height.to_bits().hash(&mut key);
    state.agent_goal(&agent_id).hash(&mut key);
    let part = pane::Part { place: area, key: key.finish(), ..pane::Part::new(Pane::Conversation, id) };
    pane::area(ui, part, |ui| {
        let ui = &mut ui.new_child(egui::UiBuilder::new().id_salt(id).max_rect(area));
        // Catch clicks, drags, and hovers behind the card's controls so interactions never reach
        // conversation items underneath.
        if prev_height > 0.0 {
            let backdrop = Rect::from_min_size(area.min, Vec2::new(WIDTH, prev_height.min(area.height())));
            ui.interact(backdrop, id.with("backdrop"), Sense::click_and_drag());
        }
        let shadow = if floating {
            ui.visuals().popup_shadow
        } else if ui.visuals().window_shadow == egui::Shadow::NONE {
            egui::Shadow::NONE
        } else {
            egui::Shadow {
                offset: [0, 4],
                blur: 18,
                spread: 0,
                color: ui.visuals().window_shadow.color.gamma_multiply(0.55),
            }
        };
        let corner_radius = if p.macos9 || p.win2k || p.nextstep {
            CornerRadius::ZERO
        } else if p.winxp {
            CornerRadius::same(4)
        } else {
            CornerRadius::same(12)
        };
        let frame = egui::Frame::new()
            .fill(p.surface1)
            .stroke(ui.visuals().window_stroke)
            // The arrow of a scroll bar would cross a rounder corner.
            .corner_radius(corner_radius)
            .shadow(p.shadow(shadow))
            // A scroll bar is painted in the space on the right.
            .inner_margin(egui::Margin { right: 0, ..egui::Margin::same(6) })
            .show(ui, |ui| {
                ui.set_width(WIDTH - 6.0);
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let scroll = egui::ScrollArea::vertical().max_height(ui.available_height()).auto_shrink([false, true]);
                let scroll = kept_scroll(ui, &format!("overview/{agent_id}"), scroll, |ui, scroll| {
                    scroll.show(ui, |ui| {
                        ui.set_max_width(ui.available_width().min(WIDTH - 12.0));
                        show_sections(ui, state, &p, &agent_id, &mut action);
                    })
                });
                let scrolls = scroll.content_size.y > scroll.inner_rect.height() + 0.5;
                ui.data_mut(|d| d.insert_temp(id.with("scrolls"), scrolls));
            });
        if let Some(g) = p.glass {
            super::glass::paint_glass_overlay_chrome(
                ui.painter(),
                frame.response.rect,
                f32::from(corner_radius.nw),
                g,
                0.90,
            );
        }
        let measured = frame.response.rect.height();
        if (measured - prev_height).abs() > 0.5 {
            ui.data_mut(|d| d.insert_temp(height_id, measured));
            ui.ctx().request_discard("overview card resized");
        }
    });
    if floating
        && !state.command_center.open
        && state.switcher.is_none()
        && !state.find.open
        && open_question(ui.ctx()).is_none()
        && !egui::Popup::is_any_open(ui.ctx())
        && ui.ctx().memory(|m| m.top_modal_layer().is_none())
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        action = Some(Action::Close);
    }
    if floating && matches!(action, Some(Action::Explorer(_) | Action::Browser | Action::Desktop | Action::Link(Link::Open(_)))) {
        // What it leads to would stay covered.
        state.overview_over = false;
    }
    match action {
        Some(Action::Close) => {
            if floating {
                state.overview_over = false;
            } else {
                set_open(state, false);
            }
        }
        Some(Action::ClearProgress) => state.clear_agent_progress(&agent_id),
        Some(Action::GoalCommand(cmd)) => {
            state.send_goal_command(&agent_id, cmd);
        }
        Some(Action::ClearGoal) => state.request_clear_goal(&agent_id),
        Some(Action::Explorer(tab)) => {
            state.focus_mode = false;
            state.show_right_explorer = true;
            state.explorer.active_tab = tab;
            state.sync_explorer_for_selected();
        }
        Some(Action::Browser) => state.open_browser_view(),
        Some(Action::Desktop) => state.open_cua_tab(),
        Some(Action::Link(Link::Open(id))) => state.select_agent(id),
        Some(Action::Link(Link::Detach(id))) => state.detach_confirm_agent = Some(id),
        Some(Action::Link(Link::Archive(id))) => state.ask_to_archive_agent(id),
        Some(Action::Link(Link::ArchiveFinished(id))) => state.archive_finished_subagents(&id),
        Some(Action::Link(Link::OpenProvider { parent_id, id })) => {
            state.open_provider_subagent(parent_id, id);
        }
        Some(Action::Link(Link::ArchiveProvider { parent_id, id })) => {
            state.archive_provider_subagent(parent_id, id);
        }
        None => {}
    }
}

fn show_sections(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    agent_id: &str,
    action: &mut Option<Action>,
) {
    let head = heading(ui, p, "Overview", "");
    let close_at = Pos2::new(head.right() - 12.0, head.center().y);
    let close = IconButton::new(Icon::X, "Hide overview").small();
    if close.show_at(ui, p, close_at, ui.scope_id().with("close")).clicked() {
        *action = Some(Action::Close);
    }
    for (icon, label, tab) in [
        (Icon::FileDiff, "Changes", ExplorerTab::Changes),
        (Icon::Folder, "Files", ExplorerTab::Files),
        (Icon::HardDrive, "Disk", ExplorerTab::Disk),
        (Icon::Cpu, "Processes", ExplorerTab::Processes),
    ] {
        let stats = if tab == ExplorerTab::Changes { changed_lines(state) } else { (0, 0) };
        if link_row(ui, p, icon, label, stats) {
            *action = Some(Action::Explorer(tab));
        }
    }

    if link_row(ui, p, Icon::Globe, "Browser", (0, 0)) {
        *action = Some(Action::Browser);
    }
    if state.cua_available() || state.cua_is_remote_host() {
        let label = state.cua_tab_title();
        if link_row(ui, p, Icon::Monitor, &label, (0, 0)) {
            *action = Some(Action::Desktop);
        }
    }

    if let Some(goal) = state.agent_goal(agent_id) {
        menu_separator(ui, p);
        show_goal_section(ui, p, &goal, action);
    }

    let agent = state.agents.get(agent_id).map(|a| &a.snapshot);
    if let Some(agent) = agent
        && let Some((used, most)) = agent.last_usage.as_ref().and_then(context_use)
    {
        menu_separator(ui, p);
        let share = used as f32 / most as f32;
        let soon = state.compacting.time_left(agent).filter(|left| *left < SOON);
        let mut figure = format!("{:.0}%", share * 100.0);
        if let Some(left) = soon {
            let minutes = (left.as_secs() / 60).max(1).cast_signed();
            figure = format!("compacts in ~{} \u{b7} {figure}", format_duration_secs(minutes * 60));
        }
        let rect = heading(ui, p, "Context", &figure);
        let tone = usage_tone(f64::from(compaction::fullness(agent).unwrap_or(share)) * 100.0);
        let color = tone.map_or(p.meter(), |tone| tone.fill(p));
        let bar = meter(ui, p, share, color);
        let tokens = |count: u64| format_compact_count(usize::try_from(count).unwrap_or(usize::MAX));
        let mut tip = format!("{} of {} tokens in the context window", tokens(used), tokens(most));
        if let Some(at) = compaction::mark(agent) {
            paint_meter_mark(ui.painter(), p, bar, at);
        }
        if let Some(point) = compaction::point(agent) {
            tip += ". ";
            tip += &point.describe(used, tokens);
        }
        let resp = ui.interact(rect.union(bar), ui.scope_id().with("context"), Sense::hover());
        tooltip(resp, p, &tip, None);
    }

    if let Some(progress) = agent.and_then(AgentSnapshot::progress) {
        menu_separator(ui, p);
        let pct = format!("{}%", progress.percent);
        let clear_id = ui.scope_id().with("clear_progress");
        let size = Vec2::new(ui.available_width(), ui_row(26.0));
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let font = ui_font(Weight::Medium, 12.0);
        let cy = rect.center().y;
        let pct_galley = cached_no_wrap_galley(ui.painter(), &pct, font.clone(), p.foreground_extra_muted);
        let pct_w = pct_galley.size().x;
        let right_pct = Pos2::new(rect.right() - 26.0, cy);
        ui.painter().galley(
            Pos2::new(right_pct.x - pct_w, row_galley_top(ui.painter(), cy, &pct_galley)),
            pct_galley,
            p.foreground_extra_muted,
        );
        let title_room = (right_pct.x - pct_w - 8.0 - (rect.left() + 8.0)).max(0.0);
        paint_truncated_text(ui.painter(), rect.left() + 8.0, cy, title_room, "Progress", font, p.foreground_muted);
        let clear_at = Pos2::new(rect.right() - 12.0, cy);
        if IconButton::new(Icon::X, "Clear progress")
            .small()
            .show_at(ui, p, clear_at, clear_id)
            .clicked()
        {
            *action = Some(Action::ClearProgress);
        }
        let share = (f32::from(progress.percent) / 100.0).clamp(0.0, 1.0);
        let color = if progress.percent >= 100 { p.status_success } else { p.meter() };
        let bar = meter(ui, p, share, color);
        let header_tip_rect = Rect::from_min_max(rect.min, Pos2::new((rect.right() - 24.0).max(rect.left()), rect.bottom()));
        let mut body_tip_rect = bar;
        if let Some(status) = progress.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let status_resp = egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(8, 2))
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(status)
                                .font(ui_font(Weight::Regular, 12.0))
                                .color(p.foreground_muted),
                        )
                        .wrap(),
                    );
                })
                .response;
            body_tip_rect = body_tip_rect.union(status_resp.rect);
        }
        let tip = progress_tooltip(&progress, state.frame_now_secs);
        let header_resp = ui.interact(header_tip_rect, ui.scope_id().with("progress_header"), Sense::hover());
        tooltip(header_resp, p, &tip, None);
        let body_resp = ui.interact(body_tip_rect, ui.scope_id().with("progress"), Sense::hover());
        tooltip(body_resp, p, &tip, None);
    }

    if let Some(items) = latest_todos(state, agent_id)
        && !items.is_empty()
    {
        menu_separator(ui, p);
        let done = items.iter().filter(|t| t.is_done()).count();
        heading(ui, p, "Tasks", &format!("{done}/{}", items.len()));
        meter(ui, p, done as f32 / items.len() as f32, p.meter());
        // Start at last completed task so active task stays visible.
        let next = items.iter().position(|t| !t.is_done()).unwrap_or(items.len());
        let start = next.saturating_sub(1).min(items.len().saturating_sub(LISTED));
        let shown = &items[start..(start + LISTED).min(items.len())];
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(8, 2))
            .show(ui, |ui| show_todo_items(ui, p, shown, 14.0));
        more(ui, p, items.len() - shown.len());
    }

    let children = state.subagents.of(agent_id);
    let provider_children = state.provider_subagents_of(agent_id);
    let total_children = children.len() + provider_children.len();
    if total_children > 0 {
        menu_separator(ui, p);
        heading(ui, p, "Subagents", &total_children.to_string());
        if let Some(swarm_title) = crate::subagents::swarm_title_of(provider_children) {
            let size = Vec2::new(ui.available_width(), ui_row(20.0));
            let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
            let swarm_heading = format!("Swarm: {swarm_title}");
            let room = (rect.width() - 16.0).max(0.0);
            let galley = truncated_galley(
                ui.painter(),
                &swarm_heading,
                ui_font(Weight::Medium, 11.0),
                p.foreground_muted,
                room,
            );
            let elided = galley.elided;
            if room > 8.0 {
                let top = row_galley_top(ui.painter(), rect.center().y, &galley);
                ui.painter().galley(Pos2::new(rect.left() + 8.0, top), galley, p.foreground_muted);
            }
            if elided {
                tooltip(resp, p, &swarm_heading, None);
            }
        }
        let mut shown = 0;
        // The newest are at the end.
        for id in children.iter().rev() {
            if shown >= LISTED {
                break;
            }
            if let Some(link) = child_row(ui, state, p, id) {
                *action = Some(Action::Link(link));
            }
            shown += 1;
        }
        for (depth, desc) in crate::subagents::order_provider_subagents_tree(provider_children) {
            if shown >= LISTED {
                break;
            }
            if let Some(link) = provider_child_row_indented(ui, state, p, desc, depth) {
                *action = Some(Action::Link(link));
            }
            shown += 1;
        }
        let omitted = total_children.saturating_sub(shown);
        if omitted > 0 {
            if link_row(ui, p, Icon::Bot, &format!("{omitted} more in Explorer"), (0, 0)) {
                *action = Some(Action::Explorer(ExplorerTab::Subagents));
            }
        } else {
            let label = if total_children == 1 { "Inspect subagent" } else { "Inspect all subagents" };
            if link_row(ui, p, Icon::Bot, label, (0, 0)) {
                *action = Some(Action::Explorer(ExplorerTab::Subagents));
            }
        }
        // Place last so its appearance doesn't move rows above.
        if state.has_finished_subagents(agent_id)
            && link_row(ui, p, Icon::Archive, ARCHIVE_FINISHED, (0, 0))
        {
            *action = Some(Action::Link(Link::ArchiveFinished(agent_id.to_owned())));
        }
    }
}

/// Context `(used, window)` once agent reports both.
fn context_use(usage: &AgentUsage) -> Option<(u64, u64)> {
    let most = usage.context_window_max_tokens.filter(|most| *most > 0)?;
    Some((usage.context_window_used_tokens?.min(most), most))
}

fn goal_section_visuals(phase: &GoalPhase) -> (Icon, Tone) {
    match phase {
        GoalPhase::Active => (Icon::Target, Tone::Accent),
        GoalPhase::Paused => (Icon::CirclePause, Tone::Warning),
        GoalPhase::Blocked { .. } => (Icon::TriangleAlert, Tone::Danger),
        GoalPhase::Met => (Icon::CircleCheck, Tone::Success),
    }
}

fn goal_tooltip(goal: &AgentGoal) -> String {
    let mut tip = goal.status_label().to_owned();
    for text in [as_sentence(goal.blocked_reason().unwrap_or_default()).as_str(), goal.objective.trim()] {
        if !text.is_empty() {
            tip += "\n";
            tip += &plain_markdown_text(text);
        }
    }
    tip
}

fn show_goal_section(ui: &mut Ui, p: &Palette, goal: &AgentGoal, action: &mut Option<Action>) {
    let (icon, tone) = goal_section_visuals(&goal.phase);
    let accent = tone.fill(p);
    let fill = if p.win2k {
        win2k::INFO
    } else if p.winxp {
        crate::winxp::INFO
    } else {
        p.surface1.blend(accent.gamma_multiply(if p.dark { 0.12 } else { 0.09 }))
    };
    let border = if p.win2k {
        p.border
    } else if p.winxp {
        crate::winxp::BORDER
    } else {
        p.surface1.blend(accent.gamma_multiply(if p.dark { 0.32 } else { 0.28 }))
    };
    let radius = if p.macos9 || p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(7)
    };
    let status_ink = p.status_text(tone.color(p), fill);

    let outer = egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(0, 4))
        .show(ui, |ui| {
            let card_w = ui.available_width();
            let card = egui::Frame::new()
                .fill(fill)
                .stroke(Stroke::new(1.0, border))
                .corner_radius(radius)
                // With the border, in line with the rows above.
                .inner_margin(egui::Margin::symmetric(7, 6))
                .show(ui, |ui| {
                    ui.set_width((card_w - 16.0).max(0.0));
                    ui.spacing_mut().item_spacing.y = 2.0;

                    let header_h = ui_row(24.0);
                    let (header, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), header_h),
                        Sense::hover(),
                    );
                    let cy = header.center().y;
                    paint_icon(ui, icon, Pos2::new(header.left() + 7.0, cy), 14.0, status_ink);

                    let has_toggle = !matches!(goal.phase, GoalPhase::Met);
                    let controls_w = if has_toggle { 44.0 } else { 22.0 };
                    let label_left = header.left() + 22.0;
                    let label_w = (header.right() - controls_w - label_left).max(0.0);
                    paint_truncated_text(
                        ui.painter(),
                        label_left,
                        cy,
                        label_w,
                        goal.status_label(),
                        ui_font(Weight::Medium, 12.0),
                        status_ink,
                    );

                    // Action buttons on the right.
                    let clear_at = Pos2::new(header.right() - 9.0, cy);
                    if has_toggle {
                        let toggle_at = Pos2::new(header.right() - 31.0, cy);
                        let (toggle_icon, toggle_tip, toggle_cmd) = match goal.phase {
                            GoalPhase::Active => (Icon::Pause, "Pause goal", GoalCommand::Pause),
                            GoalPhase::Paused | GoalPhase::Blocked { .. } => {
                                (Icon::Play, "Resume goal", GoalCommand::Resume)
                            }
                            GoalPhase::Met => unreachable!(),
                        };
                        if IconButton::new(toggle_icon, toggle_tip)
                            .tiny()
                            .show_at(ui, p, toggle_at, ui.scope_id().with("goal_toggle"))
                            .clicked()
                        {
                            *action = Some(Action::GoalCommand(toggle_cmd));
                        }
                    }
                    let mut clear_btn = IconButton::new(Icon::X, "Clear goal").tiny();
                    if goal.needs_clear_confirmation() {
                        clear_btn = clear_btn.danger();
                    }
                    if clear_btn
                        .show_at(ui, p, clear_at, ui.scope_id().with("goal_clear"))
                        .clicked()
                    {
                        *action = Some(Action::ClearGoal);
                    }

                    // Hover zone covers header text (excluding buttons) and preview lines below.
                    let mut hover_rect = Rect::from_min_max(
                        header.min,
                        Pos2::new((header.right() - controls_w).max(header.left()), header.bottom()),
                    );

                    let reason = as_sentence(goal.blocked_reason().unwrap_or_default());
                    let objective_ink = p.status_text(p.foreground_muted, fill);
                    let lines = [
                        (reason.as_str(), status_ink),
                        (goal.objective.trim(), objective_ink),
                    ];
                    for (text, color) in lines {
                        if text.is_empty() {
                            continue;
                        }
                        let size = Vec2::new(ui.available_width(), ui_row(18.0));
                        let (line, _) = ui.allocate_exact_size(size, Sense::hover());
                        if let Some(galley) =
                            note_galley(ui, p, text, Weight::Regular, 12.0, color, line.width(), 1)
                        {
                            let top = row_galley_top(ui.painter(), line.center().y, &galley);
                            ui.painter().galley(Pos2::new(line.left(), top), galley, color);
                        }
                        hover_rect = hover_rect.union(line);
                    }

                    hover_rect
                });
            card.inner
        });

    let tip = goal_tooltip(goal);
    let resp = ui.interact(outer.inner, ui.scope_id().with("goal_indicator"), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Group, true, tip.clone()));
    tooltip(resp, p, &tip, None);
}

fn progress_tooltip(progress: &AgentProgress, now_secs: i64) -> String {
    let mut tip = match progress.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(status) => format!("{status}: {}%", progress.percent),
        None => format!("{}% complete", progress.percent),
    };
    if let Some(secs) = progress
        .updated_at
        .as_deref()
        .and_then(|ts| ts.parse::<jiff::Timestamp>().ok())
        .map(jiff::Timestamp::as_second)
    {
        let ago = relative_time(secs, now_secs);
        if ago == "now" {
            tip += "\nUpdated just now";
        } else {
            tip += &format!("\nUpdated {ago} ago");
        }
    }
    tip
}

fn heading(ui: &mut Ui, p: &Palette, title: &str, figure: &str) -> Rect {
    let size = Vec2::new(ui.available_width(), ui_row(26.0));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let font = ui_font(Weight::Medium, 12.0);
    let painter = ui.painter();
    let cy = rect.center().y;
    let inner = (rect.width() - 16.0).max(0.0);
    let figure_w = if figure.is_empty() {
        0.0
    } else {
        let title_nat = cached_no_wrap_galley(painter, title, font.clone(), p.foreground_muted).size().x;
        let min_title = title_nat.min(inner * 0.45);
        let figure_room = (inner - min_title - 8.0).max(0.0);
        let fig = truncated_galley(painter, figure, font.clone(), p.foreground_extra_muted, figure_room);
        let w = fig.size().x;
        let pos = Pos2::new(rect.right() - 8.0 - w, row_galley_top(painter, cy, &fig));
        painter.galley(pos, fig, p.foreground_extra_muted);
        w + 8.0
    };
    let title_room = (inner - figure_w).max(0.0);
    paint_truncated_text(painter, rect.left() + 8.0, cy, title_room, title, font, p.foreground_muted);
    rect
}

/// Returns where the bar is.
fn meter(ui: &mut Ui, p: &Palette, share: f32, color: egui::Color32) -> Rect {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 10.0), Sense::hover());
    let bar = Rect::from_min_size(
        Pos2::new(rect.left() + 8.0, rect.top() + 1.0),
        Vec2::new(rect.width() - 16.0, 4.0),
    );
    paint_meter(ui, p, bar, share, color);
    bar
}

/// Omitted entry count.
fn more(ui: &mut Ui, p: &Palette, count: usize) {
    if count > 0 {
        let size = Vec2::new(ui.available_width(), ui_row(20.0));
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let at = Pos2::new(rect.left() + 8.0, rect.center().y);
        let font = ui_font(Weight::Regular, 12.0);
        let text = format!("{count} more");
        paint_cached_text(
            ui.painter(),
            at,
            Align2::LEFT_CENTER,
            text,
            font,
            p.foreground_extra_muted,
        );
    }
}

fn link_row(ui: &mut Ui, p: &Palette, icon: Icon, label: &str, stats: (usize, usize)) -> bool {
    let has_changes = stats != (0, 0);
    let strip_space = if has_changes { 10.0 } else { 0.0 };
    let size = Vec2::new(ui.available_width(), menu_row_height() + strip_space);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    crate::render_cache::record_widget(&resp);
    let hot = resp.hovered() || resp.has_focus();
    let radius = if p.macos9 || p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(3)
    } else {
        CornerRadius::same(5)
    };
    paint_hover(ui, p, resp.id, rect, radius, hot);
    if resp.has_focus() {
        ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, p.border_focus), egui::StrokeKind::Inside);
    }
    let cy = rect.center().y - strip_space * 0.5;
    let color = if hot { p.foreground } else { p.foreground_muted };
    paint_icon(ui, icon, Pos2::new(rect.left() + 15.0, cy), 14.0, color);
    let right = rect.right() - 8.0;
    let taken = paint_diff_stats(ui, p, right, cy, stats);
    let left = rect.left() + 30.0;
    let font = ui_font(Weight::Regular, 13.0);
    let room = (right - taken - left).max(0.0);
    let galley = truncated_galley(ui.painter(), label, font, p.foreground, room);
    let elided = galley.elided;
    if room > 8.0 {
        let top = row_galley_top(ui.painter(), cy, &galley);
        ui.painter().galley(Pos2::new(left, top), galley, p.foreground);
    }
    if has_changes {
        let strip = Rect::from_min_max(
            Pos2::new(rect.left() + 8.0, rect.bottom() - 10.0),
            Pos2::new(right, rect.bottom() - 6.0),
        );
        paint_change_strip(ui, p, strip, stats);
    }
    resp.widget_info(|| {
        let label = if has_changes {
            format!("{label}, {} lines added, {} lines removed", stats.0, stats.1)
        } else {
            label.to_owned()
        };
        WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label)
    });
    if elided {
        tooltip(resp, p, label, None).clicked()
    } else {
        resp.clicked()
    }
}

fn paint_change_strip(ui: &Ui, p: &Palette, rect: Rect, (added, removed): (usize, usize)) {
    let painter = ui.painter();
    let radius = if p.macos9 || p.win2k || p.nextstep { 0 } else { 2 };
    if added == 0 || removed == 0 {
        let color = if removed == 0 { p.diff_add_text } else { p.diff_del_text };
        painter.rect_filled(rect, radius, color);
        return;
    }

    let share = added as f32 / (added as f32 + removed as f32);
    let gap = 2.0;
    let width = rect.width() - gap;
    if width <= 4.0 {
        let color = if added >= removed { p.diff_add_text } else { p.diff_del_text };
        painter.rect_filled(rect, radius, color);
        return;
    }
    let split = rect.left() + (width * share).clamp(2.0, width - 2.0);
    let additions = Rect::from_min_max(rect.min, Pos2::new(split, rect.bottom()));
    let deletions = Rect::from_min_max(Pos2::new(split + gap, rect.top()), rect.max);
    painter.rect_filled(additions, radius, p.diff_add_text);
    painter.rect_filled(deletions, radius, p.diff_del_text);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_covers_the_conversation_only_in_a_narrow_view() {
        for preset in ContentWidthPreset::ALL {
            assert!(!floats(preset, 896.0));
            assert!(!floats(preset, 4000.0));
            assert!(floats(preset, 895.0), "too little room is left for text");
        }
    }

    #[test]
    fn is_shown_allows_wide_and_full_on_desktop_and_hides_when_off_or_tiny() {
        let (_ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.config.show_overview = true;
        state.overview_over = true;

        for preset in [ContentWidthPreset::Wide, ContentWidthPreset::Full] {
            state.config.content_width = preset;
            for width in [900.0, 1100.0] {
                assert!(is_shown(&state, width), "{preset:?} at {width}px");
            }
        }

        // Exact lower viewport threshold.
        assert!(is_shown(&state, 360.0));
        assert!(!is_shown(&state, 359.0));
        assert!(!is_shown(&state, 320.0));

        // Hides when user turns it off, which leaves the card over a narrow view alone.
        state.config.show_overview = false;
        assert!(!is_shown(&state, 900.0));
        assert!(!is_shown(&state, 1600.0));
        assert!(is_shown(&state, 800.0));

        // A narrow view shows it only when asked.
        state.config.show_overview = true;
        state.overview_over = false;
        assert!(!is_shown(&state, 800.0));
        assert!(is_shown(&state, 900.0));

        // Hides while Block Details or another screen is open.
        state.config.show_overview = true;
        state.block_details = Some(crate::ui::timeline_tasks::BlockDetailsTarget::Row {
            agent_id: "agent-0".into(),
            row_id: 1,
            from: None,
        });
        assert!(!is_shown(&state, 1100.0));
        state.block_details = None;
        state.active_view = ActiveView::Settings;
        assert!(!is_shown(&state, 1100.0));
    }

    #[test]
    fn a_card_opened_over_the_conversation_closes_when_there_is_room_beside_it() {
        let (_ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.config.show_overview = false;
        fit(&mut state, 800.0);
        assert!(!is_open(&state));
        set_open(&mut state, true);
        assert!(is_open(&state) && !state.config.show_overview, "the setting is for wide views");
        fit(&mut state, 1000.0);
        assert!(!is_open(&state));
        fit(&mut state, 800.0);
        assert!(!is_open(&state), "it does not come back by itself");
    }

    #[test]
    fn floating_card_blocks_clicks_and_hovers_behind_it() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.config.content_width = ContentWidthPreset::Wide;
        state.overview_over = true;
        state.show_right_explorer = false;
        let view = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 800.0));
        assert!(floats(state.config.content_width, view.width()));
        assert!(is_shown(&state, view.width()));

        let under_clicks = std::cell::Cell::new(0usize);
        let under_hovered = std::cell::Cell::new(false);
        let mut run = |state: &mut AppState, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(view), events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                let under = Rect::from_min_size(Pos2::ZERO, Vec2::new(view.width(), 220.0));
                let resp = ui.interact(under, egui::Id::unique("under_message"), Sense::click());
                under_hovered.set(resp.hovered());
                if resp.clicked() {
                    under_clicks.set(under_clicks.get() + 1);
                }
                show_overview(ui, state, view);
            });
            out.textures_delta.clear();
            out.shapes
        };

        // Settle layout and backdrop height.
        let mut files_pos = None;
        for _ in 0..3 {
            let shapes = run(&mut state, Vec::new());
            files_pos = shapes.into_iter().find_map(|clipped| match clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == "Files" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            });
        }
        let files_at = files_pos.expect("Files shortcut should render in Overview card");
        let click = |state: &mut AppState, run: &mut dyn FnMut(&mut AppState, Vec<egui::Event>) -> Vec<egui::epaint::ClippedShape>, pos: Pos2| {
            let btn = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            run(state, vec![egui::Event::PointerMoved(pos)]);
            run(state, vec![btn(true)]);
            run(state, vec![btn(false)]);
        };

        // Clicking non-button heading area on the card must not click or hover the message behind.
        let card_header = Pos2::new(view.right() - MARGIN - WIDTH + 40.0, view.top() + MARGIN + 18.0);
        click(&mut state, &mut run, card_header);
        assert_eq!(under_clicks.get(), 0, "clicking card background must not click through");
        assert!(!under_hovered.get(), "hovering card background must not hover message behind");

        // Clicking an Overview action triggers it without clicking through.
        click(&mut state, &mut run, files_at);
        assert_eq!(under_clicks.get(), 0, "clicking card button must not click through");
        assert!(state.show_right_explorer);
        assert_eq!(state.explorer.active_tab, ExplorerTab::Files);
        assert!(!state.overview_over, "the card leaves the view to what it opened");

        // Clicking outside the card still reaches the conversation underneath.
        let outside = Pos2::new(view.left() + 40.0, view.top() + 40.0);
        click(&mut state, &mut run, outside);
        assert_eq!(under_clicks.get(), 1, "clicking outside the card should reach conversation");
    }

    #[test]
    fn a_card_that_is_longer_than_the_view_scrolls_instead_of_the_conversation() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.config.content_width = ContentWidthPreset::Wide;
        let view = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 120.0));
        let card = card_area(view);
        let mut run = |events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(view), events, ..Default::default() };
            let mut held = Vec2::ZERO;
            let mut out = ctx.run_ui(input, |ui| {
                held = hold_wheel(ui, view);
                let left = ui.input(|i| i.smooth_scroll_delta());
                assert!(held == Vec2::ZERO || left == Vec2::ZERO, "the conversation gets nothing");
                ui.input_mut(|i| i.smooth_scroll_delta += held);
                show_overview(ui, &mut state, view);
            });
            out.textures_delta.clear();
            let files = out.shapes.into_iter().find_map(|clipped| match clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == "Files" => {
                    assert!(clipped.clip_rect.bottom() <= card.bottom(), "no row reaches out of the card");
                    Some(text.visual_bounding_rect().top())
                }
                _ => None,
            });
            (held, files.expect("the row is painted"))
        };
        let turn = |x: f32| {
            let delta = Vec2::new(0.0, -15.0);
            vec![
                egui::Event::PointerMoved(Pos2::new(x, card.center().y)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta,
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                    source: egui::MouseWheelSource::Wheel,
                },
            ]
        };
        for _ in 0..3 {
            run(Vec::new());
        }
        let (_, start) = run(Vec::new());
        let mut held = run(turn(card.left() - 20.0)).0;
        for _ in 0..30 {
            held += run(Vec::new()).0;
        }
        assert_eq!((held, run(Vec::new()).1), (Vec2::ZERO, start), "a wheel beside the card is not its own");
        held = run(turn(card.center().x)).0;
        for _ in 0..30 {
            held += run(Vec::new()).0;
        }
        assert!(held.y < -10.0, "{held:?}");
        assert!(run(Vec::new()).1 < start - 10.0);
    }

    #[test]
    fn context_needs_both_figures_and_never_exceeds_the_window() {
        let usage = |used, most| AgentUsage {
            context_window_used_tokens: used,
            context_window_max_tokens: most,
            ..Default::default()
        };
        assert_eq!(context_use(&usage(Some(50), Some(200))), Some((50, 200)));
        assert_eq!(context_use(&usage(Some(300), Some(200))), Some((200, 200)));
        assert_eq!(context_use(&usage(None, Some(200))), None);
        assert_eq!(context_use(&usage(Some(5), Some(0))), None);
    }

    #[test]
    fn progress_tooltip_includes_status_and_relative_time() {
        let now = "2026-12-29T04:00:00Z".parse::<jiff::Timestamp>().unwrap().as_second();
        let with_status = AgentProgress {
            percent: 65,
            status: Some("Indexing workspace".into()),
            updated_at: Some("2026-12-29T03:55:00Z".into()),
        };
        assert_eq!(progress_tooltip(&with_status, now), "Indexing workspace: 65%\nUpdated 5m ago");

        let bare = AgentProgress { percent: 100, status: None, updated_at: None };
        assert_eq!(progress_tooltip(&bare, now), "100% complete");

        let blank = AgentProgress { percent: 40, status: Some("   ".into()), updated_at: None };
        assert_eq!(progress_tooltip(&blank, now), "40% complete");
    }

    fn connect_test_client(state: &mut AppState) -> (
        tokio::sync::mpsc::UnboundedReceiver<crate::client::UiCommand>,
        crossbeam_channel::Sender<crate::client::DaemonEvent>,
    ) {
        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (ev_tx, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        state.connection = crate::state::ConnectionState::Connected(crate::protocol::ServerInfo::default());
        (cmd_rx, ev_tx)
    }

    fn push_assistant(state: &mut AppState, agent_id: &str, text: &str) {
        let tl = state
            .timelines
            .entry(agent_id.to_owned())
            .or_insert_with(|| crate::state::AgentTimeline::new(agent_id));
        tl.loaded = true;
        let msg_id = format!("msg-{}", tl.rows.len());
        tl.push_item(
            crate::protocol::TimelineItem::AssistantMessage {
                text: text.to_owned(),
                message_id: Some(msg_id),
            },
            "2026-12-31T01:00:00Z",
            None,
        );
    }

    #[test]
    fn goal_indicator_renders_active_paused_blocked_met_and_none_with_tooltip_and_widget_info() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.config.show_overview = true;
        let view = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));

        let run_frame = |state: &mut AppState| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(view),
                    ..Default::default()
                },
                |ui| {
                    show_overview(ui, state, view);
                },
            );
            out.textures_delta.clear();
            let texts: Vec<String> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
            let a11y: Vec<(egui::accesskit::Role, String)> = out
                .platform_output
                .accesskit_update
                .map(|u| {
                    u.nodes
                        .into_iter()
                        .filter_map(|(_, n)| Some((n.role(), n.label()?.to_owned())))
                        .collect()
                })
                .unwrap_or_default();
            (texts, a11y)
        };

        // 1. None state: no Goal indicator shown.
        let (texts, _) = run_frame(&mut state);
        assert!(
            !texts.iter().any(|t| t.starts_with("Goal ")),
            "expected no goal indicator when none: {texts:?}"
        );

        // 2. Active state: Goal active + Pause goal + Clear goal + full tooltip text.
        push_assistant(&mut state, "agent-0", "Goal set: Ship full multi-harness goal support");
        let (texts, a11y) = run_frame(&mut state);
        assert!(texts.iter().any(|t| t == "Goal active"), "texts={texts:?}");
        assert!(
            a11y.iter().any(|(r, l)| *r == egui::accesskit::Role::Button && l == "Pause goal"),
            "missing Pause goal button a11y: {a11y:?}"
        );
        assert!(
            a11y.iter().any(|(r, l)| *r == egui::accesskit::Role::Button && l == "Clear goal"),
            "missing Clear goal button a11y: {a11y:?}"
        );
        assert!(
            a11y.iter().any(|(r, l)| {
                *r == egui::accesskit::Role::Group
                    && l.contains("Goal active")
                    && l.contains("Ship full multi-harness goal support")
            }),
            "missing Goal indicator group a11y: {a11y:?}"
        );

        // 3. Paused state: Goal paused + Resume goal + Clear goal.
        push_assistant(&mut state, "agent-0", "Goal paused.");
        let (texts, a11y) = run_frame(&mut state);
        assert!(texts.iter().any(|t| t == "Goal paused"), "texts={texts:?}");
        assert!(
            a11y.iter().any(|(r, l)| *r == egui::accesskit::Role::Button && l == "Resume goal"),
            "missing Resume goal button a11y: {a11y:?}"
        );

        // 4. Blocked state: Goal blocked + reason in tooltip + Resume goal + Clear goal.
        push_assistant(&mut state, "agent-0", "Goal blocked: waiting on CI runner");
        let goal = state.agent_goal("agent-0").expect("blocked goal");
        let tip = goal_tooltip(&goal);
        assert_eq!(tip, "Goal blocked\nWaiting on CI runner\nShip full multi-harness goal support");
        let (texts, a11y) = run_frame(&mut state);
        assert!(texts.iter().any(|t| t == "Goal blocked"), "texts={texts:?}");
        assert!(
            a11y.iter().any(|(r, l)| *r == egui::accesskit::Role::Button && l == "Resume goal"),
            "missing Resume goal button on blocked goal: {a11y:?}"
        );

        // 5. Met state: Goal met + Clear goal only (no Pause/Resume).
        push_assistant(&mut state, "agent-0", "Goal met.");
        let (texts, a11y) = run_frame(&mut state);
        assert!(texts.iter().any(|t| t == "Goal met"), "texts={texts:?}");
        assert!(
            !a11y.iter().any(|(r, l)| *r == egui::accesskit::Role::Button && (l == "Pause goal" || l == "Resume goal")),
            "met goal must not show Pause/Resume: {a11y:?}"
        );
        assert!(
            a11y.iter().any(|(r, l)| *r == egui::accesskit::Role::Button && l == "Clear goal"),
            "missing Clear goal button on met goal: {a11y:?}"
        );
    }

    #[test]
    fn goal_controls_require_confirmation_for_unmet_clear_guard_double_click_and_revert_on_failure() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.config.show_overview = true;
        let (mut cmd_rx, ev_tx) = connect_test_client(&mut state);
        let view = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));

        push_assistant(&mut state, "agent-0", "Goal set: Complete release verification");

        // Pause sends `/goal pause`, optimistically pauses, then reverts on daemon error.
        assert!(state.send_goal_command("agent-0", GoalCommand::Pause));
        assert_eq!(
            state.agent_goal("agent-0").map(|g| g.phase),
            Some(GoalPhase::Paused)
        );
        let sent_cmd = cmd_rx.try_recv().expect("pause command");
        let client_message_id = match sent_cmd {
            crate::client::UiCommand::SendMessage {
                agent_id,
                text,
                client_message_id,
                ..
            } => {
                assert_eq!(agent_id, "agent-0");
                assert_eq!(text, "/goal pause");
                client_message_id
            }
            other => panic!("expected SendMessage, got {other:?}"),
        };
        ev_tx
            .send(crate::client::DaemonEvent::MessageAnswered {
                client_message_id,
                queued: false,
                error: Some("provider busy".into()),
            })
            .unwrap();
        state.drain_daemon_events(&ctx);
        assert_eq!(
            state.agent_goal("agent-0").map(|g| g.phase),
            Some(GoalPhase::Active),
            "failed request must revert optimistic UI"
        );
        assert!(state.toast.is_some(), "failed request must show error toast");

        // Requesting clear on an unmet goal opens confirmation modal without sending `/goal clear`.
        state.request_clear_goal("agent-0");
        assert_eq!(state.goal_clear_confirm.as_deref(), Some("agent-0"));
        assert!(cmd_rx.try_recv().is_err(), "unmet clear must not send before confirmation");

        let mut time = 1.0_f64;
        let run_dialog = |state: &mut AppState, events: Vec<egui::Event>, time: f64| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(view),
                    events,
                    time: Some(time),
                    ..Default::default()
                },
                |ui| {
                    show_overview(ui, state, view);
                    crate::ui::dialogs::show_goal_clear_confirm_modal(ui.ctx(), state);
                },
            );
            out.textures_delta.clear();
            out.shapes
        };

        // Locate the "Clear goal" confirm button inside the modal.
        let mut confirm_pos = None;
        for _ in 0..2 {
            time += 0.1;
            let shapes = run_dialog(&mut state, Vec::new(), time);
            confirm_pos = shapes.into_iter().find_map(|clipped| match clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == "Clear goal" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            });
        }
        let confirm_at = confirm_pos.expect("Clear goal confirm button must render in modal");

        // A double-click's 2nd half MUST NOT confirm clearing an unmet goal.
        let btn = |pressed| egui::Event::PointerButton {
            pos: confirm_at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        // First click happens on the overview Clear button (or opens dialog); simulate a rapid
        // second click at the same spot (double-click) hitting the dialog's confirm button.
        let prime_pos = confirm_at;
        time += 0.05;
        run_dialog(&mut state, vec![egui::Event::PointerMoved(prime_pos)], time);
        // Prime egui's double-click tracker by clicking once while modal is closed, then opening
        // modal and delivering the 2nd half of the double-click on the confirm button.
        state.goal_clear_confirm = None;
        time += 0.02;
        run_dialog(&mut state, vec![btn(true)], time);
        time += 0.02;
        run_dialog(&mut state, vec![btn(false)], time);
        state.goal_clear_confirm = Some("agent-0".into());
        time += 0.02;
        run_dialog(&mut state, Vec::new(), time);
        time += 0.02;
        run_dialog(&mut state, vec![btn(true)], time);
        time += 0.02;
        run_dialog(&mut state, vec![btn(false)], time);
        assert!(
            cmd_rx.try_recv().is_err(),
            "double-click second half must not confirm clearing unmet goal"
        );
        assert_eq!(state.goal_clear_confirm.as_deref(), Some("agent-0"));

        // Wait past double-click interval, then single-click confirms and sends `/goal clear`.
        time += 1.0;
        run_dialog(&mut state, vec![egui::Event::PointerMoved(confirm_at)], time);
        time += 0.05;
        run_dialog(&mut state, vec![btn(true)], time);
        time += 0.05;
        run_dialog(&mut state, vec![btn(false)], time);
        assert_eq!(state.goal_clear_confirm, None);
        assert_eq!(state.agent_goal("agent-0"), None);
        match cmd_rx.try_recv().expect("clear command after confirmation") {
            crate::client::UiCommand::SendMessage { text, .. } => assert_eq!(text, "/goal clear"),
            other => panic!("expected SendMessage, got {other:?}"),
        }

        // A Met goal clears immediately without opening a confirmation modal.
        push_assistant(&mut state, "agent-0", "Goal set: Already done objective");
        push_assistant(&mut state, "agent-0", "Goal met.");
        state.request_clear_goal("agent-0");
        assert_eq!(state.goal_clear_confirm, None, "met goal should not require confirmation");
        match cmd_rx.try_recv().expect("immediate clear for met goal") {
            crate::client::UiCommand::SendMessage { text, .. } => assert_eq!(text, "/goal clear"),
            other => panic!("expected SendMessage, got {other:?}"),
        }
    }
}
