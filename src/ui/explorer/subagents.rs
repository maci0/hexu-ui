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
    ButtonKind, IconButton, MENU_SEPARATOR_HEIGHT, TextButton, cached_no_wrap_galley, empty_state,
    hairline, menu_row_height, menu_separator, muted, paint_cached_text, paint_focus_ring,
    paint_hover, paint_selection, paint_status_indicator, paint_truncated_text,
    paint_vertical_rule, pointer_in, selected_fill, tooltip,
};
use egui::{
    Align, Align2, Color32, CornerRadius, Layout, Pos2, Rect, ScrollArea, Sense, Ui, Vec2,
    WidgetInfo,
};
use fastframe_fonts::Weight;

/// Room between the edge of a row and its content.
const PAD: f32 = 8.0;

enum PanelAction {
    Link(Link),
    BackToCoordinator,
}

pub(super) fn show(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let mut action = None;
    {
        let Some(agent_id) = state.selected_agent_id.as_deref() else {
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
        let hexu_children: Vec<&str> = state
            .subagents
            .of(agent_id)
            .iter()
            .filter(|id| state.agents.contains_key(id.as_str()))
            .map(String::as_str)
            .collect();
        let provider_children = state.provider_subagents_of(agent_id);
        let total = hexu_children.len() + provider_children.len();
        if total == 0 {
            empty_state(
                ui,
                p,
                Icon::Bot,
                "No subagents yet",
                "Subagents and swarm workers started by this agent appear here.",
                None,
            );
            return;
        }

        let viewing_subagent = state
            .viewing_provider_subagent
            .as_ref()
            .filter(|(parent, _)| parent == agent_id)
            .map(|(_, sub)| sub.as_str());

        sub_bar(ui, p, sub_bar_height(), |ui| {
            if viewing_subagent.is_some() {
                if TextButton::new(ButtonKind::Ghost, "Main agent")
                    .icon(Icon::ArrowLeft)
                    .show(ui, p)
                    .clicked()
                {
                    action = Some(PanelAction::BackToCoordinator);
                }
                ui.add_space(4.0);
            } else {
                ui.add_space(PAD);
            }
            ui.add(
                egui::Label::new(
                    egui::RichText::new(plural(total, "subagent"))
                        .font(ui_font(Weight::Medium, 12.0))
                        .color(p.foreground_muted),
                )
                .truncate(),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if state.has_finished_subagents(agent_id)
                    && IconButton::new(Icon::Archive, ARCHIVE_FINISHED)
                        .danger()
                        .show(ui, p)
                        .clicked()
                {
                    action = Some(PanelAction::Link(Link::ArchiveFinished(agent_id.to_owned())));
                }
            });
        });

        if let Some(swarm_title) = swarm_title_of(provider_children) {
            show_swarm_banner(ui, p, swarm_title, provider_children);
            hairline(ui, p);
        }

        enum FlatSubagentRow<'a> {
            Section { label: &'static str, count: usize },
            Separator,
            HexuChild(&'a str),
            ProviderChild { depth: usize, desc: &'a ProviderSubagentDescriptor },
        }

        let has_both = !hexu_children.is_empty() && !provider_children.is_empty();
        let provider_tree = if provider_children.is_empty() {
            Vec::new()
        } else {
            order_provider_subagents_tree(provider_children)
        };
        let mut rows: Vec<FlatSubagentRow<'_>> =
            Vec::with_capacity(hexu_children.len() + provider_tree.len() + 3);
        if !hexu_children.is_empty() {
            if has_both {
                rows.push(FlatSubagentRow::Section {
                    label: "Hexu subagents",
                    count: hexu_children.len(),
                });
            }
            for &id in hexu_children.iter().rev() {
                rows.push(FlatSubagentRow::HexuChild(id));
            }
        }
        if has_both {
            rows.push(FlatSubagentRow::Separator);
            rows.push(FlatSubagentRow::Section {
                label: "Internal subagents",
                count: provider_children.len(),
            });
        }
        for (depth, desc) in provider_tree {
            rows.push(FlatSubagentRow::ProviderChild { depth, desc });
        }

        let top_pad = 6.0;
        let row_gap = 2.0;
        let section_h = ui_row(24.0);
        let child_h = menu_row_height();
        let compact_h = ui_row(40.0);
        let preview_h = ui_row(54.0);
        let mut tops = Vec::with_capacity(rows.len() + 1);
        let mut y = top_pad;
        for row in &rows {
            tops.push(y);
            let h = match row {
                FlatSubagentRow::Section { .. } => section_h,
                FlatSubagentRow::Separator => MENU_SEPARATOR_HEIGHT,
                FlatSubagentRow::HexuChild(_) => child_h,
                FlatSubagentRow::ProviderChild { desc, .. } => {
                    if has_roster_preview(desc) {
                        preview_h
                    } else {
                        compact_h
                    }
                }
            };
            y += h + row_gap;
        }
        let total_height = (y + top_pad).ceil();
        tops.push(total_height);

        let area = ScrollArea::vertical().auto_shrink([false, false]);
        let scroll_key = format!("explorer_subagents/{agent_id}");
        let width = (ui.available_width() - 2.0 * MARGIN).max(40.0);
        tab_scroll(ui, &scroll_key, area, |ui, area| {
            area.show_viewport(ui, |ui, viewport| {
                let (outer, _) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), total_height),
                    Sense::hover(),
                );
                let first = tops
                    .partition_point(|&top| top < viewport.min.y)
                    .saturating_sub(1)
                    .min(rows.len());
                let last = tops
                    .partition_point(|&top| top <= viewport.max.y)
                    .min(rows.len());
                for idx in first..last {
                    let row_top = outer.top() + tops[idx];
                    let row_h = (tops[idx + 1] - tops[idx] - row_gap).max(1.0);
                    let rect = Rect::from_min_size(
                        Pos2::new(outer.left() + MARGIN, row_top),
                        Vec2::new(width, row_h),
                    );
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(rect)
                            .layout(Layout::top_down(Align::Min)),
                    );
                    match &rows[idx] {
                        FlatSubagentRow::Section { label, count } => {
                            section_heading(&mut child, p, label, *count);
                        }
                        FlatSubagentRow::Separator => {
                            menu_separator(&mut child, p);
                        }
                        FlatSubagentRow::HexuChild(id) => {
                            if let Some(link) = child_row(&mut child, state, p, id) {
                                action = Some(PanelAction::Link(link));
                            }
                        }
                        FlatSubagentRow::ProviderChild { depth, desc } => {
                            if let Some(link) = roster_member_row(
                                &mut child,
                                state,
                                p,
                                desc,
                                *depth,
                                viewing_subagent == Some(desc.id.as_str()),
                            ) {
                                action = Some(PanelAction::Link(link));
                            }
                        }
                    }
                }
            })
        });
    }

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
    let mut rate_limited = 0usize;
    let mut failed = 0usize;
    for desc in members {
        match desc.state_label() {
            "working" | "running" => working += 1,
            "waiting" | "done" => waiting += 1,
            "stopped" => stopped += 1,
            "killed" | "canceled" => killed += 1,
            "rate limited" => rate_limited += 1,
            "failed" => failed += 1,
            _ => waiting += 1,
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
    if rate_limited > 0 {
        counts.push(format!("{rate_limited} rate limited"));
    }
    if failed > 0 {
        counts.push(format!("{failed} failed"));
    }
    egui::Frame::new()
        .fill(p.surface1)
        .inner_margin(egui::Margin::symmetric((MARGIN + PAD) as i8, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.0;
            let title_font = ui_font(Weight::Medium, 13.0);
            let avail_w = ui.available_width();
            let title_resp = ui.add(
                egui::Label::new(
                    egui::RichText::new(swarm_title)
                        .font(title_font.clone())
                        .color(p.foreground),
                )
                .truncate()
                .sense(Sense::hover()),
            );
            if title_resp.contains_pointer() {
                let full_w = cached_no_wrap_galley(
                    ui.painter(),
                    swarm_title,
                    title_font,
                    Color32::PLACEHOLDER,
                )
                .size()
                .x;
                if full_w > avail_w + 1.0 {
                    tooltip(title_resp, p, swarm_title, None);
                }
            }
            if !counts.is_empty() {
                ui.label(muted(p, counts.join(" · ")));
            }
        });
}

fn has_roster_preview(desc: &ProviderSubagentDescriptor) -> bool {
    desc.description.as_deref().is_some_and(|raw| {
        let mut words = raw.split_whitespace();
        let Some(first) = words.next() else {
            return false;
        };
        std::iter::once(first)
            .chain(words)
            .ne(desc.display_title().split_whitespace())
    })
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
    let preview = has_roster_preview(desc)
        .then(|| desc.description.as_deref().map(|text| single_line_summary(text, 96)))
        .flatten()
        .filter(|s| !s.is_empty());
    let row_h = if preview.is_some() { ui_row(54.0) } else { ui_row(40.0) };
    let size = Vec2::new(ui.available_width(), row_h);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let archive_id = resp.id.with("archive");
    let archive_focused = ui.memory(|m| m.has_focus(archive_id));
    let hovered = resp.hovered() || resp.has_focus() || archive_focused || pointer_in(ui, rect);
    let radius_px = if p.macos9 || p.win2k || p.nextstep {
        0
    } else if p.winxp {
        4
    } else {
        6
    };
    if selected {
        paint_selection(ui.painter(), p, rect, radius_px, selected_fill(p));
    } else {
        paint_hover(ui, p, resp.id, rect, CornerRadius::same(radius_px), hovered);
    }
    paint_focus_ring(ui, p, rect, &resp);
    let surface = active_diff_surface(ui, p);
    let under = if selected { surface.blend(selected_fill(p)) } else { surface };
    let on_page = p;
    let p = &p.in_row_on(selected, under);

    let vis_depth = depth.min(4);
    for level in 0..vis_depth {
        let guide_x = (rect.left() + 14.0 + (level as f32) * 14.0).floor();
        paint_vertical_rule(ui, guide_x, rect.y_range(), p.tree_guide);
    }
    let indent = (vis_depth as f32) * 14.0;
    let top_y = rect.top() + ui_row(13.0);
    let mark_at = Pos2::new(rect.left() + 14.0 + indent, top_y);
    paint_status_indicator(ui.painter(), mark_at, status, p, state.anim_time());

    let mut right = rect.right() - PAD;
    let mut archive = false;
    let mut action_hovered = false;
    let can_archive = status != AgentStatus::Running;
    if state.is_archiving_subagent(&desc.id, Some(&desc.parent_agent_id)) {
        right -= paint_archiving(ui, p, Pos2::new(right, top_y));
    } else if hovered && can_archive {
        let archive_resp = IconButton::new(Icon::Archive, "Archive subagent")
            .small()
            .danger()
            .tooltip_palette(on_page)
            .show_at(
                ui,
                p,
                Pos2::new(right - 12.0, top_y.max(rect.top() + 13.0)),
                archive_id,
            );
        action_hovered = archive_resp.hovered();
        archive = archive_resp.clicked();
        right -= 28.0;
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
    if !action_hovered && resp.contains_pointer() {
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
            resp = tooltip(resp, on_page, &tip.join("\n"), None);
        }
    }
    resp.widget_info(|| {
        let spoken = format!("{title}, {state_label}, {model_or_provider}");
        WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, &spoken)
    });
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{AgentSnapshot, ProviderSubagentDescriptor};
    use crate::state::{AgentEntry, ConnectionState, ExplorerTab};
    use crate::ui::explorer::show_right_explorer;

    fn render_texts(ctx: &egui::Context, state: &mut AppState) -> Vec<String> {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 500.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| show_right_explorer(ui, state),
        );
        out.textures_delta.clear();
        out.shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn subagents_tab_virtualizes_large_swarm_roster_and_handles_empty_states() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.connection = ConnectionState::Connected(Default::default());
        state.selected_agent_id = None;
        state.show_right_explorer = true;
        state.right_explorer_width = 380.0;
        state.explorer.active_tab = ExplorerTab::Subagents;

        let texts = render_texts(&ctx, &mut state);
        assert!(texts.iter().any(|t| t == "No agent selected"), "{texts:?}");

        let snap: AgentSnapshot = serde_json::from_value(serde_json::json!({
            "id": "coord",
            "title": "Coordinator",
            "status": "running",
        }))
        .unwrap();
        state
            .agents
            .insert("coord".into(), AgentEntry::from_snapshot(snap, None));
        state.selected_agent_id = Some("coord".into());

        let texts = render_texts(&ctx, &mut state);
        assert!(texts.iter().any(|t| t == "No subagents yet"), "{texts:?}");

        let workers: Vec<ProviderSubagentDescriptor> = (0..250)
            .map(|i| ProviderSubagentDescriptor {
                id: format!("w-{i:03}"),
                parent_agent_id: "coord".into(),
                provider: "antigravity".into(),
                title: Some(format!("Worker #{i:03}")),
                status: "waiting".into(),
                ..Default::default()
            })
            .collect();
        state.provider_subagents.insert("coord".into(), workers);

        let texts = render_texts(&ctx, &mut state);
        assert!(texts.iter().any(|t| t == "250 subagents"), "{texts:?}");
        let painted = texts.iter().filter(|t| t.starts_with("Worker #")).count();
        assert!(
            painted > 0 && painted < 30,
            "expected viewport culling to paint only visible workers, got {painted}"
        );
    }

    #[test]
    fn subagents_tab_counts_rate_limited_separately_and_ignores_missing_hexu_children() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.connection = ConnectionState::Connected(Default::default());
        state.show_right_explorer = true;
        state.right_explorer_width = 380.0;
        state.explorer.active_tab = ExplorerTab::Subagents;

        let snap: AgentSnapshot = serde_json::from_value(serde_json::json!({
            "id": "coord",
            "title": "Coordinator",
            "status": "running",
        }))
        .unwrap();
        state
            .agents
            .insert("coord".into(), AgentEntry::from_snapshot(snap, None));
        state.selected_agent_id = Some("coord".into());
        // Include a stale Hexu child ID not present in `state.agents`.
        let mut stale: AgentSnapshot = serde_json::from_value(serde_json::json!({
            "id": "stale-child",
            "title": "Stale Child",
            "status": "idle",
        }))
        .unwrap();
        stale.labels = Some(std::collections::HashMap::from([(
            crate::subagents::PARENT_LABEL.to_owned(),
            "coord".to_owned(),
        )]));
        state
            .agents
            .insert("stale-child".into(), AgentEntry::from_snapshot(stale, None));
        state.subagents = crate::subagents::Subagents::new(&state.agents);
        state.agents.remove("stale-child");
        state.provider_subagents.insert(
            "coord".into(),
            vec![
                ProviderSubagentDescriptor {
                    id: "w-rl".into(),
                    parent_agent_id: "coord".into(),
                    provider: "antigravity".into(),
                    title: Some("Worker RL".into()),
                    subtitle: Some("Swarm · Alpha · working".into()),
                    status: "failed".into(),
                    rate_limited: true,
                    ..Default::default()
                },
                ProviderSubagentDescriptor {
                    id: "w-fail".into(),
                    parent_agent_id: "coord".into(),
                    provider: "antigravity".into(),
                    title: Some("Worker Fail".into()),
                    subtitle: Some("Swarm · Alpha · working".into()),
                    status: "failed".into(),
                    rate_limited: false,
                    ..Default::default()
                },
            ],
        );

        let texts = render_texts(&ctx, &mut state);
        assert!(texts.iter().any(|t| t == "2 subagents"), "{texts:?}");
        assert!(
            !texts.iter().any(|t| t == "Hexu subagents"),
            "stale child IDs should not create an empty Hexu subagents section: {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|t| t.contains("1 rate limited") && t.contains("1 failed")),
            "rate-limited swarm workers should not be lumped into failed: {texts:?}"
        );
    }
}
