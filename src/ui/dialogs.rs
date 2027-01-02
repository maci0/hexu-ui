use crate::client::UiCommand;
use crate::display::{plural, single_line_summary};
use crate::icons::Icon;
use crate::loss::Loss;
use crate::state::AppState;
use crate::theme::{Palette, icon_px, ui_font, ui_mono, ui_px, ui_row};
use crate::toast::Toast;
use crate::ui::notifications::plain_markdown_text;
use crate::ui::widgets::{
    ButtonKind, TextButton, Tone, clicked_alone, dialog_buttons, dialog_with_actions, muted,
    notice, segmented_control,
};
use crate::ui::{question, sidebar, titlebar, widgets};
use egui::{CornerRadius, Pos2, Rect, RichText, Stroke, Vec2};
use fastframe_fonts::Weight;
use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;

fn frame_radius(p: &Palette, modern: u8) -> CornerRadius {
    if p.macos9 || p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(modern)
    }
}

fn confirm_modal_seen_key(id: &'static str) -> egui::Id {
    egui::Id::unique(id).with("confirm_modal_seen_pass")
}

fn clear_confirm_modal_seen(ctx: &egui::Context, id: &'static str) {
    ctx.data_mut(|d| d.remove::<u64>(confirm_modal_seen_key(id)));
}

/// Renders a confirmation modal with safe default focus on Cancel when it first opens.
/// Uses [`dialog_with_actions`] and [`clicked_alone`] so double-clicks cannot confirm, Escape
/// cancels, and pressing Enter immediately after opening cancels rather than triggering a
/// destructive action or interacting with a field behind the backdrop.
fn confirm_modal(
    ctx: &egui::Context,
    p: &Palette,
    id: &'static str,
    width: f32,
    title: &str,
    content: impl FnOnce(&mut egui::Ui),
    confirm: TextButton<'_>,
) -> Option<bool> {
    let seen_key = confirm_modal_seen_key(id);
    let pass = ctx.cumulative_pass_nr();
    let last_pass: Option<u64> = ctx.data(|d| d.get_temp(seen_key));
    let just_opened = last_pass.is_none_or(|prev| pass.saturating_sub(prev) > 1);
    let answer = dialog_with_actions(ctx, p, id, width, title, content, |ui| {
        let response = confirm.show(ui, p);
        let cancel_resp = TextButton::new(ButtonKind::Secondary, "Cancel").show(ui, p);
        if just_opened {
            cancel_resp.request_focus();
        }
        let accepted = clicked_alone(&response);
        (accepted || cancel_resp.clicked()).then_some(accepted)
    });
    if answer.is_some() {
        clear_confirm_modal_seen(ctx, id);
    } else {
        ctx.data_mut(|d| d.insert_temp(seen_key, pass));
    }
    answer
}

pub(super) fn show_detach_confirm_modal(ctx: &egui::Context, state: &mut AppState) {
    let Some(agent_id) = state.detach_confirm_agent.clone() else {
        return;
    };
    if !state.can_detach_subagent(&agent_id) {
        state.detach_confirm_agent = None;
        clear_confirm_modal_seen(ctx, "detach_subagent");
        return;
    }
    let p = state.palette;
    let raw_name = state.agents.get(&agent_id).map_or("", |agent| agent.snapshot.display_title());
    let name = single_line_summary(raw_name, 80);
    let title = if name.is_empty() {
        "Detach subagent?".to_owned()
    } else {
        format!("Detach “{name}”?")
    };
    let about = "This subagent will leave its parent and continue in its own tab.";
    let answer = confirm_modal(
        ctx,
        &p,
        "detach_subagent",
        ui_row(420.0),
        &title,
        |ui| {
            ui.add(egui::Label::new(muted(&p, about)).wrap());
        },
        TextButton::new(ButtonKind::Primary, "Detach"),
    );
    if answer.is_some() {
        state.detach_confirm_agent = None;
    }
    if answer == Some(true) {
        state.detach_subagent(agent_id);
    }
}

/// Confirms clearing an unmet goal (active, paused, or blocked) before sending `/goal clear`.
/// Uses [`confirm_modal`] so double-click's second half cannot confirm and Cancel has initial focus.
pub(super) fn show_goal_clear_confirm_modal(ctx: &egui::Context, state: &mut AppState) {
    let Some(agent_id) = state.goal_clear_confirm.clone() else {
        return;
    };
    let Some(goal) = state
        .agent_goal(&agent_id)
        .filter(crate::state::AgentGoal::needs_clear_confirmation)
    else {
        state.goal_clear_confirm = None;
        clear_confirm_modal_seen(ctx, "clear_goal_confirm");
        return;
    };
    let p = state.palette;
    let title = "Clear unmet goal?";
    let answer = confirm_modal(
        ctx,
        &p,
        "clear_goal_confirm",
        ui_row(420.0),
        title,
        |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            widgets::icon_line(
                ui,
                &p,
                Icon::TriangleAlert,
                p.status_text(p.status_warning, p.surface1),
                "This goal is not met yet. Clearing it stops tracking this objective.",
            );
            let objective = plain_markdown_text(goal.objective.trim());
            let objective = objective.trim();
            let reason = goal
                .blocked_reason()
                .map(plain_markdown_text)
                .map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty());
            if !objective.is_empty() || reason.is_some() {
                let room = (ui.ctx().viewport_rect().height() - ui_row(260.0)).max(ui_row(72.0));
                egui::Frame::new()
                    .fill(p.surface0)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(frame_radius(&p, 8))
                    .inner_margin(egui::Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .max_height(room)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 6.0;
                                if !objective.is_empty() {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(objective)
                                                .font(ui_font(Weight::Medium, 13.0))
                                                .color(p.foreground),
                                        )
                                        .wrap(),
                                    );
                                }
                                if let Some(reason) = &reason {
                                    ui.add(
                                        egui::Label::new(muted(&p, format!("Blocked: {reason}")))
                                            .wrap(),
                                    );
                                }
                            });
                    });
            }
        },
        TextButton::new(ButtonKind::Danger, "Clear goal"),
    );
    if answer.is_some() {
        state.goal_clear_confirm = None;
    }
    if answer == Some(true) {
        state.send_goal_command(&agent_id, crate::state::GoalCommand::Clear);
    }
}

/// Confirms creating a new workspace from a folder dropped onto the workspaces sidebar.
pub(super) fn show_drop_workspace_confirm_modal(ctx: &egui::Context, state: &mut AppState) {
    let Some(path) = state.drop_workspace_confirm.front().cloned() else {
        return;
    };
    let p = state.palette;
    let dir = crate::state::attachments::normalize_dropped_dir_path(&path);
    let display_path = crate::display::home_relative(std::path::Path::new(&dir));
    let folder_name = std::path::Path::new(&dir)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or(display_path.as_str());
    let existing_count = state
        .workspaces
        .values()
        .filter(|ws| {
            ws.archiving_at.is_none()
                && crate::state::attachments::same_directory(ws.directory(), &dir)
        })
        .count();
    let remaining = state.drop_workspace_confirm.len().saturating_sub(1);
    let answer = confirm_modal(
        ctx,
        &p,
        "drop_workspace_confirm",
        ui_row(420.0),
        "Create new workspace?",
        |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.add(
                egui::Label::new(muted(&p, "A new workspace will be created in this folder."))
                    .wrap(),
            );
            egui::Frame::new()
                .fill(p.surface0)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(frame_radius(&p, 8))
                .inner_margin(egui::Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let icon_box = icon_px(20.0);
                        let (icon_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(icon_box), egui::Sense::hover());
                        widgets::paint_icon(
                            ui,
                            Icon::FolderOpen,
                            icon_rect.center(),
                            18.0,
                            p.status_text(p.accent_text(), p.surface0),
                        );
                        ui.vertical(|ui| {
                            ui.set_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.add(
                                egui::Label::new(
                                    RichText::new(folder_name)
                                        .font(ui_font(Weight::Medium, 13.0))
                                        .color(p.foreground),
                                )
                                .wrap(),
                            );
                            if display_path != folder_name {
                                ui.add(egui::Label::new(muted(&p, &display_path)).wrap());
                            }
                        });
                    });
                });
            if existing_count > 0 {
                let note = if existing_count == 1 {
                    "A workspace already exists for this folder.".to_owned()
                } else {
                    format!("{existing_count} workspaces already exist for this folder.")
                };
                widgets::icon_line(ui, &p, Icon::Info, p.foreground_muted, &note);
            }
            if remaining > 0 {
                let more = format!("{} queued.", plural(remaining, "more folder"));
                ui.add(egui::Label::new(muted(&p, more)).wrap());
            }
        },
        TextButton::new(ButtonKind::Primary, "Create workspace"),
    );
    if let Some(confirmed) = answer {
        state.drop_workspace_confirm.pop_front();
        state.changes.everything();
        if confirmed {
            state.create_workspace_from_dropped_folder(path);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct LossLayoutKey {
    revision: u64,
    len: usize,
    width_q: u32,
    font_size_bits: u32,
    row_height_bits: u32,
    classic_font: bool,
    ppp_bits: u32,
    atlas_generation: u32,
    ctx_uid: u64,
}

#[derive(Clone, Copy, Debug)]
enum LossRowKind {
    Heading,
    Loss,
}

#[derive(Clone, Copy, Debug)]
struct LossDisplayRow {
    kind: LossRowKind,
    loss_index: usize,
    y: f32,
    height: f32,
}

struct LossLayout {
    rows: Vec<LossDisplayRow>,
    total_height: f32,
}

const LOSS_LAYOUT_CACHE_MAX: usize = 4;

thread_local! {
    static LOSS_LAYOUT_CACHE: RefCell<Vec<(LossLayoutKey, Arc<LossLayout>)>> =
        const { RefCell::new(Vec::new()) };
    #[cfg(test)]
    static LOSS_LAYOUT_BUILDS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    #[cfg(test)]
    static LOSS_VISIBLE_ROWS_DRAWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn loss_layout(
    ui: &egui::Ui,
    p: &Palette,
    revision: u64,
    losses: &[Loss],
    width: f32,
) -> Arc<LossLayout> {
    let (ppp_bits, atlas_generation) = widgets::frame_render_metrics(ui.ctx());
    let key = LossLayoutKey {
        revision,
        len: losses.len(),
        width_q: (width.max(0.0) * 2.0).round() as u32,
        font_size_bits: ui_px(13.0).to_bits(),
        row_height_bits: ui_row(18.0).to_bits(),
        classic_font: p.has_classic_font(),
        ppp_bits,
        atlas_generation,
        ctx_uid: widgets::frame_ctx_uid(),
    };
    if let Some(hit) = LOSS_LAYOUT_CACHE.with_borrow(|cache| {
        cache.iter().find(|(k, _)| *k == key).map(|(_, layout)| Arc::clone(layout))
    }) {
        return hit;
    }
    #[cfg(test)]
    LOSS_LAYOUT_BUILDS.set(LOSS_LAYOUT_BUILDS.get() + 1);

    let heading_font = ui_font(Weight::Medium, 13.0);
    let body_font = ui_font(Weight::Regular, 13.0);
    let heading_h = ui.fonts_mut(|f| f.row_height(&heading_font)).max(ui_row(18.0));
    let text_width = (width - 24.0).max(0.0);
    let mut rows = Vec::with_capacity(losses.len());
    let mut y = 0.0_f32;
    let mut workspace: Option<&str> = None;
    for (loss_index, loss) in losses.iter().enumerate() {
        let next_ws = loss.workspace.as_deref().map(str::trim).filter(|s| !s.is_empty());
        if next_ws != workspace {
            workspace = next_ws;
            if workspace.is_some() {
                if !rows.is_empty() {
                    y += 12.0;
                }
                rows.push(LossDisplayRow {
                    kind: LossRowKind::Heading,
                    loss_index,
                    y,
                    height: heading_h,
                });
                y += heading_h + 4.0;
            } else if !rows.is_empty() {
                y += 8.0;
            }
        } else if !rows.is_empty() {
            y += 8.0;
        }
        let galley = widgets::wrapped_galley(ui, &loss.text, body_font.clone(), p.foreground, text_width);
        let height = galley.size().y.max(ui_row(18.0));
        rows.push(LossDisplayRow {
            kind: LossRowKind::Loss,
            loss_index,
            y,
            height,
        });
        y += height;
    }
    let layout = Arc::new(LossLayout { rows, total_height: y });
    LOSS_LAYOUT_CACHE.with_borrow_mut(|cache| {
        if cache.len() >= LOSS_LAYOUT_CACHE_MAX {
            cache.remove(0);
        }
        cache.push((key, Arc::clone(&layout)));
    });
    layout
}

/// Asks before something that stops work or deletes files.
pub(super) fn show_loss_question(ctx: &egui::Context, state: &mut AppState) {
    /// Delay dialog so fast checks don't flash.
    const PATIENCE: Duration = Duration::from_millis(300);
    state.poll_terminal_check();
    let Some(question) = &state.loss_question else {
        return;
    };
    let checking = question.checking.is_some();
    if let Some(wait) = question.checking.and_then(|since| PATIENCE.checked_sub(since.elapsed())) {
        ctx.request_repaint_after(wait);
        return;
    }
    let p = state.palette;
    let title = question.title();
    let revision = question.revision();
    let content = |ui: &mut egui::Ui| {
        ui.spacing_mut().item_spacing.y = 8.0;
        if checking {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                widgets::loading_mark(ui, &p);
                ui.add(egui::Label::new(muted(&p, "Checking what would be lost…")).wrap());
            });
        }
        if !question.losses.is_empty() {
            // Keep dialog title and buttons inside window when many workspaces are listed.
            let room = (ui.ctx().viewport_rect().height() - ui_row(240.0)).max(ui_row(72.0));
            egui::ScrollArea::vertical()
                .max_height(room)
                .auto_shrink([false, true])
                .show_viewport(ui, |ui, viewport| {
                    let width = ui.available_width();
                    let layout = loss_layout(ui, &p, revision, &question.losses, width);
                    let (area, _) =
                        ui.allocate_exact_size(Vec2::new(width, layout.total_height), egui::Sense::hover());
                    let first = layout.rows.partition_point(|row| row.y + row.height < viewport.min.y);
                    #[cfg(test)]
                    let mut drawn = 0usize;
                    for row in &layout.rows[first..] {
                        if row.y > viewport.max.y {
                            break;
                        }
                        let row_rect = Rect::from_min_size(
                            Pos2::new(area.left(), area.top() + row.y),
                            Vec2::new(width, row.height),
                        );
                        let loss = &question.losses[row.loss_index];
                        match row.kind {
                            LossRowKind::Heading => {
                                if let Some(ws) = loss
                                    .workspace
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                {
                                    let font = ui_font(Weight::Medium, 13.0);
                                    widgets::paint_truncated_text(
                                        ui.painter(),
                                        row_rect.left(),
                                        row_rect.center().y,
                                        row_rect.width(),
                                        ws,
                                        font.clone(),
                                        p.foreground,
                                    );
                                    if widgets::pointer_in(ui, row_rect) {
                                        let full_w = widgets::cached_no_wrap_galley(
                                            ui.painter(),
                                            ws,
                                            font,
                                            p.foreground,
                                        )
                                        .size()
                                        .x;
                                        if full_w > row_rect.width() + 1.0 {
                                            let resp = ui.interact(
                                                row_rect,
                                                ui.make_persistent_id(("loss_ws_heading", row.loss_index)),
                                                egui::Sense::hover(),
                                            );
                                            widgets::tooltip(resp, &p, ws, None);
                                        }
                                    }
                                }
                            }
                            LossRowKind::Loss => {
                                let mut colors = p;
                                let mut tint = p.status_text(p.status_warning, p.surface1);
                                if loss.icon == Icon::Trash {
                                    tint = p.status_text(p.status_danger, p.surface1);
                                    colors.foreground = tint;
                                }
                                let mut row_ui = ui.new_child(
                                    egui::UiBuilder::new()
                                        .max_rect(row_rect)
                                        .layout(egui::Layout::top_down(egui::Align::Min)),
                                );
                                widgets::icon_line(&mut row_ui, &colors, loss.icon, tint, &loss.text);
                            }
                        }
                        #[cfg(test)]
                        {
                            drawn += 1;
                        }
                    }
                    #[cfg(test)]
                    LOSS_VISIBLE_ROWS_DRAWN.set(drawn);
                });
        } else if !checking && question.kept.is_none() {
            ui.add(
                egui::Label::new(muted(&p, "No running work or uncommitted file changes were found."))
                    .wrap(),
            );
        }
        if let Some(kept) = question.kept {
            ui.add(egui::Label::new(muted(&p, kept)).wrap());
        }
    };
    let confirm = TextButton::new(ButtonKind::Danger, question.confirm_label());
    let confirm = if checking { confirm.busy().enabled(false) } else { confirm };
    if let Some(answer) = confirm_modal(ctx, &p, "loss_question", ui_row(420.0), &title, content, confirm) {
        state.answer_loss_question(answer);
    }
}

/// Confirms removing a saved remote host before deleting it from local settings.
pub(super) fn show_remove_host_confirm_modal(ctx: &egui::Context, state: &mut AppState) {
    let Some((host_id, label)) = state.lan.confirm_remove_host.clone() else {
        return;
    };
    let p = state.palette;
    let display_label = single_line_summary(&label, 80);
    let title = if display_label.is_empty() {
        "Remove saved remote?".to_owned()
    } else {
        format!("Remove “{display_label}”?")
    };
    let content = |ui: &mut egui::Ui| {
        ui.add(
            egui::Label::new(muted(
                &p,
                "This removes the saved remote from this window’s list. You can pair it again anytime.",
            ))
            .wrap(),
        );
    };
    let confirm = TextButton::new(ButtonKind::Danger, "Remove");
    if let Some(answer) = confirm_modal(ctx, &p, "remove_saved_host", ui_row(420.0), &title, content, confirm) {
        state.lan.confirm_remove_host = None;
        if answer {
            if state.config.remove_saved_host(&host_id) {
                state.config.save();
                let done = if display_label.is_empty() {
                    "Removed saved remote".to_owned()
                } else {
                    format!("Removed {display_label}")
                };
                state.show_toast(Toast::done(done));
            }
        }
    }
}

/// Shows the PIN for another daemon on the network that asks to pair. It stays in a corner, as a
/// request from outside must not interrupt what is being typed.
pub(super) fn show_lan_pairing_incoming(ctx: &egui::Context, state: &mut AppState) {
    let now_secs = crate::time::SystemTime::now()
        .duration_since(crate::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    state.lan.incoming.retain(|req| {
        crate::display::parse_iso_secs(&req.expires_at).is_none_or(|exp| exp > now_secs)
    });
    let Some(req) = state.lan.incoming.first().cloned() else {
        return;
    };
    let remaining_secs = crate::display::parse_iso_secs(&req.expires_at)
        .map(|exp| (exp - now_secs).max(0))
        .unwrap_or(120);
    let remaining_reqs = state.lan.incoming.len().saturating_sub(1);
    ctx.request_repaint_after(std::time::Duration::from_secs(1));

    let p = state.palette;
    let blocked_by_overlay = ctx.memory(|m| m.top_modal_layer().is_some())
        || egui::Popup::is_any_open(ctx)
        || widgets::open_question(ctx).is_some()
        || state.command_center.open
        || state.switcher.is_some();
    let mut deny_clicked = !blocked_by_overlay
        && !ctx.egui_wants_keyboard_input()
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let card_width = (ctx.viewport_rect().width() - 32.0).max(180.0).min(ui_row(320.0));
    let area = egui::Area::new(egui::Id::unique("lan_pairing_incoming_modal"))
        .order(egui::Order::Foreground)
        .anchor(
            egui::Align2::RIGHT_TOP,
            Vec2::new(-16.0, titlebar::top_offset(state) + sidebar::BAR_HEIGHT + 16.0),
        );
    area.show(ctx, |ui| {
        const PAD: f32 = 20.0;
        let shown = egui::Frame::NONE
            .fill(p.surface1)
            .stroke(Stroke::new(1.0, p.surface1.blend(p.border_accent)))
            .corner_radius(frame_radius(&p, 12))
            .shadow(p.shadow(ui.visuals().window_shadow))
            .inner_margin(egui::Margin::same(PAD as i8))
            .show(ui, |ui| {
                ui.set_width((card_width - 2.0 * PAD).max(140.0));
                ui.spacing_mut().item_spacing.y = 10.0;
                if (p.win2k && crate::win2k::is_active()) || (p.winxp && crate::winxp::is_active()) {
                    deny_clicked |= super::win2k_window::dialog_caption(ui, "Pairing request", PAD);
                } else {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new("Pairing request")
                                .font(ui_font(Weight::SemiBold, 15.0))
                                .color(p.foreground),
                        )
                        .wrap(),
                    );
                }
                let requester = single_line_summary(&req.requester_label, 80);
                let requester = if requester.is_empty() {
                    "Another device"
                } else {
                    requester.as_str()
                };
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!(
                            "{requester} wants to pair with this daemon."
                        ))
                        .font(ui_font(Weight::Regular, 13.0))
                        .color(p.foreground),
                    )
                    .wrap(),
                );
                let addr = single_line_summary(&req.requester_address, 64);
                let fp = single_line_summary(&req.requester_fingerprint, 64);
                let metadata = match (addr.is_empty(), fp.is_empty()) {
                    (false, false) => Some(format!("{addr} · key {fp}")),
                    (false, true) => Some(addr),
                    (true, false) => Some(format!("Key {fp}")),
                    (true, true) => None,
                };
                if let Some(metadata) = metadata {
                    ui.add(egui::Label::new(muted(&p, metadata)).wrap());
                }
                if req.include_relay {
                    ui.add(
                        egui::Label::new(muted(&p, "It will also be able to connect through the relay."))
                            .wrap(),
                    );
                }
                egui::Frame::NONE
                    .fill(p.surface0)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(frame_radius(&p, 8))
                    .inner_margin(egui::Margin::symmetric(16, 12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.vertical_centered(|ui| {
                            ui.add(
                                egui::Label::new(muted(&p, "Enter this PIN on the other device"))
                                    .wrap(),
                            );
                            ui.add_space(4.0);
                            let pin = single_line_summary(&req.pin, 32);
                            let chars = pin.chars().count();
                            let formatted_pin = if chars >= 4 {
                                let split = pin
                                    .char_indices()
                                    .nth(chars / 2)
                                    .map_or(pin.len(), |(idx, _)| idx);
                                format!("{} {}", &pin[..split], &pin[split..])
                            } else {
                                pin
                            };
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(formatted_pin)
                                        .font(ui_mono(28.0))
                                        .color(p.foreground),
                                )
                                .wrap()
                                .selectable(true),
                            );
                        });
                    });
                let mins = remaining_secs / 60;
                let secs = remaining_secs % 60;
                ui.add(
                    egui::Label::new(muted(
                        &p,
                        format!("Expires in {mins}:{secs:02}. Deny it if it is not yours."),
                    ))
                    .wrap(),
                );
                if remaining_reqs > 0 {
                    ui.add(
                        egui::Label::new(muted(
                            &p,
                            format!("{} queued.", plural(remaining_reqs, "more request")),
                        ))
                        .wrap(),
                    );
                }
                ui.add_space(2.0);
                dialog_buttons(ui, |ui| {
                    let resp = TextButton::new(ButtonKind::Danger, "Deny").show(ui, &p);
                    deny_clicked |= clicked_alone(&resp)
                        || (!blocked_by_overlay
                            && resp.has_focus()
                            && ctx.input_mut(|i| {
                                i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                            }));
                });
            });
        if let Some(g) = p.glass {
            super::glass::paint_glass_overlay_chrome(ui.painter(), shown.response.rect, 12.0, g, 0.92);
        }
    });

    if deny_clicked {
        let pid = req.pairing_id.clone();
        state.lan.incoming.retain(|item| item.pairing_id != pid);
        state.send_cmd(UiCommand::LanPairingCancel { pairing_id: pid });
        state.show_toast(Toast::done("Pairing request denied"));
    }
}

/// Warns the user before enabling YOLO mode.
pub(super) fn show_yolo_confirm_modal(ctx: &egui::Context, state: &mut AppState) {
    if !state.yolo_confirm_open {
        return;
    }
    let p = state.palette;
    const WARNING: &str = "Commands, file edits, tool calls, and plans of every agent are approved without asking you. Agents can change or delete any of your files while this is on.";
    let mut waiting = state
        .sorted_agent_ids
        .iter()
        .filter_map(|id| state.agents.get(id)?.snapshot.pending_permissions.as_deref())
        .flatten()
        .filter(|request| request.auto_approve_answer().is_some());
    let first = waiting.next().map(|first| {
        let title = single_line_summary(&question::short_title(first), 120);
        let title = if title.is_empty() { "Pending permission".to_owned() } else { title };
        let command = question::subject(first)
            .map(|subject| single_line_summary(subject, 120))
            .filter(|text| !text.is_empty());
        (title, command, waiting.count())
    });
    const MINUTES: [(Option<u32>, &str); 4] =
        [(Some(15), "15 min"), (Some(30), "30 min"), (Some(60), "1 hour"), (None, "Until turned off")];
    let mut minutes: Option<u32> = crate::session::recall("yolo/minutes").unwrap_or_default();
    if !MINUTES.iter().any(|(m, _)| *m == minutes) {
        minutes = None;
    }
    let content = |ui: &mut egui::Ui| {
        notice(ui, &p, Icon::TriangleAlert, Tone::Warning, WARNING);
        ui.add_space(8.0);
        if let Some((title, command, more)) = &first {
            let more = if *more > 0 { format!(" and {more} more") } else { String::new() };
            ui.add(egui::Label::new(muted(&p, format!("Approves now: {title}{more}"))).wrap());
            if let Some(command) = command {
                ui.add_space(4.0);
                egui::Frame::new()
                    .fill(if p.classic_controls() { p.surface0 } else { p.surface2 })
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(frame_radius(&p, 6))
                    .inner_margin(egui::Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let text = RichText::new(command).font(ui_mono(12.0)).color(p.foreground);
                        ui.add(egui::Label::new(text).wrap());
                    });
            }
            ui.add_space(8.0);
        }
        ui.add(egui::Label::new(muted(&p, "Questions still wait for your answer.")).wrap());
        ui.add_space(12.0);
        ui.add(egui::Label::new(muted(&p, "Stays on for")).wrap());
        ui.add_space(4.0);
        if let Some(picked) = segmented_control(ui, &p, &MINUTES, minutes) {
            minutes = picked;
            crate::session::remember("yolo/minutes", picked);
        }
    };
    let enable = TextButton::new(ButtonKind::Danger, "Enable YOLO mode").icon(Icon::Zap);
    match confirm_modal(
        ctx,
        &p,
        "paseo_yolo_confirm_panel",
        ui_row(460.0),
        "Enable YOLO mode?",
        content,
        enable,
    ) {
        Some(true) => state.enable_yolo_mode_for(minutes),
        Some(false) => state.yolo_confirm_open = false,
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::DaemonClientHandle;
    use crate::protocol::LanPairingIncoming;
    use crate::theme::ThemeKind;
    use egui::{Event, Key, Modifiers, RawInput};

    fn test_state() -> (egui::Context, AppState, tokio::sync::mpsc::UnboundedReceiver<UiCommand>) {
        let ctx = egui::Context::default();
        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (_ev_tx, event_rx) = crossbeam_channel::unbounded();
        let state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            ThemeKind::PaseoDark,
            fastframe_text::detect(),
            Some(DaemonClientHandle { cmd_tx, event_rx }),
            crate::config::AppConfig::default(),
        );
        (ctx, state, cmd_rx)
    }

    fn key_events(key: Key) -> Vec<Event> {
        vec![Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]
    }

    fn run(
        ctx: &egui::Context,
        size: Vec2,
        events: Vec<Event>,
        f: impl FnMut(&egui::Context),
    ) -> Vec<String> {
        let mut f = f;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            focused: true,
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| f(ui.ctx()));
        out.textures_delta.clear();
        out.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn confirm_modal_focuses_cancel_so_enter_cancels_safely() {
        let (ctx, mut state, _rx) = test_state();
        state.yolo_confirm_open = true;

        // Opening frame focuses Cancel without confirming or dismissing immediately.
        run(&ctx, Vec2::new(900.0, 700.0), Vec::new(), |ctx| {
            show_yolo_confirm_modal(ctx, &mut state);
        });
        assert!(state.yolo_confirm_open);
        assert!(!state.yolo_mode);

        // Pressing Enter activates the focused Cancel button, never enabling YOLO mode.
        run(&ctx, Vec2::new(900.0, 700.0), key_events(Key::Enter), |ctx| {
            show_yolo_confirm_modal(ctx, &mut state);
        });
        assert!(!state.yolo_confirm_open);
        assert!(!state.yolo_mode);
    }

    #[test]
    fn lan_pairing_incoming_denies_on_escape_when_not_typing_and_preserves_typing() {
        let (ctx, mut state, mut rx) = test_state();
        state.lan.incoming.push(LanPairingIncoming {
            pairing_id: "pair-1".into(),
            pin: "123456".into(),
            requester_label: "Laptop".into(),
            requester_address: "10.0.0.4".into(),
            requester_fingerprint: "abcd1234".into(),
            include_relay: false,
            expires_at: "2099-01-01T00:00:00Z".into(),
        });

        let texts = run(&ctx, Vec2::new(900.0, 700.0), Vec::new(), |ctx| {
            show_lan_pairing_incoming(ctx, &mut state);
        });
        assert!(texts.iter().any(|t| t == "123 456"), "PIN should be split in half: {texts:?}");
        assert_eq!(state.lan.incoming.len(), 1);

        // Escape when no text input is focused denies the incoming pairing request.
        run(&ctx, Vec2::new(900.0, 700.0), key_events(Key::Escape), |ctx| {
            show_lan_pairing_incoming(ctx, &mut state);
        });
        assert!(state.lan.incoming.is_empty());
        assert!(matches!(
            rx.try_recv(),
            Ok(UiCommand::LanPairingCancel { pairing_id }) if pairing_id == "pair-1"
        ));
    }

    #[test]
    fn loss_question_caches_layout_and_virtualizes_visible_rows() {
        let (ctx, mut state, _rx) = test_state();
        state.ask_to_delete_file("/repo".into(), "a.rs".into(), false);
        let q = state.loss_question.as_mut().unwrap();
        q.losses = (0..120)
            .map(|i| Loss {
                icon: if i % 3 == 0 { Icon::Trash } else { Icon::CircleStop },
                text: format!("Warning item {i} will be affected"),
                workspace: Some(format!("workspace-{}", i / 4)),
            })
            .collect();

        LOSS_LAYOUT_CACHE.with_borrow_mut(Vec::clear);
        LOSS_LAYOUT_BUILDS.set(0);
        LOSS_VISIBLE_ROWS_DRAWN.set(0);

        // Frame 1 builds layout once.
        run(&ctx, Vec2::new(900.0, 500.0), Vec::new(), |ctx| {
            show_loss_question(ctx, &mut state);
        });
        assert_eq!(LOSS_LAYOUT_BUILDS.get(), 1);
        let drawn = LOSS_VISIBLE_ROWS_DRAWN.get();
        assert!(drawn > 0 && drawn < 30, "expected visible-row culling, drew {drawn} of 150 rows");

        // Frame 2 hits cache with zero rebuilds.
        run(&ctx, Vec2::new(900.0, 500.0), Vec::new(), |ctx| {
            show_loss_question(ctx, &mut state);
        });
        assert_eq!(LOSS_LAYOUT_BUILDS.get(), 1, "steady-state frame must hit loss layout cache");

        // Width change invalidates cache cleanly.
        run(&ctx, Vec2::new(340.0, 500.0), Vec::new(), |ctx| {
            show_loss_question(ctx, &mut state);
        });
        assert_eq!(LOSS_LAYOUT_BUILDS.get(), 2, "width change must rebuild loss layout");
    }

    #[test]
    fn remove_host_confirm_handles_empty_label_cleanly() {
        let (ctx, mut state, _rx) = test_state();
        state.lan.confirm_remove_host = Some(("h1".into(), "   ".into()));
        let texts = run(&ctx, Vec2::new(900.0, 700.0), Vec::new(), |ctx| {
            show_remove_host_confirm_modal(ctx, &mut state);
        });
        assert!(
            texts.iter().any(|t| t == "Remove saved remote?"),
            "expected fallback title, got {texts:?}"
        );
    }

    #[test]
    fn confirm_modal_refocuses_cancel_after_single_pass_reopen() {
        let (ctx, mut state, _rx) = test_state();
        state.yolo_confirm_open = true;

        run(&ctx, Vec2::new(900.0, 700.0), Vec::new(), |ctx| {
            show_yolo_confirm_modal(ctx, &mut state);
        });
        // Close externally for one pass, then reopen on the next pass.
        state.yolo_confirm_open = false;
        run(&ctx, Vec2::new(900.0, 700.0), Vec::new(), |ctx| {
            show_yolo_confirm_modal(ctx, &mut state);
        });
        state.yolo_confirm_open = true;
        run(&ctx, Vec2::new(900.0, 700.0), Vec::new(), |ctx| {
            show_yolo_confirm_modal(ctx, &mut state);
        });
        assert!(state.yolo_confirm_open);

        // Pressing Enter cancels safely instead of confirming.
        run(&ctx, Vec2::new(900.0, 700.0), key_events(Key::Enter), |ctx| {
            show_yolo_confirm_modal(ctx, &mut state);
        });
        assert!(!state.yolo_confirm_open);
        assert!(!state.yolo_mode);
    }

    #[test]
    fn lan_pairing_incoming_does_not_steal_escape_from_blocking_overlays() {
        let (ctx, mut state, mut rx) = test_state();
        state.lan.incoming.push(LanPairingIncoming {
            pairing_id: "pair-2".into(),
            pin: "123456".into(),
            requester_label: "Workstation".into(),
            requester_address: "10.0.0.5\nextra".into(),
            requester_fingerprint: "deadbeef\nline2".into(),
            include_relay: true,
            expires_at: "2099-01-01T00:00:00Z".into(),
        });
        state.command_center.open = true;

        let texts = run(&ctx, Vec2::new(260.0, 500.0), key_events(Key::Escape), |ctx| {
            show_lan_pairing_incoming(ctx, &mut state);
        });
        assert_eq!(
            state.lan.incoming.len(),
            1,
            "Escape while Command Center is open must not deny the pairing card"
        );
        assert!(rx.try_recv().is_err());
        assert!(
            texts.iter().any(|t| t == "10.0.0.5 extra · key deadbeef line2"),
            "metadata should be collapsed to a single line: {texts:?}"
        );

        // Also stays intact while a blocking modal dialog owns the modal layer.
        state.command_center.open = false;
        state.yolo_confirm_open = true;
        run(&ctx, Vec2::new(900.0, 700.0), Vec::new(), |ctx| {
            show_yolo_confirm_modal(ctx, &mut state);
            show_lan_pairing_incoming(ctx, &mut state);
        });
        run(&ctx, Vec2::new(900.0, 700.0), key_events(Key::Escape), |ctx| {
            show_yolo_confirm_modal(ctx, &mut state);
            show_lan_pairing_incoming(ctx, &mut state);
        });
        assert!(!state.yolo_confirm_open);
        assert_eq!(
            state.lan.incoming.len(),
            1,
            "Escape that closes a blocking modal must not also deny the pairing card"
        );
    }

    #[test]
    fn lan_pairing_incoming_renders_across_theme_families_and_skips_blank_loss_headings() {
        for kind in [
            ThemeKind::Light,
            ThemeKind::PaseoDark,
            ThemeKind::HighContrastDark,
            ThemeKind::HighContrastLight,
            ThemeKind::EInk,
            ThemeKind::Windows2000,
            ThemeKind::WinXp,
            ThemeKind::MacOs9,
            ThemeKind::NextStep,
        ] {
            let (ctx, mut state, _rx) = test_state();
            state.palette = Palette::for_theme(kind);
            state.lan.incoming.push(LanPairingIncoming {
                pairing_id: "pair-theme".into(),
                pin: "654321".into(),
                requester_label: "Tablet".into(),
                requester_address: "192.168.1.9".into(),
                requester_fingerprint: "cafebabe".into(),
                include_relay: false,
                expires_at: "2099-01-01T00:00:00Z".into(),
            });
            let texts = run(&ctx, Vec2::new(640.0, 500.0), Vec::new(), |ctx| {
                show_lan_pairing_incoming(ctx, &mut state);
            });
            assert!(
                texts.iter().any(|t| t == "Pairing request"),
                "{kind:?} missing title: {texts:?}"
            );
            assert!(
                texts.iter().any(|t| t == "654 321"),
                "{kind:?} missing formatted PIN: {texts:?}"
            );
        }

        // Whitespace-only workspace labels must not emit blank heading rows.
        let (ctx, mut state, _rx) = test_state();
        state.ask_to_delete_file("/repo".into(), "a.rs".into(), false);
        state.loss_question.as_mut().unwrap().losses = vec![Loss {
            icon: Icon::Trash,
            text: "The file will be deleted".into(),
            workspace: Some("   ".into()),
        }];
        LOSS_LAYOUT_CACHE.with_borrow_mut(Vec::clear);
        LOSS_VISIBLE_ROWS_DRAWN.set(0);
        run(&ctx, Vec2::new(900.0, 500.0), Vec::new(), |ctx| {
            show_loss_question(ctx, &mut state);
        });
        assert_eq!(LOSS_VISIBLE_ROWS_DRAWN.get(), 1);
    }
}
