use super::details::has_diff;
use super::headers::diff_stats_width;
use super::scroll::scrolling_body;
use super::tools::show_tool_call;
use super::{
    CARD_PAD, ICON_X, LABEL_X, OPEN_CARD_GAP, RowContext, TimelineAction, format_running_tool_badge,
    paint_diff_stats, relative_path, shorten_path, show_diff, show_rule, show_tool_detail,
    themed_radius, tool_target,
};
use crate::display::{home_relative, plural};
use crate::icons::{FileIcon, Icon};
use crate::session::{recall, remember_flag};
use crate::state::{TimelineRow, TimelineRowKind, is_shell_tool_call, is_tool_running_status};
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::timeline_tasks::{BlockDetailsTarget, WorkFilter};
use crate::ui::widgets::{
    IconButton, MenuRow, Tone, cached_no_wrap_galley, context_menu, hairline, has_open_menu,
    menu_row, paint_cached_text, paint_file_icon, paint_focus_ring, paint_hover, paint_icon,
    paint_pulsing_text, paint_spinner, paint_truncated_text, painted_fill, row_galley_top, tooltip,
};
use crate::{flow, pane};
use egui::{
    Align2, CornerRadius, FontId, Margin, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
};
use fastframe_fonts::Weight;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

/// Whether a row joins its neighbours in a work card.
pub(super) fn is_work_card_tool(row: &TimelineRow) -> bool {
    let TimelineRowKind::ToolCall { detail, .. } = &row.kind else {
        return false;
    };
    let kind = detail.as_ref().map_or("", |d| d.kind.as_str());
    !matches!(kind, "sub_agent" | "plan")
}

/// Work-card summary, e.g. "2 reads, 1 edit, 3 commands".
fn work_summary(group: &[TimelineRow]) -> String {
    let mut counts = [("read", 0), ("edit", 0), ("search", 0), ("command", 0), ("other", 0)];
    for row in group {
        let TimelineRowKind::ToolCall { detail, .. } = &row.kind else {
            continue;
        };
        let at = match detail.as_ref().map_or("", |d| d.kind.as_str()) {
            "read" => 0,
            "edit" | "write" => 1,
            "search" | "fetch" => 2,
            "shell" | "worktree_setup" => 3,
            _ => 4,
        };
        counts[at].1 += 1;
    }
    let told = |(name, count): (&str, usize)| match (name, count) {
        (_, 0) => None,
        ("search", count) if count > 1 => Some(format!("{count} searches")),
        ("other", count) => Some(format!("{count} other")),
        (name, count) => Some(plural(count, name)),
    };
    // On its own "other" says nothing.
    let known = counts[..4].iter().any(|(_, count)| *count > 0);
    let parts: Vec<_> = counts.into_iter().filter_map(told).collect();
    if known { parts.join(", ") } else { String::new() }
}

/// What a work card collects about a file its calls edited.
#[derive(Default)]
struct EditedFile<'a> {
    stats: (usize, usize),
    edits: Vec<&'a TimelineRow>,
}

/// Edits already follow timeline order. Check IDs once per card when a file opens.
/// If IDs repeat, keep every matching row in the group.
fn file_edits<'a>(
    group: &'a [TimelineRow],
    edits: &'a [&'a TimelineRow],
    unique: &mut Option<bool>,
) -> Cow<'a, [&'a TimelineRow]> {
    if edits.len() == group.len() || *unique.get_or_insert_with(|| {
        let mut seen = HashSet::with_capacity(group.len());
        group.iter().all(|row| seen.insert(row.id))
    }) {
        return Cow::Borrowed(edits);
    }
    let ids: HashSet<_> = edits.iter().map(|row| row.id).collect();
    Cow::Owned(group.iter().filter(|row| ids.contains(&row.id)).collect())
}

/// A run of tool calls as one card: what they did, and the files they edited. Clicking the header
/// opens the calls in the details panel (or inline when the panel is off); clicking a file row
/// expands its diff inline beneath that file.
pub(super) fn show_work_card(ui: &mut Ui, group: &mut [TimelineRow], ctx: &RowContext<'_>) {
    const FEW_FILES: usize = 4;
    let p = ctx.p;
    let id = group[0].id;
    let (mut running, mut running_shell_badge, mut failed, mut unfinished) = (None, None, 0, 0);
    let mut files: BTreeMap<&str, EditedFile<'_>> = BTreeMap::new();
    for row in &*group {
        let TimelineRowKind::ToolCall {
            name,
            status,
            summary,
            detail,
            error,
            timing,
            diff_stats,
            ..
        } = &row.kind
        else {
            continue;
        };
        if is_tool_running_status(status) {
            if ctx.live {
                let (target, _) = tool_target(summary, detail.as_deref(), ctx.cwd);
                running = Some(if target.is_empty() {
                    name.clone()
                } else {
                    format!("{name}  {target}")
                });
                if is_shell_tool_call(name, detail.as_deref()) {
                    let wait = crate::core_services::activity_presentation().project_wait(
                        hexu_activity_api::WaitTimingInput {
                            now_secs: ctx.now_secs,
                            start_ms: timing.start_ms,
                            row_ts_secs: row.ts_secs,
                            last_update_ms: timing.last_update_ms,
                            live: ctx.live,
                        },
                    );
                    running_shell_badge =
                        Some((format_running_tool_badge(wait.elapsed_secs), wait.warn_quiet));
                }
            } else {
                unfinished += 1;
            }
        }
        failed += usize::from(
            crate::core_services::activity_presentation().classify_tool_phase(status)
                == hexu_activity_api::ToolPhase::Failed
                || error.as_deref().is_some_and(|s| !s.trim().is_empty()),
        );
        let edited = detail
            .as_ref()
            .filter(|d| matches!(d.kind.as_str(), "edit" | "write"))
            .and_then(|d| d.file_path.as_ref().or(d.path.as_ref()));
        if let Some(path) = edited {
            let file = files.entry(path).or_default();
            file.stats.0 += diff_stats.0;
            file.stats.1 += diff_stats.1;
            file.edits.push(row);
        }
    }

    let open_calls = |filter| {
        let agent_id = ctx.agent_id.to_owned();
        let row_ids = group.iter().map(|row| row.id).collect();
        let target = BlockDetailsTarget::WorkCard { agent_id, row_ids, filter };
        *ctx.action.borrow_mut() = Some(TimelineAction::OpenDetails(target));
    };
    let key = format!("timeline_tasks/work/{id:016x}");
    let inline = !ctx.opts.block_details_panel;
    let mut open = inline && recall::<bool>(&key).unwrap_or(false);

    ui.add_space(OPEN_CARD_GAP);
    let frame = ui.painter().add(Shape::Noop);
    let top = ui.cursor().min;
    let width = ui.available_width();
    let widget = ui.scope_id().with(("work_card", id));

    let (row, _) = ui.allocate_exact_size(Vec2::new(width, ui_row(36.0)), Sense::hover());
    let resp = ui
        .interact(row, widget, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let hovered = resp.hovered() || resp.has_focus();
    let below = !files.is_empty() || open;
    let card_r = themed_radius(p, 8);
    let r = card_r.nw;
    let radius = CornerRadius {
        nw: r,
        ne: r,
        sw: if below { 0 } else { r },
        se: if below { 0 } else { r },
    };
    paint_hover(ui, p, resp.id, row, radius, hovered);
    if resp.has_focus() {
        ui.painter().rect_stroke(
            row,
            radius,
            Stroke::new(1.0, p.border_focus),
            StrokeKind::Inside,
        );
    }
    let cy = row.center().y;
    let slot = Pos2::new(row.left() + CARD_PAD + ICON_X, cy);
    if running.is_some() {
        paint_spinner(ui.painter(), slot, 5.5, p.dot_running, ctx.anim_time);
    } else {
        paint_icon(ui, Icon::Summary, slot, 16.0, p.foreground_muted);
    }
    let mark = Pos2::new(row.right() - CARD_PAD - 8.0, cy);
    let mark_icon = match (inline, open) {
        (false, _) => Icon::PanelRight,
        (true, false) => Icon::ChevronRight,
        (true, true) => Icon::ChevronDown,
    };
    let mark_tint = if hovered { p.foreground } else { p.foreground_muted };
    paint_icon(ui, mark_icon, mark, 14.0, mark_tint);

    let left = row.left() + CARD_PAD + LABEL_X;
    let min_badge_x = left + 24.0;
    let mut right = mark.x - 16.0;
    let mut show_failed = false;
    let mut failed_hovered = false;
    if failed > 0 {
        let font = ui_font(Weight::Medium, 11.0);
        let text_str = format!("{failed} failed");
        let badge_sense = if inline { Sense::hover() } else { Sense::click() };
        let measured = cached_no_wrap_galley(ui.painter(), &text_str, font.clone(), p.status_danger);
        let size = Vec2::new((measured.size().x + 12.0).ceil(), ui_row(18.0));
        if right - size.x >= min_badge_x {
            let badge = Rect::from_min_size(Pos2::new(right - size.x, cy - size.y * 0.5), size);
            let resp = ui.interact(badge, widget.with("failed"), badge_sense);
            let resp = if inline { resp } else { resp.on_hover_cursor(egui::CursorIcon::PointingHand) };
            failed_hovered = resp.contains_pointer();
            let strength = if !inline && (resp.hovered() || resp.has_focus()) { 0.24 } else { 0.14 };
            let fill = p.dot_danger.gamma_multiply(strength);
            let danger_ink = p.status_text(p.status_danger, p.surface1.blend(fill));
            let text = cached_no_wrap_galley(ui.painter(), &text_str, font, danger_ink);
            let badge_r = themed_radius(p, 5);
            ui.painter().rect_filled(badge, badge_r, fill);
            if !inline && resp.has_focus() {
                ui.painter().rect_stroke(
                    badge,
                    badge_r,
                    Stroke::new(1.0, p.border_focus),
                    StrokeKind::Inside,
                );
            }
            let at = Pos2::new(
                badge.center().x - text.size().x * 0.5,
                row_galley_top(ui.painter(), badge.center().y, &text),
            );
            let role = if inline { egui::Role::Label } else { egui::Role::Button };
            resp.widget_info(|| egui::WidgetInfo::labeled(role, ui.is_enabled(), text.text()));
            ui.painter().galley(at, text, danger_ink);
            right = badge.left() - 10.0;
            show_failed = !inline && resp.clicked();
            if !inline {
                tooltip(resp, p, "Show failed calls", None);
            }
        }
    }
    if let Some((badge_text, warn)) = &running_shell_badge {
        pane::changes_in(1);
        let tone = if *warn { Tone::Warning } else { Tone::Info };
        let badge_fill = tone.badge_fill(p);
        let ink = p.status_text(tone.color(p), p.surface1.blend(badge_fill));
        let font = ui_font(Weight::Medium, 11.0);
        let text = cached_no_wrap_galley(ui.painter(), badge_text, font, ink);
        let size = Vec2::new((text.size().x + 12.0).ceil(), ui_row(18.0));
        if right - size.x >= min_badge_x {
            let badge = Rect::from_min_size(Pos2::new(right - size.x, cy - size.y * 0.5), size);
            ui.painter()
                .rect_filled(badge, themed_radius(p, 5), badge_fill);
            let at = Pos2::new(
                badge.center().x - text.size().x * 0.5,
                row_galley_top(ui.painter(), badge.center().y, &text),
            );
            ui.painter().galley(at, text, ink);
            right = badge.left() - 10.0;
        }
    }
    if unfinished > 0 && running.is_none() {
        let font = ui_font(Weight::Medium, 11.0);
        let text = format!("{unfinished} unfinished");
        let badge_fill = Tone::Warning.badge_fill(p);
        let warn_ink = p.status_text(Tone::Warning.color(p), p.surface1.blend(badge_fill));
        let text = cached_no_wrap_galley(ui.painter(), &text, font, warn_ink);
        let size = Vec2::new((text.size().x + 12.0).ceil(), ui_row(18.0));
        if right - size.x >= min_badge_x {
            let badge = Rect::from_min_size(Pos2::new(right - size.x, cy - size.y * 0.5), size);
            ui.painter()
                .rect_filled(badge, themed_radius(p, 5), badge_fill);
            let at = Pos2::new(
                badge.center().x - text.size().x * 0.5,
                row_galley_top(ui.painter(), badge.center().y, &text),
            );
            ui.painter().galley(at, text, warn_ink);
            right = badge.left() - 10.0;
        }
    }
    let label_room = (right - left).max(0.0);
    let label = plural(group.len(), "tool call");
    let font = ui_font(Weight::Medium, 13.0);
    let label_full_w = cached_no_wrap_galley(ui.painter(), &label, font.clone(), p.foreground)
        .size()
        .x;
    let label_w = if running.is_some() {
        let (base, bright) = (p.foreground_muted, p.foreground);
        paint_pulsing_text(ui.painter(), left, cy, label_room, &label, font, base, bright, ctx.anim_time)
    } else {
        paint_truncated_text(ui.painter(), left, cy, label_room, &label, font, p.foreground)
    };
    let label_cut = label_full_w > label_room + 0.5;
    let after = left + label_w + 10.0;
    let note = running.unwrap_or_else(|| work_summary(group));
    let note_room = (right - after).max(0.0);
    let mut note_cut = false;
    if !note.is_empty() {
        if note_room > 12.0 {
            let font = ui_font(Weight::Regular, 13.0);
            let color = p.foreground_extra_muted;
            let note_full_w = cached_no_wrap_galley(ui.painter(), &note, font.clone(), color)
                .size()
                .x;
            note_cut = note_full_w > note_room + 0.5;
            paint_truncated_text(ui.painter(), after, cy, note_room, &note, font, color);
        } else {
            note_cut = true;
        }
    }
    resp.widget_info(|| {
        if inline {
            egui::WidgetInfo::selected(egui::Role::DisclosureTriangle, ui.is_enabled(), open, &label)
        } else {
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label)
        }
    });
    if inline {
        ui.ctx()
            .accesskit_node_builder(resp.id, |node| node.set_expanded(open));
    }
    let resp = if !failed_hovered {
        if label_cut || note_cut {
            let full = if note.is_empty() {
                label.clone()
            } else {
                format!("{label} · {note}")
            };
            let tip = if inline {
                full
            } else {
                format!("{full} · Open in the details panel")
            };
            tooltip(resp, p, &tip, None)
        } else if !inline {
            tooltip(resp, p, "Open in the details panel", None)
        } else {
            resp
        }
    } else {
        resp
    };
    if show_failed {
        open_calls(WorkFilter::Failed);
    } else if resp.clicked() {
        if inline {
            open = !open;
            remember_flag(&key, open);
            ctx.toggled.set(true);
        } else {
            open_calls(WorkFilter::All);
        }
    }

    if !files.is_empty() {
        hairline(ui, p);
        ui.add_space(4.0);
        let files_key = format!("timeline_tasks/work/files/{id:016x}");
        let mut listed = files.len() <= FEW_FILES || recall::<bool>(&files_key).unwrap_or(false);
        if files.len() > FEW_FILES {
            let stats = files.values().fold((0, 0), |sum, f| (sum.0 + f.stats.0, sum.1 + f.stats.1));
            let title = format!("{} edited", plural(files.len(), "file"));
            let chevron = if listed { Icon::ChevronDown } else { Icon::ChevronRight };
            let mut title_cut = false;
            let resp = work_card_row(ui, p, widget.with("files"), &title, listed, |ui, inner, hot| {
                let cy = inner.center().y;
                let slot = Pos2::new(inner.left() + ICON_X, cy);
                let color = if hot { p.foreground } else { p.foreground_muted };
                paint_icon(ui, chevron, slot, 14.0, color);
                let left = inner.left() + LABEL_X;
                let min_tail_x = left + 24.0;
                let mut right = inner.right();
                let stats_w = diff_stats_width(ui, p, stats);
                if stats_w > 0.0 && right - stats_w >= min_tail_x {
                    right -= paint_diff_stats(ui, p, right, cy, stats);
                }
                let room = (right - left).max(0.0);
                let font = ui_font(Weight::Regular, 13.0);
                let full_w = cached_no_wrap_galley(ui.painter(), &title, font.clone(), color)
                    .size()
                    .x;
                title_cut = full_w > room + 0.5;
                paint_truncated_text(ui.painter(), left, cy, room, &title, font, color);
            });
            if resp.clicked() {
                listed = !listed;
                remember_flag(&files_key, listed);
                ctx.toggled.set(true);
            }
            flow::opens(&resp);
            if title_cut {
                tooltip(resp, p, &title, None);
            }
        }
        let mut unique = None;
        for (&path, file) in files.iter().filter(|_| listed) {
            let shown = home_relative(Path::new(relative_path(path, ctx.cwd)));
            let file_key = work_card_file_key(id, path);
            let mut file_open = recall::<bool>(&file_key).unwrap_or(false);
            let mut to_panel = false;
            let mut was_shortened = false;
            let resp = work_card_row(ui, p, widget.with(path), &shown, file_open, |ui, inner, hot| {
                let cy = inner.center().y;
                let name = path.rsplit('/').next().unwrap_or(path);
                let slot = Pos2::new(inner.left() + ICON_X, cy);
                if hot || file_open {
                    let chevron = if file_open { Icon::ChevronDown } else { Icon::ChevronRight };
                    paint_icon(ui, chevron, slot, 14.0, p.foreground);
                } else {
                    paint_file_icon(ui, FileIcon::for_name(name), slot, 16.0);
                }
                let left = inner.left() + LABEL_X;
                let min_tail_x = left + 24.0;
                let mut right = inner.right();
                if file_open && !inline {
                    let button = IconButton::new(Icon::PanelRight, "Open in the details panel").small();
                    let at = Pos2::new(right - 8.0, cy);
                    to_panel = button.show_at(ui, p, at, widget.with((path, "panel"))).clicked();
                    right -= 24.0;
                }
                let stats_w = diff_stats_width(ui, p, file.stats);
                if stats_w > 0.0 && right - stats_w >= min_tail_x {
                    right -= paint_diff_stats(ui, p, right, cy, file.stats);
                }
                if file.edits.len() > 1 {
                    let font = ui_font(Weight::Regular, 12.0);
                    let text = plural(file.edits.len(), "edit");
                    let color = p.foreground_extra_muted;
                    let text_w = cached_no_wrap_galley(ui.painter(), &text, font.clone(), color)
                        .size()
                        .x;
                    if right - text_w >= min_tail_x {
                        let at = Pos2::new(right, cy);
                        let painted = paint_cached_text(
                            ui.painter(),
                            at,
                            Align2::RIGHT_CENTER,
                            text,
                            font,
                            color,
                        );
                        right = painted.left() - 12.0;
                    }
                }
                let room = (right - left).max(0.0);
                let font = FontId::monospace(ctx.opts.code_font_size);
                let column = ui.fonts_mut(|f| f.glyph_width(&font, '0')).max(1.0);
                let shortened = shorten_path(&shown, (room / column).max(0.0) as usize);
                let color = if hot || file_open { p.foreground } else { p.foreground_muted };
                let full_w = cached_no_wrap_galley(ui.painter(), &shortened, font.clone(), color)
                    .size()
                    .x;
                was_shortened = shortened.as_ref() != shown.as_str() || full_w > room + 0.5;
                paint_truncated_text(ui.painter(), left, cy, room, &shortened, font, color);
            });
            if resp.clicked() && !to_panel {
                file_open = !file_open;
                remember_flag(&file_key, file_open);
                ctx.toggled.set(true);
            }
            flow::opens(&resp);
            let mut copied_path = false;
            context_menu(&resp, |ui| {
                let mut item = |icon, label: &str| {
                    let row = MenuRow { icon: Some(icon), label, ..Default::default() };
                    menu_row(ui, p, row).clicked()
                };
                if !inline && item(Icon::PanelRight, "Open in the details panel") {
                    to_panel = true;
                } else if item(Icon::Copy, "Copy path") {
                    copied_path = true;
                    *ctx.action.borrow_mut() = Some(TimelineAction::Toast("Copied".to_owned()));
                }
            });
            if was_shortened {
                tooltip(resp, p, &shown, None);
            }
            if copied_path {
                crate::clipboard::write_clipboard_text(ui.ctx(), path);
            }
            if to_panel {
                let target = BlockDetailsTarget::EditedFile {
                    agent_id: ctx.agent_id.to_owned(),
                    path: path.to_owned(),
                    row_ids: file.edits.iter().map(|row| row.id).collect(),
                    show_full_file: false,
                };
                *ctx.action.borrow_mut() = Some(TimelineAction::OpenDetails(target));
            }
            if file_open {
                let edits = file_edits(group, &file.edits, &mut unique);
                show_work_card_file_diff(ui, ctx, id, path, &edits);
            }
        }
        ui.add_space(4.0);
    }

    if inline {
        // The calls come below the files.
        flow::opens_below(row.with_max_y(ui.cursor().top()), &resp);
    }
    if open {
        hairline(ui, p);
        ui.scope_builder(
            egui::UiBuilder::new().ui_stack_info(painted_fill(p.surface1)),
            |ui| {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(CARD_PAD as i8, 6))
                    .show(ui, |ui| {
                        for (i, row) in group.iter_mut().enumerate() {
                            if i > 0 {
                                ui.add_space(ctx.opts.tool_gap);
                            }
                            show_tool_call(ui, row, ctx);
                        }
                    });
            },
        );
    }
    let card = Rect::from_min_max(top, Pos2::new(top.x + width, ui.cursor().top()));
    let stroke = Stroke::new(1.0, p.border);
    let shape =
        egui::epaint::RectShape::new(card, card_r, p.surface1, stroke, StrokeKind::Inside);
    ui.painter().set(frame, shape);
    ui.add_space(OPEN_CARD_GAP);
}

fn work_card_file_key(card_id: u64, path: &str) -> String {
    format!("timeline_tasks/work/file/{card_id:016x}/{path}")
}

/// Inline diff expanded directly beneath a single edited file row inside a work card.
fn show_work_card_file_diff(
    ui: &mut Ui,
    ctx: &RowContext<'_>,
    card_id: u64,
    path: &str,
    edits: &[&TimelineRow],
) {
    let p = ctx.p;
    let style = ctx.detail_style();
    egui::Frame::new()
        .outer_margin(Margin { left: 8, right: 8, top: 2, bottom: 6 })
        .fill(p.surface0)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(themed_radius(p, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            scrolling_body(ui, &format!("work_file/{card_id:016x}/{path}"), |ui| {
                for (i, row) in edits.iter().enumerate() {
                    if i > 0 {
                        show_rule(ui, style);
                    }
                    if let TimelineRowKind::ToolCall { detail, error, .. } = &row.kind {
                        match (detail, error) {
                            (Some(detail), None) if has_diff(detail) => show_diff(ui, detail, style),
                            _ => show_tool_detail(ui, detail.as_deref(), error.as_deref(), style),
                        }
                    }
                }
            });
        });
}

/// A row inside a work card. `content` paints between the card's paddings and is told whether the
/// pointer is on the row.
fn work_card_row(
    ui: &mut Ui,
    p: &Palette,
    id: egui::Id,
    name: &str,
    open: bool,
    content: impl FnOnce(&Ui, Rect, bool),
) -> Response {
    let size = Vec2::new(ui.available_width(), ui_row(26.0));
    let (row, _) = ui.allocate_exact_size(size, Sense::hover());
    let resp = ui
        .interact(row, id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let hot = resp.hovered() || resp.has_focus() || has_open_menu(ui, &resp);
    let fill_rect = row.shrink2(Vec2::new(4.0, 0.0));
    paint_hover(ui, p, id, fill_rect, themed_radius(p, 6), hot);
    paint_focus_ring(ui, p, fill_rect, &resp);
    content(ui, row.shrink2(Vec2::new(CARD_PAD, 0.0)), hot);
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::DisclosureTriangle, ui.is_enabled(), open, name)
    });
    ui.ctx()
        .accesskit_node_builder(resp.id, |node| node.set_expanded(open));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::tests::tool_row;
    use super::super::{Anchor, TimelineOpts};
    use crate::config::{AgentStepsLevel, ChatDisplay, ContentWidthPreset};
    use crate::protocol::ToolCallDetail;
    use crate::session::forget;
    use crate::state::{AgentEntry, RemoteImageState};
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;

    #[test]
    fn inline_diffs_reuse_the_grouped_rows_and_preserve_repeated_ids() {
        let mut rows: Vec<_> = (0..512).map(|id| {
            let mut row = tool_row("edit");
            row.id = id;
            row
        }).collect();
        let all: Vec<_> = rows.iter().collect();
        let mut unique = None;
        let same = file_edits(&rows, &all, &mut unique);
        assert_eq!(same.as_ptr(), all.as_ptr());
        assert_eq!(unique, None);
        for file in all.chunks(8) {
            let found = file_edits(&rows, file, &mut unique);
            assert_eq!(found.as_ptr(), file.as_ptr());
            assert_eq!(found.len(), file.len());
        }
        assert_eq!(unique, Some(true));

        rows[4].id = 1;
        let matching = [&rows[1], &rows[2]];
        let found = file_edits(&rows, &matching, &mut None);
        assert!(found.iter().map(|r| r.id).eq([1, 2, 1]));
    }

    #[test]
    fn a_work_card_counts_its_calls_by_kind() {
        let summary = |kinds: &[&str]| {
            let rows: Vec<_> = kinds.iter().map(|kind| tool_row(kind)).collect();
            work_summary(&rows)
        };
        assert_eq!(
            summary(&["read", "write", "edit", "search", "search", "shell", "unknown"]),
            "1 read, 2 edits, 2 searches, 1 command, 1 other"
        );
        assert_eq!(summary(&["unknown", "unknown"]), "");
    }

    #[test]
    fn clicking_work_card_file_toggles_only_that_files_inline_diff() {
        let card_id = 0x574f_524b_4341_5244;
        let alpha_path = "src/alpha.rs";
        let beta_path = "src/beta.rs";
        let alpha_key = work_card_file_key(card_id, alpha_path);
        let beta_key = work_card_file_key(card_id, beta_path);
        forget(&alpha_key);
        forget(&beta_key);

        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 600.0));
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let agents = HashMap::new();
        let opts = TimelineOpts {
            content_width: ContentWidthPreset::Default,
            user_bubble_percent: 60,
            content_font_size: 14.0,
            code_font_size: 12.0,
            auto_expand_reasoning: false,
            display: ChatDisplay::default(),
            message_gap: 12.0,
            tool_gap: 4.0,
            agent_steps: Some(AgentStepsLevel::Standard),
            tool_icons: true,
            open_failed_calls: true,
            block_details_panel: true,
            rich_turn_footer: false,
            quote_actions: false,
        };

        let make_edit = |id: u64, path: &str, old: &str, new: &str| TimelineRow {
            id,
            time: String::new(),
            ts_secs: None,
            turn_id: None,
            turn_metrics: Vec::new(),
            last_height: 0.0,
            kind: TimelineRowKind::ToolCall {
                call_id: format!("call-{id}"),
                name: "Edit".into(),
                status: "completed".into(),
                summary: path.into(),
                detail: Some(Box::new(ToolCallDetail {
                    kind: "edit".into(),
                    file_path: Some(path.into()),
                    old_string: Some(old.into()),
                    new_string: Some(new.into()),
                    ..Default::default()
                })),
                error: None,
                timing: Default::default(),
                diff_stats: (1, 1),
                expanded: false,
            },
        };
        let mut group = vec![
            make_edit(card_id, alpha_path, "alpha_old\n", "alpha_new\n"),
            make_edit(card_id + 1, beta_path, "beta_old\n", "beta_new\n"),
            TimelineRow {
                id: card_id + 2,
                time: String::new(),
                ts_secs: None,
                turn_id: None,
                turn_metrics: Vec::new(),
                last_height: 0.0,
                kind: TimelineRowKind::ToolCall {
                    call_id: "call-cmd".into(),
                    name: "Bash".into(),
                    status: "completed".into(),
                    summary: "cargo test".into(),
                    detail: Some(Box::new(ToolCallDetail {
                        kind: "shell".into(),
                        command: Some("cargo test".into()),
                        ..Default::default()
                    })),
                    error: None,
                    timing: Default::default(),
                    diff_stats: (0, 0),
                    expanded: false,
                },
            },
        ];

        struct FrameOut {
            texts: Vec<(String, Pos2)>,
            toggled: bool,
            opened_panel: bool,
        }

        let run_frame = |group: &mut [TimelineRow], events: Vec<egui::Event>| -> FrameOut {
            let toggled = Cell::new(false);
            let wanted_top = Cell::new(None);
            let first = Cell::new(None);
            let action = RefCell::new(None);
            let remote_images = HashMap::new();
            let remote_image_requests = RefCell::new(Vec::new());
            let exec_sel = Cell::new(None);
            let exec_jump = Cell::new(None);
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let anchor = Anchor::of(ui, egui::Id::unique("work_card_test_anchor"));
                let row_ctx = RowContext {
                    message_slot: &[],
                    turn_navigation: false,
                    fork_turn: false,
                    p: &p,
                    agent_id: "agent-1",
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
                    now_secs: 0,
                    opts,
                    live: false,
                    can_stop: true,
                    quiet_secs: None,
                    toggled: &toggled,
                    wanted: None,
                    find_key: 0,
                    wanted_top: &wanted_top,
                    first: &first,
                    anchor: &anchor,
                    action: &action,
                    remote_images: &remote_images,
                    remote_image_requests: &remote_image_requests,
                    find_active: false,
                    execution_selection: &exec_sel,
                    execution_jump: &exec_jump,
                };
                show_work_card(ui, group, &row_ctx);
            });
            out.textures_delta.clear();
            let texts = out
                .shapes
                .into_iter()
                .filter_map(|shape| match shape.shape {
                    Shape::Text(text) => Some((text.galley.text().to_owned(), text.pos)),
                    _ => None,
                })
                .collect();
            let opened_panel = matches!(
                action.into_inner(),
                Some(TimelineAction::OpenDetails(_))
            );
            FrameOut { texts, toggled: toggled.get(), opened_panel }
        };

        let click_at = |group: &mut [TimelineRow], pos: Pos2| -> FrameOut {
            let _ = run_frame(
                group,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            run_frame(
                group,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            )
        };

        let find_y = |frame: &FrameOut, needle: &str| -> Option<f32> {
            frame.texts.iter().find(|(t, _)| t.contains(needle)).map(|(_, pos)| pos.y)
        };

        // Initial render: both files are listed, neither diff is expanded.
        let initial = run_frame(&mut group, Vec::new());
        assert!(!initial.opened_panel);
        let alpha_pos = initial
            .texts
            .iter()
            .find(|(t, _)| t.contains(alpha_path))
            .map(|(_, pos)| *pos + Vec2::new(10.0, 6.0))
            .expect("alpha file row should be rendered");
        assert!(find_y(&initial, "alpha_new").is_none());
        assert!(find_y(&initial, "beta_new").is_none());

        // Clicking alpha expands ONLY alpha's diff inline between alpha and beta, without opening
        // the side panel.
        let after_expand = click_at(&mut group, alpha_pos);
        assert!(after_expand.toggled);
        assert!(!after_expand.opened_panel);
        assert_eq!(recall::<bool>(&alpha_key), Some(true));
        assert_eq!(recall::<bool>(&beta_key), None);

        let expanded_view = run_frame(&mut group, Vec::new());
        let alpha_y = find_y(&expanded_view, alpha_path).expect("alpha row");
        let diff_y = find_y(&expanded_view, "alpha_new").expect("alpha inline diff");
        let beta_y = find_y(&expanded_view, beta_path).expect("beta row");
        assert!(
            alpha_y < diff_y && diff_y < beta_y,
            "expected inline diff between alpha ({alpha_y}) and beta ({beta_y}), got {diff_y}"
        );
        assert!(
            find_y(&expanded_view, "beta_new").is_none(),
            "sibling file diff must remain collapsed"
        );

        // Clicking alpha again collapses its inline diff without opening the side panel.
        let after_collapse = click_at(&mut group, alpha_pos);
        assert!(after_collapse.toggled);
        assert!(!after_collapse.opened_panel);
        assert_eq!(recall::<bool>(&alpha_key), None);

        let collapsed_view = run_frame(&mut group, Vec::new());
        assert!(find_y(&collapsed_view, "alpha_new").is_none());
        assert!(find_y(&collapsed_view, "beta_new").is_none());

        forget(&alpha_key);
        forget(&beta_key);
    }

    #[test]
    fn idle_work_card_shows_unfinished_badge_instead_of_running_spinner() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let agents: HashMap<String, AgentEntry> = HashMap::new();
        let remote_images: HashMap<String, RemoteImageState> = HashMap::new();
        let opts = TimelineOpts {
            content_width: ContentWidthPreset::Default,
            user_bubble_percent: 60,
            content_font_size: 14.0,
            code_font_size: 12.0,
            auto_expand_reasoning: false,
            display: ChatDisplay::default(),
            message_gap: 12.0,
            tool_gap: 4.0,
            agent_steps: Some(AgentStepsLevel::Standard),
            tool_icons: true,
            open_failed_calls: true,
            block_details_panel: false,
            rich_turn_footer: false,
            quote_actions: false,
        };

        let mut group = vec![TimelineRow {
            id: 901,
            time: "12:00".into(),
            ts_secs: None,
            last_height: 0.0,
            kind: TimelineRowKind::ToolCall {
                call_id: "stale-running-1".into(),
                name: "shell".into(),
                status: "running".into(),
                summary: "cargo test".into(),
                detail: None,
                error: None,
                timing: Default::default(),
                diff_stats: (0, 0),
                expanded: false,
            },
            turn_id: None,
            turn_metrics: Vec::new(),
        }];

        let render_texts = |group: &mut [TimelineRow], live: bool| -> Vec<String> {
            let toggled = Cell::new(false);
            let wanted_top = Cell::new(None);
            let first = Cell::new(None);
            let action = RefCell::new(None);
            let remote_image_requests = RefCell::new(Vec::new());
            let exec_sel = Cell::new(None);
            let exec_jump = Cell::new(None);
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 240.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let anchor = Anchor::of(ui, egui::Id::unique(("stale_card_test", live)));
                let row_ctx = RowContext {
                    message_slot: &[],
                    turn_navigation: false,
                    fork_turn: false,
                    p: &p,
                    agent_id: "agent-stale",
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
                    now_secs: 0,
                    opts,
                    live,
                    can_stop: true,
                    quiet_secs: None,
                    toggled: &toggled,
                    wanted: None,
                    find_key: 0,
                    wanted_top: &wanted_top,
                    first: &first,
                    anchor: &anchor,
                    action: &action,
                    remote_images: &remote_images,
                    remote_image_requests: &remote_image_requests,
                    find_active: false,
                    execution_selection: &exec_sel,
                    execution_jump: &exec_jump,
                };
                show_work_card(ui, group, &row_ctx);
            });
            out.textures_delta.clear();
            out.shapes
                .into_iter()
                .filter_map(|shape| match shape.shape {
                    Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect()
        };

        let idle_texts = render_texts(&mut group, false);
        assert!(
            idle_texts.iter().any(|t| t.contains("1 unfinished")),
            "idle work card must mark stale running tool unfinished, got: {idle_texts:?}"
        );
        assert!(
            !idle_texts.iter().any(|t| t.contains("shell  cargo test")),
            "idle work card must not render live running tool subtitle, got: {idle_texts:?}"
        );

        let live_texts = render_texts(&mut group, true);
        assert!(
            live_texts.iter().any(|t| t.contains("shell  cargo test")),
            "live work card should render active running tool subtitle, got: {live_texts:?}"
        );
        assert!(
            !live_texts.iter().any(|t| t.contains("unfinished")),
            "live work card must not mark active tool unfinished, got: {live_texts:?}"
        );
    }

    #[test]
    fn narrow_work_card_omits_overlapping_diff_stats_and_edit_counts() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(150.0, 240.0));
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let agents: HashMap<String, AgentEntry> = HashMap::new();
        let remote_images: HashMap<String, RemoteImageState> = HashMap::new();
        let opts = TimelineOpts {
            content_width: ContentWidthPreset::Default,
            user_bubble_percent: 60,
            content_font_size: 14.0,
            code_font_size: 12.0,
            auto_expand_reasoning: false,
            display: ChatDisplay::default(),
            message_gap: 12.0,
            tool_gap: 4.0,
            agent_steps: Some(AgentStepsLevel::Standard),
            tool_icons: true,
            open_failed_calls: true,
            block_details_panel: false,
            rich_turn_footer: false,
            quote_actions: false,
        };
        let make_edit = |id: u64| TimelineRow {
            id,
            time: String::new(),
            ts_secs: None,
            turn_id: None,
            turn_metrics: Vec::new(),
            last_height: 0.0,
            kind: TimelineRowKind::ToolCall {
                call_id: format!("c-{id}"),
                name: "Edit".into(),
                status: "completed".into(),
                summary: "src/very_long_module_name.rs".into(),
                detail: Some(Box::new(ToolCallDetail {
                    kind: "edit".into(),
                    file_path: Some("src/very_long_module_name.rs".into()),
                    ..Default::default()
                })),
                error: None,
                timing: Default::default(),
                diff_stats: (12345, 67890),
                expanded: false,
            },
        };
        let mut group = vec![make_edit(701), make_edit(702)];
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
                ..Default::default()
            },
            |ui| {
                let anchor = Anchor::of(ui, egui::Id::unique("narrow_wc_anchor"));
                let rctx = RowContext {
                    message_slot: &[],
                    turn_navigation: false,
                    fork_turn: false,
                    p: &p,
                    agent_id: "agent-narrow",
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
                    now_secs: 0,
                    opts,
                    live: false,
                    can_stop: true,
                    quiet_secs: None,
                    toggled: &toggled,
                    wanted: None,
                    find_key: 0,
                    wanted_top: &wanted_top,
                    first: &first,
                    anchor: &anchor,
                    action: &action,
                    remote_images: &remote_images,
                    remote_image_requests: &reqs,
                    find_active: false,
                    execution_selection: &exec_sel,
                    execution_jump: &exec_jump,
                };
                show_work_card(ui, &mut group, &rctx);
            },
        );
        out.textures_delta.clear();
        let min_text_x = CARD_PAD + LABEL_X - 1.0;
        for clipped in &out.shapes {
            if let Shape::Text(text) = &clipped.shape {
                assert!(
                    text.pos.x >= min_text_x,
                    "text {:?} overlapped icon column at x={} < {min_text_x}",
                    text.galley.text(),
                    text.pos.x
                );
                assert!(
                    text.pos.x + text.galley.size().x <= screen.right() + 1.0,
                    "text {:?} overflowed narrow work card",
                    text.galley.text()
                );
            }
        }
    }
}
