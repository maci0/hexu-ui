use super::DISC;
use crate::display::plural;
use crate::icons::Icon;
use crate::keybindings::ShortcutAction;
use crate::protocol::{AgentSnapshot, AgentStatus};
use crate::state::AppState;
use crate::tabs_layout::SplitPreset;
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::subagents::pill_frame;
use crate::ui::widgets::{
    CONTROL_HEIGHT, MenuRow, cached_no_wrap_galley, hover_fill, menu_caption, menu_message,
    menu_row, menu_row_height, menu_separator, name_button, paint_checkbox, paint_focus_ring,
    paint_hover, paint_icon, paint_status_indicator, paint_truncated_text, pointer_in,
    row_galley_top, tooltip,
};
use egui::emath::GuiRounding as _;
use egui::{Align, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;
use std::collections::{HashMap, HashSet};

pub(super) enum BroadcastAction {
    Toggle(String),
    FocusTab(String),
    Remove(String),
    AllOpenTabs,
    AllSplitPanes,
    Group(String),
    SplitTargets(SplitPreset),
    StopRunning,
    Clear,
}

const MAX_CHIPS: usize = 6;

#[derive(Default)]
struct BroadcastSummary<'a> {
    count: usize,
    running: usize,
    asking: usize,
    chips: [Option<(&'a str, &'a AgentSnapshot, AgentStatus)>; MAX_CHIPS],
}

fn summarize<'a>(targets: impl Iterator<Item = (&'a str, &'a AgentSnapshot)>) -> Option<BroadcastSummary<'a>> {
    let mut summary = BroadcastSummary::default();
    for (id, snapshot) in targets {
        let status = snapshot.agent_status();
        if let Some(slot) = summary.chips.get_mut(summary.count) {
            *slot = Some((id, snapshot, status));
        }
        summary.count += 1;
        match status {
            AgentStatus::Running => summary.running += 1,
            AgentStatus::NeedsInput => summary.asking += 1,
            _ => {}
        }
    }
    (summary.count >= 2).then_some(summary)
}

/// Non-interactive info badge matching `pill_frame` height and theme geometry.
fn static_pill_frame(ui: &mut Ui, p: &Palette, width: f32, tinted: bool) -> Rect {
    const PAD: f32 = 10.0;
    let size = Vec2::new((2.0 * PAD + width).ceil(), ui_row(CONTROL_HEIGHT));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same((rect.height() * 0.5).round() as u8)
    };
    let fill = if tinted {
        p.surface1.blend(p.accent_tint(0.12))
    } else {
        p.surface1
    };
    let stroke = Stroke::new(
        1.0,
        if tinted {
            p.accent_bright.gamma_multiply(0.45)
        } else {
            p.border_accent
        },
    );
    ui.painter().rect(rect, radius, fill, stroke, StrokeKind::Inside);
    rect.shrink2(Vec2::new(PAD, 0.0))
}

/// The editor and toolbar share the strip's count of valid multi-send targets.
pub(super) fn show_broadcast_bar(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
) -> (usize, Option<BroadcastAction>) {
    let Some(BroadcastSummary { count, running: running_count, asking: asking_count, chips }) =
        summarize(state.known_broadcast_targets())
    else {
        return (0, None);
    };
    let mut action = None;
    let area = ui.available_rect_before_wrap();
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(area)
            .layout(egui::Layout::left_to_right(Align::Min).with_main_wrap(true)),
    );
    row.spacing_mut().item_spacing = Vec2::splat(6.0);

    // Leading status badge with live cohort pulse
    let header_text = if asking_count > 0 {
        format!("Multi-send · {}, {asking_count} waiting", plural(count, "tab"))
    } else if running_count > 0 {
        format!("Multi-send · {}, {running_count} running", plural(count, "tab"))
    } else {
        format!("Multi-send · {}", plural(count, "tab"))
    };
    let font = ui_font(Weight::Medium, 12.0);
    let galley = cached_no_wrap_galley(row.painter(), &header_text, font.clone(), p.accent_text());
    let max_header_text = (area.width() - 20.0 - 19.0).max(0.0);
    let header_w = galley.size().x.min(max_header_text);
    let hrect = static_pill_frame(&mut row, p, 14.0 + 5.0 + header_w, true);
    let hcy = hrect.center().y;
    paint_icon(&row, Icon::Users, Pos2::new(hrect.left() + 7.0, hcy), 13.0, p.accent_text());
    if galley.size().x <= max_header_text {
        row.painter().galley(
            Pos2::new(hrect.left() + 19.0, row_galley_top(row.painter(), hcy, &galley)),
            galley,
            p.accent_text(),
        );
    } else if max_header_text > 0.0 {
        paint_truncated_text(
            row.painter(),
            hrect.left() + 19.0,
            hcy,
            max_header_text,
            &header_text,
            font.clone(),
            p.accent_text(),
        );
    }

    // Interactive target chips: click body to jump to tab, click X to remove from multi-send
    for (id, snapshot, status) in chips.into_iter().flatten() {
        let is_active = state.selected_agent_id.as_deref() == Some(id);
        let title = snapshot.display_title();
        let chip_font = ui_font(if is_active { Weight::Medium } else { Weight::Regular }, 12.0);
        let title_w = cached_no_wrap_galley(row.painter(), title, chip_font.clone(), Color32::PLACEHOLDER)
            .size()
            .x
            .min(120.0);
        let chip_w = 16.0 + title_w + 18.0;
        let (crect, resp, _) = pill_frame(&mut row, p, chip_w, is_active);
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, is_active, title));
        let ccy = crect.center().y;
        if status != AgentStatus::Idle {
            paint_status_indicator(
                row.painter(),
                Pos2::new(crect.left() + 5.0, ccy),
                status,
                p,
                state.anim_time(),
            );
        } else {
            let dot_color = state
                .tab_groups
                .group_of(id)
                .map_or(p.accent_bright, |g| g.color.color(p.dark));
            row.painter()
                .circle_filled(Pos2::new(crect.left() + 5.0, ccy), 3.0, dot_color);
        }
        paint_truncated_text(
            row.painter(),
            crect.left() + 16.0,
            ccy,
            title_w + 1.0,
            title,
            chip_font,
            p.foreground,
        );
        let close_center = Pos2::new(crect.right() - 5.0, ccy);
        let close_hit = Rect::from_center_size(close_center, Vec2::splat(16.0));
        let close_resp = row
            .interact(close_hit, row.scope_id().with(("bc_rm", id)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let close_hot = close_resp.hovered() || close_resp.has_focus();
        if close_hot {
            row.painter().circle_filled(close_center, 7.5, hover_fill(p));
        }
        let close_tint = if close_hot {
            p.foreground
        } else {
            p.foreground_muted
        };
        paint_icon(&row, Icon::X, close_center, 11.0, close_tint);
        name_button(&row, p, &close_resp, &format!("Remove {title} from multi-send"));
        if tooltip(close_resp, p, &format!("Remove {title} from multi-send"), None).clicked() {
            action = Some(BroadcastAction::Remove(id.to_owned()));
        } else if tooltip(resp, p, &format!("Focus {title}"), None).clicked() {
            action = Some(BroadcastAction::FocusTab(id.to_owned()));
        }
    }
    if count > MAX_CHIPS {
        let more_text = format!("+{} more", count - MAX_CHIPS);
        let mg = cached_no_wrap_galley(
            row.painter(),
            &more_text,
            ui_font(Weight::Regular, 12.0),
            p.foreground_muted,
        );
        let mrect = static_pill_frame(&mut row, p, mg.size().x, false);
        row.painter().galley(
            Pos2::new(mrect.left(), row_galley_top(row.painter(), mrect.center().y, &mg)),
            mg,
            p.foreground_muted,
        );
    }

    // One-click Stop All when 2+ targeted tabs are running
    if running_count >= 2 {
        let danger_fg = p.status_text(p.status_danger, p.surface1);
        let stop_label = format!("Stop {running_count}");
        let stop_g = cached_no_wrap_galley(row.painter(), &stop_label, font.clone(), danger_fg);
        let (strect, stresp, _) = pill_frame(&mut row, p, 14.0 + 4.0 + stop_g.size().x, false);
        stresp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Stop all running multi-send agents"));
        let stcy = strect.center().y;
        paint_icon(&row, Icon::CircleStop, Pos2::new(strect.left() + 7.0, stcy), 12.0, danger_fg);
        row.painter().galley(
            Pos2::new(strect.left() + 18.0, row_galley_top(row.painter(), stcy, &stop_g)),
            stop_g,
            danger_fg,
        );
        if tooltip(stresp, p, "Stop all running multi-send agents", None).clicked() {
            action = Some(BroadcastAction::StopRunning);
        }
    }

    // Smart Split / Grid button for broadcast targets
    if count >= 2 {
        let (preset, label, icon, tip) = if count >= 3 {
            (
                SplitPreset::Grid2x2,
                "Grid",
                Icon::Blocks,
                "View all multi-send tabs in a 2×2 grid",
            )
        } else {
            (
                SplitPreset::SideBySide,
                "Split",
                Icon::Columns2,
                "Show these tabs side by side",
            )
        };
        let split_g = cached_no_wrap_galley(row.painter(), label, font.clone(), p.foreground);
        let (srect, sresp, _) = pill_frame(&mut row, p, 14.0 + 4.0 + split_g.size().x, false);
        sresp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
        let scy = srect.center().y;
        let icon_tint = if sresp.hovered() || sresp.has_focus() {
            p.foreground
        } else {
            p.foreground_muted
        };
        paint_icon(&row, icon, Pos2::new(srect.left() + 7.0, scy), 12.0, icon_tint);
        row.painter().galley(
            Pos2::new(srect.left() + 18.0, row_galley_top(row.painter(), scy, &split_g)),
            split_g,
            p.foreground,
        );
        if tooltip(sresp, p, tip, None).clicked() {
            action = Some(BroadcastAction::SplitTargets(preset));
        }
    }

    // Clear button
    let clear_g = cached_no_wrap_galley(row.painter(), "Clear", font, Color32::PLACEHOLDER);
    let (clrect, clresp, _) = pill_frame(&mut row, p, clear_g.size().x, false);
    clresp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Return to sending to active tab only"));
    let clear_color = if clresp.hovered() || clresp.has_focus() {
        p.foreground
    } else {
        p.foreground_muted
    };
    row.painter().galley_with_override_text_color(
        Pos2::new(clrect.left(), row_galley_top(row.painter(), clrect.center().y, &clear_g)),
        clear_g,
        clear_color,
    );
    if tooltip(clresp, p, "Return to sending to active tab only", None).clicked() {
        action = Some(BroadcastAction::Clear);
    }

    let h = row.min_rect().height();
    if h > 0.0 {
        ui.add_space(h + 6.0);
    }
    (count, action)
}

/// Workspace tabs retain their visual order. Add each remaining known tab at its first appearance.
fn picker_candidates<'a>(
    open_tabs: &'a [String],
    others: impl Iterator<Item = &'a String>,
    mut known: impl FnMut(&str) -> bool,
) -> Vec<&'a str> {
    let mut candidates: Vec<_> = open_tabs.iter().map(String::as_str).collect();
    let mut seen: HashSet<_> = candidates.iter().copied().collect();
    candidates.extend(others.map(String::as_str).filter(|&id| seen.insert(id) && known(id)));
    candidates
}

/// Multi-send button & target checklist popover in the composer toolbar. Returns width consumed.
#[allow(clippy::too_many_arguments)]
pub(super) fn show_broadcast_picker(
    ui: &Ui,
    state: &AppState,
    p: &Palette,
    right_edge: f32,
    cy: f32,
    composer_id: egui::Id,
    broadcast_count: usize,
    action: &mut Option<BroadcastAction>,
) -> f32 {
    let active = state.broadcast.active && broadcast_count > 0;
    let count_text = active.then(|| broadcast_count.to_string());
    let font = ui_font(Weight::Medium, 12.0);
    let count_galley = count_text
        .as_ref()
        .map(|t| cached_no_wrap_galley(ui.painter(), t, font.clone(), p.accent_text()));
    let height = ui_row(CONTROL_HEIGHT).min(DISC);
    let width = match &count_galley {
        Some(g) => (8.0 + 14.0 + 4.0 + g.size().x + 8.0).ceil(),
        None => DISC,
    };
    let rect = Rect::from_min_size(
        Pos2::new(right_edge - width, cy - height * 0.5).round_to_pixels(ui.pixels_per_point()),
        Vec2::new(width, height),
    );
    let btn_id = composer_id.with("broadcast_btn");
    let popup_id = composer_id.with("broadcast_popup");
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let resp = ui
        .interact(rect, btn_id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let hot = resp.hovered() || resp.has_focus() || open;
    let btn_radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(6)
    };

    let mut macos9_ink = None;
    if p.win2k {
        let held = resp.is_pointer_button_down_on();
        crate::ui::widgets::paint_tool_button(ui, rect, hot, held, active || open);
        if resp.has_focus() {
            crate::win2k::paint_focus(ui.painter(), rect.shrink(2.0), p.on_own_surface().foreground);
        }
    } else if p.macos9 {
        if hot || active || open {
            macos9_ink = Some(crate::macos9::button(ui.painter(), rect, &resp, false, active || open));
        }
    } else if p.nextstep {
        if hot || active || open {
            crate::nextstep::button(ui.painter(), rect, &resp, false, active || open);
        }
    } else if p.winxp {
        let held = resp.is_pointer_button_down_on();
        crate::winxp::paint_button(
            ui.painter(),
            rect,
            crate::winxp::XpButtonKind::Toolbar,
            resp.hovered(),
            held,
            resp.has_focus(),
            active || open,
        );
    } else if active {
        ui.painter()
            .rect_filled(rect, btn_radius, p.accent_tint(if hot { 0.25 } else { 0.18 }));
        ui.painter().rect_stroke(
            rect,
            btn_radius,
            Stroke::new(1.0, p.accent_bright.gamma_multiply(if hot { 0.8 } else { 0.6 })),
            StrokeKind::Inside,
        );
    } else if hot {
        ui.painter().rect_filled(rect, btn_radius, hover_fill(p));
    }

    let tint = if let Some(ink) = macos9_ink {
        ink
    } else if p.win2k || p.nextstep {
        if active { p.accent_text() } else { p.foreground }
    } else if active {
        p.accent_text()
    } else if hot {
        p.foreground
    } else {
        p.foreground_muted
    };
    if let Some(galley) = count_galley {
        paint_icon(ui, Icon::Users, Pos2::new(rect.left() + 14.0, cy), 14.0, tint);
        ui.painter().galley(
            Pos2::new(rect.left() + 25.0, row_galley_top(ui.painter(), cy, &galley)),
            galley,
            tint,
        );
    } else {
        paint_icon(ui, Icon::Users, rect.center(), 15.0, tint);
    }

    let label = if active {
        format!("Multi-send to {}", plural(broadcast_count, "tab"))
    } else {
        "Multi-send".to_owned()
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label));
    let tip = if active { label.as_str() } else { "Send to multiple tabs at once" };
    crate::ui::widgets::paint_focus_ring(ui, p, rect, &resp);
    let keys = state.config.keybindings.display_for(ShortcutAction::ToggleBroadcast);
    let resp = tooltip(resp, p, tip, Some(&keys));

    egui::Popup::menu(&resp)
        .id(popup_id)
        .gap(6.0)
        .align(egui::RectAlign::TOP_END)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let max_w = (ui.ctx().viewport_rect().width() - 24.0).max(180.0);
            ui.set_width(ui_row(280.0).min(max_w));
            ui.spacing_mut().item_spacing.y = 0.0;
            menu_caption(ui, p, "Send to");
            let caption_only = ui.min_rect().height();

            let open_tabs = state.visual_workspace_tabs();
            let open_count = open_tabs.len();
            let all_count = plural(open_count, "tab");
            if open_count > 1
                && menu_row(
                    ui,
                    p,
                    MenuRow {
                        icon: Some(Icon::Users),
                        label: "All tabs of this workspace",
                        detail: &all_count,
                        detail_at_edge: true,
                        ..Default::default()
                    },
                )
                .clicked()
            {
                *action = Some(BroadcastAction::AllOpenTabs);
            }

            let split = state.split_visible_agents();
            if state.is_split() {
                let split_count = plural(split.len(), "pane");
                if menu_row(
                    ui,
                    p,
                    MenuRow {
                        icon: Some(Icon::Columns2),
                        label: "All panes",
                        detail: &split_count,
                        detail_at_edge: true,
                        ..Default::default()
                    },
                )
                .clicked()
                {
                    *action = Some(BroadcastAction::AllSplitPanes);
                }
            }

            let mut group_colors = HashMap::new();
            for group in &state.tab_groups.groups {
                let color = group.color.color(p.dark);
                let mut count = 0;
                for id in &group.members {
                    if state.agents.contains_key(id) {
                        count += 1;
                        group_colors.entry(id.as_str()).or_insert(color);
                    }
                }
                if count == 0 {
                    continue;
                }
                let gname = if group.name.trim().is_empty() {
                    "Tab group"
                } else {
                    group.name.trim()
                };
                let tabs = plural(count, "tab");
                if menu_row(
                    ui,
                    p,
                    MenuRow {
                        swatch: Some([color, color]),
                        label: gname,
                        detail: &tabs,
                        detail_at_edge: true,
                        ..Default::default()
                    },
                )
                .clicked()
                {
                    *action = Some(BroadcastAction::Group(group.id.clone()));
                }
            }

            if active
                && menu_row(
                    ui,
                    p,
                    MenuRow {
                        icon: Some(Icon::X),
                        label: "Clear multi-send",
                        ..Default::default()
                    },
                )
                .clicked()
            {
                *action = Some(BroadcastAction::Clear);
                ui.close();
            }

            let candidates: Vec<&str> = picker_candidates(
                &open_tabs,
                split.iter().chain(&state.broadcast.targets).chain(&state.open_tabs),
                |id| state.agents.contains_key(id),
            )
            .into_iter()
            .filter(|id| state.agents.contains_key(*id))
            .collect();

            if candidates.is_empty() && ui.min_rect().height() <= caption_only {
                menu_message(ui, p, "No open tabs available");
            }
            if !candidates.is_empty() {
                if ui.min_rect().height() > caption_only {
                    menu_separator(ui, p);
                }
                let targeted = state.broadcast.target_lookup(candidates.len());
                let row_h = menu_row_height();
                let max_h = (ui.ctx().viewport_rect().height() - 160.0).clamp(row_h, 260.0);
                let row_radius = if p.win2k || p.macos9 || p.nextstep {
                    CornerRadius::ZERO
                } else if p.winxp {
                    CornerRadius::same(2)
                } else {
                    CornerRadius::same(5)
                };
                egui::ScrollArea::vertical()
                    .id_salt("broadcast_targets")
                    .max_height(max_h)
                    .show_rows(ui, row_h, candidates.len(), |ui, visible| {
                        for &id in &candidates[visible] {
                            let Some(entry) = state.agents.get(id) else {
                                continue;
                            };
                            let checked = targeted(id);
                            let size = Vec2::new(ui.available_width(), row_h);
                            let (r, r_resp) = ui.allocate_exact_size(size, Sense::click());
                            let r_resp = r_resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                            let r_hot = r_resp.has_focus() || pointer_in(ui, r);
                            paint_hover(ui, p, r_resp.id, r, row_radius, r_hot);
                            paint_focus_ring(ui, p, r, &r_resp);
                            r_resp.widget_info(|| {
                                let title = entry.snapshot.display_title();
                                egui::WidgetInfo::selected(egui::Role::CheckBox, true, checked, title)
                            });
                            if r_resp.clicked() {
                                *action = Some(BroadcastAction::Toggle(id.to_owned()));
                            }
                            let rcy = r.center().y;
                            // The box and the name line up with the icons and labels of the rows above.
                            paint_checkbox(ui, p, Pos2::new(r.left() + 15.0, rcy), checked);
                            let tx = r.left() + 30.0;
                            let mut right = r.right() - 8.0;
                            let status = entry.snapshot.agent_status();
                            if status != AgentStatus::Idle {
                                let center = Pos2::new(right - 7.0, rcy);
                                paint_status_indicator(ui.painter(), center, status, p, state.anim_time());
                                right -= 22.0;
                            }
                            if let Some(&color) = group_colors.get(id) {
                                let center = Pos2::new(right - 7.0, rcy);
                                ui.painter().circle_filled(center, 3.0, color);
                                right -= 22.0;
                            }
                            paint_truncated_text(
                                ui.painter(),
                                tx,
                                rcy,
                                (right - tx).max(0.0),
                                entry.snapshot.display_title(),
                                ui_font(Weight::Regular, 13.0),
                                p.foreground,
                            );
                        }
                    });
            }
        });

    width
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AgentEntry;

    #[test]
    fn multi_send_picker_has_an_accessible_button_name_with_or_without_targets() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        let id = egui::Id::unique("multi_send_test");
        for (count, label) in [(0, "Multi-send"), (2, "Multi-send to 2 tabs")] {
            state.broadcast.active = count > 0;
            let mut out = ctx.run_ui(Default::default(), |ui| {
                show_broadcast_picker(ui, &state, &state.palette, 300.0, 36.0, id, count, &mut None);
            });
            let nodes = out.platform_output.accesskit_update.take().unwrap().nodes;
            out.textures_delta.clear();
            assert!(nodes.iter().any(|(_, node)| {
                node.role() == egui::accesskit::Role::Button && node.label() == Some(label)
            }), "missing accessible button named {label}");
        }
    }

    #[test]
    fn summary_visits_each_known_target_once_and_borrows_only_the_first_chips() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        state.broadcast.targets = vec!["missing".into(), "agent-0".into()];
        state.broadcast.active = true;
        assert!(summarize(state.known_broadcast_targets()).is_none());
        for i in 1..1024 {
            let snapshot = AgentSnapshot {
                id: format!("agent-{i}"),
                status: "running".into(),
                pending_permissions: (i % 4 == 0).then(|| vec![Default::default()]),
                ..Default::default()
            };
            state.broadcast.targets.push(snapshot.id.clone());
            state.agents.insert(snapshot.id.clone(), AgentEntry::from_snapshot(snapshot, None));
        }
        let expected = state.broadcast_valid_targets();
        let mut visits = 0;
        let summary = summarize(state.known_broadcast_targets().inspect(|_| visits += 1)).unwrap();
        assert_eq!((visits, summary.count), (1024, expected.len()));
        assert_eq!((summary.running, summary.asking), (769, 255));
        for (i, chip) in summary.chips.into_iter().enumerate() {
            let (id, snapshot, status) = chip.unwrap();
            assert_eq!(id, expected[i]);
            assert!(std::ptr::eq(id, state.broadcast.targets[i + 1].as_str()));
            assert_eq!(status, snapshot.agent_status());
        }
        state.broadcast.active = false;
        assert!(summarize(state.known_broadcast_targets()).is_none());
    }

    #[test]
    fn picker_checks_each_extra_id_once_in_first_seen_order() {
        let open = ["b".to_owned(), "a".to_owned()];
        let more = ["a", "c", "gone", "d", "b"].map(str::to_owned);
        let mut checks = 0;
        let candidates = picker_candidates(&open, more.iter().cycle().take(5000), |id| {
            checks += 1;
            id != "gone"
        });
        assert_eq!(checks, 3);
        assert_eq!(candidates, ["b", "a", "c", "d"]);
    }
}
