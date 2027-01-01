use super::{MARGIN, sub_bar, sub_bar_height, tab_scroll};
use crate::display::{plural, relative_time, single_line_summary};
use crate::icons::Icon;
use crate::protocol::{AgentStatus, ProviderSubagentDescriptor};
use crate::state::AppState;
use crate::subagents::{order_provider_subagents_tree, swarm_title_of};
use crate::theme::{Palette, ui_font, ui_row};
use crate::diff_highlight::active_diff_surface;
use crate::ui::subagents::{ARCHIVE_FINISHED, Link, child_row, paint_archiving, state_color};
use crate::ui::widgets::{
    ButtonKind, IconButton, TextButton, cached_no_wrap_galley, empty_state, hairline, menu_separator, muted,
    paint_cached_text, paint_hover, paint_selection, paint_status_indicator, paint_truncated_text, pointer_in,
    selected_fill, tooltip,
};
use egui::{Align, Align2, Color32, CornerRadius, Layout, Pos2, ScrollArea, Sense, Ui, Vec2, WidgetInfo};
use fastframe_fonts::Weight;

/// Room between the edge of a row and its content.
const PAD: f32 = 8.0;

enum PanelAction {
    Link(Link),
    BackToCoordinator,
}

pub(super) fn show(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let Some(agent_id) = state.selected_agent_id.clone() else {
        empty_state(
            ui,
            p,
            Icon::Bot,
            "No agent selected",
            "Select an agent to see its subagents and swarm workers.",
            None,
        );
        return;
    };
    let hexu_children: Vec<String> = state.subagents.of(&agent_id).to_vec();
    let provider_children: Vec<ProviderSubagentDescriptor> =
        state.provider_subagents_of(&agent_id).to_vec();
    let total = hexu_children.len() + provider_children.len();
    if total == 0 {
        empty_state(
            ui,
            p,
            Icon::Bot,
            "No subagents yet",
            "Subagents and Antigravity swarm workers started by this agent appear here.",
            None,
        );
        return;
    }

    let mut action = None;
    let viewing_subagent = state
        .viewing_provider_subagent
        .as_ref()
        .filter(|(parent, _)| parent == &agent_id)
        .map(|(_, sub)| sub.clone());

    sub_bar(ui, p, sub_bar_height(), |ui| {
        if viewing_subagent.is_some()
            && TextButton::new(ButtonKind::Ghost, "Main agent")
                .icon(Icon::ArrowLeft)
                .show(ui, p)
                .clicked()
        {
            action = Some(PanelAction::BackToCoordinator);
        } else {
            if viewing_subagent.is_none() {
                ui.add_space(PAD);
            }
            ui.label(
                egui::RichText::new(plural(total, "subagent"))
                    .font(ui_font(Weight::Medium, 12.0))
                    .color(p.foreground_muted),
            );
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if state.has_finished_subagents(&agent_id)
                && IconButton::new(Icon::Archive, ARCHIVE_FINISHED)
                    .danger()
                    .show(ui, p)
                    .clicked()
            {
                action = Some(PanelAction::Link(Link::ArchiveFinished(agent_id.clone())));
            }
        });
    });

    if let Some(swarm_title) = swarm_title_of(&provider_children) {
        show_swarm_banner(ui, p, swarm_title, &provider_children);
        hairline(ui, p);
    }

    let area = ScrollArea::vertical().auto_shrink([false, false]);
    let scroll_key = format!("explorer_subagents/{agent_id}");
    tab_scroll(ui, &scroll_key, area, |ui, area| {
        area.show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(MARGIN as i8, 6))
                .show(ui, |ui| {
                    let has_both = !hexu_children.is_empty() && !provider_children.is_empty();
                    if !hexu_children.is_empty() {
                        if has_both {
                            section_heading(ui, p, "hexu subagents", hexu_children.len());
                        }
                        for id in hexu_children.iter().rev() {
                            if let Some(link) = child_row(ui, state, p, id) {
                                action = Some(PanelAction::Link(link));
                            }
                        }
                    }
                    if has_both {
                        menu_separator(ui, p);
                        section_heading(ui, p, "Internal subagents", provider_children.len());
                    }
                    if !provider_children.is_empty() {
                        for (depth, desc) in order_provider_subagents_tree(&provider_children) {
                            if let Some(link) = roster_member_row(
                                ui,
                                state,
                                p,
                                desc,
                                depth,
                                viewing_subagent.as_deref() == Some(desc.id.as_str()),
                            ) {
                                action = Some(PanelAction::Link(link));
                            }
                        }
                    }
                });
        })
    });

    match action {
        Some(PanelAction::BackToCoordinator) => state.close_provider_subagent(),
        Some(PanelAction::Link(Link::Open(id))) => state.select_agent(id),
        Some(PanelAction::Link(Link::Detach(id))) => state.detach_confirm_agent = Some(id),
        Some(PanelAction::Link(Link::Archive(id))) => state.ask_to_archive_agent(id),
        Some(PanelAction::Link(Link::ArchiveFinished(id))) => state.archive_finished_subagents(&id),
        Some(PanelAction::Link(Link::OpenProvider { parent_id, id })) => {
            state.open_provider_subagent(parent_id, id);
        }
        Some(PanelAction::Link(Link::ArchiveProvider { parent_id, id })) => {
            state.archive_provider_subagent(parent_id, id);
        }
        None => {}
    }
}

fn show_swarm_banner(
    ui: &mut Ui,
    p: &Palette,
    swarm_title: &str,
    members: &[ProviderSubagentDescriptor],
) {
    let mut working = 0usize;
    let mut waiting = 0usize;
    let mut stopped = 0usize;
    let mut killed = 0usize;
    let mut failed = 0usize;
    for desc in members {
        match desc.state_label() {
            "working" | "running" => working += 1,
            "waiting" | "done" => waiting += 1,
            "stopped" => stopped += 1,
            "killed" | "canceled" => killed += 1,
            _ => failed += 1,
        }
    }
    let mut counts = Vec::new();
    if working > 0 {
        counts.push(format!("{working} working"));
    }
    if waiting > 0 {
        counts.push(format!("{waiting} waiting"));
    }
    if stopped > 0 {
        counts.push(format!("{stopped} stopped"));
    }
    if killed > 0 {
        counts.push(format!("{killed} killed"));
    }
    if failed > 0 {
        counts.push(format!("{failed} failed"));
    }
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric((MARGIN + PAD) as i8, 8))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(
                egui::RichText::new(swarm_title)
                    .font(ui_font(Weight::Medium, 13.0))
                    .color(p.foreground),
            );
            if !counts.is_empty() {
                ui.label(muted(p, counts.join(" · ")));
            }
        });
}

fn section_heading(ui: &mut Ui, p: &Palette, label: &str, count: usize) {
    let size = Vec2::new(ui.available_width(), ui_row(24.0));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    paint_cached_text(
        ui.painter(),
        Pos2::new(rect.left() + PAD, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        ui_font(Weight::Medium, 11.0),
        p.foreground_muted,
    );
    paint_cached_text(
        ui.painter(),
        Pos2::new(rect.right() - PAD, rect.center().y),
        Align2::RIGHT_CENTER,
        count.to_string(),
        ui_font(Weight::Regular, 11.0),
        p.foreground_extra_muted,
    );
}

fn roster_member_row(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    desc: &ProviderSubagentDescriptor,
    depth: usize,
    selected: bool,
) -> Option<Link> {
    let status = desc.agent_status();
    let state_label = desc.state_label();
    let model_or_provider: std::borrow::Cow<'_, str> = if let Some(model) = desc.swarm_model() {
        std::borrow::Cow::Borrowed(model)
    } else if desc.is_swarm() {
        std::borrow::Cow::Borrowed("Swarm worker")
    } else if desc.provider.trim().is_empty() {
        std::borrow::Cow::Borrowed("Internal subagent")
    } else {
        crate::display::provider_label_cow(desc.provider.trim())
    };
    let preview = desc
        .description
        .as_deref()
        .map(|text| single_line_summary(text, 96))
        .filter(|s| !s.is_empty() && s != desc.display_title());
    let row_h = if preview.is_some() { ui_row(54.0) } else { ui_row(40.0) };
    let size = Vec2::new(ui.available_width(), row_h);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let hovered = resp.hovered() || resp.has_focus() || pointer_in(ui, rect);
    if selected {
        paint_selection(ui.painter(), p, rect, 6, selected_fill(p));
    } else {
        paint_hover(ui, p, resp.id, rect, CornerRadius::same(6), hovered);
    }
    let surface = active_diff_surface(ui, p);
    let under = if selected { surface.blend(selected_fill(p)) } else { surface };
    let p = &p.in_row_on(selected, under);

    let indent = (depth.min(4) as f32) * 14.0;
    let top_y = rect.top() + ui_row(13.0);
    let mark_at = Pos2::new(rect.left() + 14.0 + indent, top_y);
    paint_status_indicator(ui.painter(), mark_at, status, p, state.anim_time());

    let mut right = rect.right() - PAD;
    let mut archive = false;
    let can_archive = status != AgentStatus::Running;
    if state.is_archiving_subagent(&desc.id, Some(&desc.parent_agent_id)) {
        right -= paint_archiving(ui, p, Pos2::new(right, top_y));
    } else if hovered && can_archive {
        archive = IconButton::new(Icon::Archive, "Archive subagent")
            .small()
            .danger()
            .show_at(ui, p, Pos2::new(right - 6.0, top_y), resp.id.with("archive"))
            .clicked();
        right -= 26.0;
    } else {
        if let Ok(ts) = desc.updated_at.parse::<jiff::Timestamp>() {
            let text = relative_time(ts.as_second(), state.frame_now_secs);
            let painted = paint_cached_text(
                ui.painter(),
                Pos2::new(right, top_y),
                Align2::RIGHT_CENTER,
                text,
                ui_font(Weight::Regular, 11.0),
                p.foreground_extra_muted,
            );
            right -= painted.width() + 8.0;
        }
        let painted = paint_cached_text(
            ui.painter(),
            Pos2::new(right, top_y),
            Align2::RIGHT_CENTER,
            state_label,
            ui_font(Weight::Medium, 11.0),
            state_color(p, status, under),
        );
        right -= painted.width() + 8.0;
    }

    let left = rect.left() + 28.0 + indent;
    let title = desc.display_title();
    let title_font = ui_font(if selected { Weight::Medium } else { Weight::Regular }, 13.0);
    let title_room = (right - left).max(0.0);
    paint_truncated_text(ui.painter(), left, top_y, title_room, title, title_font.clone(), p.foreground);
    let small = ui_font(Weight::Regular, 11.0);
    let room = (rect.right() - PAD - left).max(0.0);
    let meta_y = top_y + ui_row(16.0);
    let color = p.foreground_extra_muted;
    paint_truncated_text(ui.painter(), left, meta_y, room, &model_or_provider, small.clone(), color);
    if let Some(preview) = preview.as_deref() {
        let preview_y = meta_y + ui_row(15.0);
        paint_truncated_text(ui.painter(), left, preview_y, room, preview, small.clone(), p.foreground_muted);
    }

    let mut resp = resp;
    if resp.contains_pointer() {
        let is_cut = |text: &str, font, room| {
            cached_no_wrap_galley(ui.painter(), text, font, Color32::PLACEHOLDER).size().x > room
        };
        // What the row has no room for.
        let title = is_cut(title, title_font, title_room).then_some(title);
        let text = desc.description.as_deref().map(str::trim);
        let text = text.filter(|text| preview.as_deref().is_some_and(|p| p != *text || is_cut(p, small, room)));
        let subtitle = desc.subtitle.as_deref().map(str::trim).filter(|s| !s.is_empty() && !desc.is_swarm());
        let tip: Vec<&str> = [title, subtitle, text].into_iter().flatten().collect();
        if !tip.is_empty() {
            resp = tooltip(resp, p, &tip.join("\n"), None);
        }
    }
    let spoken = format!("{title}, {state_label}, {model_or_provider}");
    resp.widget_info(|| WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, &spoken));
    if archive {
        Some(Link::ArchiveProvider {
            parent_id: desc.parent_agent_id.clone(),
            id: desc.id.clone(),
        })
    } else {
        resp.clicked().then(|| Link::OpenProvider {
            parent_id: desc.parent_agent_id.clone(),
            id: desc.id.clone(),
        })
    }
}
