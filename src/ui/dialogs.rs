use crate::client::UiCommand;
use crate::display::single_line_summary;
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::{ui_font, ui_mono, ui_row};
use crate::toast::Toast;
use crate::ui::notifications::plain_markdown_text;
use crate::ui::widgets::{
    ButtonKind, TextButton, Tone, confirm_dialog, muted, notice, segmented_control,
};
use crate::ui::{question, sidebar, titlebar, widgets};
use crate::win2k;
use crate::winxp;
use egui::{CornerRadius, RichText, Stroke, Vec2};
use fastframe_fonts::Weight;
use std::time::Duration;

pub(super) fn show_detach_confirm_modal(ctx: &egui::Context, state: &mut AppState) {
    let Some(agent_id) = state.detach_confirm_agent.clone() else {
        return;
    };
    if !state.can_detach_subagent(&agent_id) {
        state.detach_confirm_agent = None;
        return;
    }
    let p = state.palette;
    let name = state.agents.get(&agent_id).map_or("", |agent| agent.snapshot.display_title());
    let title = format!("Detach “{name}”?");
    let about = "It leaves its parent and goes on in its own tab.";
    let answer = confirm_dialog(
        ctx,
        &p,
        "detach_subagent",
        420.0,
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
/// Uses [`confirm_dialog`] so double-click's second half cannot confirm.
pub(super) fn show_goal_clear_confirm_modal(ctx: &egui::Context, state: &mut AppState) {
    let Some(agent_id) = state.goal_clear_confirm.clone() else {
        return;
    };
    let Some(goal) = state
        .agent_goal(&agent_id)
        .filter(crate::state::AgentGoal::needs_clear_confirmation)
    else {
        state.goal_clear_confirm = None;
        return;
    };
    let p = state.palette;
    let title = "Clear unmet goal?";
    let answer = confirm_dialog(
        ctx,
        &p,
        "clear_goal_confirm",
        420.0,
        title,
        |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            widgets::icon_line(
                ui,
                &p,
                Icon::TriangleAlert,
                p.status_warning,
                "This goal is not met yet. Clearing it stops tracking this objective.",
            );
            let objective = plain_markdown_text(goal.objective.trim());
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
            if let Some(reason) = goal.blocked_reason() {
                let reason = plain_markdown_text(reason);
                ui.add(egui::Label::new(muted(&p, &format!("Blocked: {reason}"))).wrap());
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
    let folder_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or(dir.as_str());
    let display_path = crate::display::home_relative(std::path::Path::new(&dir));
    let existing_count = state
        .workspaces
        .values()
        .filter(|ws| {
            ws.archiving_at.is_none()
                && crate::state::attachments::same_directory(ws.directory(), &dir)
        })
        .count();
    let remaining = state.drop_workspace_confirm.len().saturating_sub(1);
    let answer = confirm_dialog(
        ctx,
        &p,
        "drop_workspace_confirm",
        420.0,
        "Create new workspace?",
        |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.add(egui::Label::new(muted(&p, "Create a new workspace in this folder?")).wrap());
            egui::Frame::new()
                .fill(p.surface0)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let (icon_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(20.0), egui::Sense::hover());
                        widgets::paint_icon(
                            ui,
                            Icon::FolderOpen,
                            icon_rect.center(),
                            18.0,
                            p.accent_bright,
                        );
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.add(
                                egui::Label::new(
                                    RichText::new(folder_name)
                                        .font(ui_font(Weight::Medium, 13.0))
                                        .color(p.foreground),
                                )
                                .wrap(),
                            );
                            ui.add(egui::Label::new(muted(&p, &display_path)).wrap());
                        });
                    });
                });
            if existing_count > 0 {
                let note = if existing_count == 1 {
                    "A workspace already exists for this folder."
                } else {
                    "Workspaces already exist for this folder."
                };
                widgets::icon_line(ui, &p, Icon::Info, p.foreground_muted, note);
            }
            if remaining > 0 {
                let more = if remaining == 1 {
                    "1 more folder queued.".to_owned()
                } else {
                    format!("{remaining} more folders queued.")
                };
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
    let verb = question.removal.verb();
    let title = format!("{verb} “{}”?", question.name);
    let content = |ui: &mut egui::Ui| {
        if checking {
            ui.label(muted(&p, "Checking what would be lost"));
        }
        ui.spacing_mut().item_spacing.y = 8.0;
        // Keep dialog title and buttons inside window when many workspaces are listed.
        let room = ui.ctx().viewport_rect().height() - ui_row(240.0);
        egui::ScrollArea::vertical().max_height(room).show(ui, |ui| {
            let mut workspace = None;
            for loss in &question.losses {
                if loss.workspace.as_deref() != workspace {
                    workspace = loss.workspace.as_deref();
                    ui.add_space(4.0);
                    let name = egui::RichText::new(workspace.unwrap_or_default());
                    let name = name.font(ui_font(Weight::Medium, 13.0)).color(p.foreground);
                    ui.add(egui::Label::new(name).truncate());
                }
                let mut colors = p;
                let mut tint = p.status_warning;
                if loss.icon == Icon::Trash {
                    tint = p.status_danger;
                    colors.foreground = tint;
                }
                widgets::icon_line(ui, &colors, loss.icon, tint, &loss.text);
            }
        });
        if let Some(kept) = question.kept {
            ui.add_space(4.0);
            ui.label(muted(&p, kept));
        }
    };
    let confirm = TextButton::new(ButtonKind::Danger, question.confirm_label());
    let confirm = if checking { confirm.busy() } else { confirm };
    if let Some(answer) = confirm_dialog(ctx, &p, "loss_question", 420.0, &title, content, confirm) {
        state.answer_loss_question(answer);
    }
}

/// Confirms removing a saved remote host before deleting it from local settings.
pub(super) fn show_remove_host_confirm_modal(ctx: &egui::Context, state: &mut AppState) {
    let Some((host_id, label)) = state.lan.confirm_remove_host.clone() else {
        return;
    };
    let p = state.palette;
    let title = format!("Remove “{label}”?");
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
    if let Some(answer) = confirm_dialog(ctx, &p, "remove_saved_host", 400.0, &title, content, confirm) {
        state.lan.confirm_remove_host = None;
        if answer {
            if state.config.remove_saved_host(&host_id) {
                state.config.save();
                state.show_toast(Toast::done(format!("Removed {label}")));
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
    ctx.request_repaint_after(std::time::Duration::from_secs(1));

    let p = state.palette;
    let mut deny_clicked = false;
    let area = egui::Area::new(egui::Id::unique("lan_pairing_incoming_modal"))
        .order(egui::Order::Foreground)
        .anchor(
            egui::Align2::RIGHT_TOP,
            Vec2::new(-16.0, titlebar::top_offset(state) + sidebar::BAR_HEIGHT + 16.0),
        );
    area.show(ctx, |ui| {
        egui::Frame::NONE
            .fill(p.surface1)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(12))
            .shadow(ui.visuals().window_shadow)
            .inner_margin(egui::Margin::same(20))
            .show(ui, |ui| {
                ui.set_width(320.0);
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.label(
                    egui::RichText::new("Pairing request")
                        .font(ui_font(Weight::SemiBold, 15.0))
                        .color(p.foreground),
                );
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!(
                            "{} wants to pair with this daemon.",
                            req.requester_label
                        ))
                        .font(ui_font(Weight::Regular, 13.0))
                        .color(p.foreground),
                    )
                    .wrap(),
                );
                ui.label(muted(
                    &p,
                    format!("{} · key {}", req.requester_address, req.requester_fingerprint),
                ));
                if req.include_relay {
                    ui.label(muted(&p, "It will also be able to connect through the relay."));
                }
                egui::Frame::NONE
                    .fill(p.surface0)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(16, 12))
                    .show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.label(muted(&p, "Enter this PIN on the other device"));
                            ui.add_space(4.0);
                            let half = req.pin.len() / 2;
                            let (a, b) = req.pin.split_at_checked(half).unwrap_or((&req.pin, ""));
                            ui.label(
                                egui::RichText::new(format!("{a} {b}"))
                                    .font(crate::theme::ui_mono(28.0))
                                    .color(p.foreground),
                            );
                        });
                    });
                let mins = remaining_secs / 60;
                let secs = remaining_secs % 60;
                ui.label(muted(
                    &p,
                    format!("Expires in {mins}:{secs:02}. Deny it if it is not yours."),
                ));
                ui.horizontal(|ui| {
                    deny_clicked = TextButton::new(ButtonKind::Danger, "Deny")
                        .show(ui, &p)
                        .clicked();
                });
            });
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
    const WARNING: &str = "Commands, file edits, tool calls and plans of every agent are approved without asking you. Agents can change or delete any of your files while this is on.";
    let mut waiting = state
        .sorted_agent_ids
        .iter()
        .filter_map(|id| state.agents.get(id)?.snapshot.pending_permissions.as_deref())
        .flatten()
        .filter(|request| request.auto_approve_answer().is_some());
    let first = waiting.next().map(|first| {
        let title = single_line_summary(&question::short_title(first), 120);
        let command = question::subject(first).map(|subject| single_line_summary(subject, 120));
        (title, command, waiting.count())
    });
    const MINUTES: [(Option<u32>, &str); 4] =
        [(Some(15), "15 min"), (Some(30), "30 min"), (Some(60), "1 hour"), (None, "Until turned off")];
    let mut minutes: Option<u32> = crate::session::recall("yolo/minutes").unwrap_or_default();
    let content = |ui: &mut egui::Ui| {
        notice(ui, &p, Icon::TriangleAlert, Tone::Warning, WARNING);
        ui.add_space(8.0);
        if let Some((title, command, more)) = &first {
            let more = if *more > 0 { format!(" and {more} more") } else { String::new() };
            ui.add(egui::Label::new(muted(&p, format!("Approves now: {title}{more}"))).wrap());
            ui.add_space(4.0);
            if let Some(command) = command {
                egui::Frame::new()
                    .fill(if p.win2k { win2k::WINDOW } else if p.winxp { winxp::WINDOW } else { p.surface2 })
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(egui::Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let text = RichText::new(command).font(ui_mono(12.0)).color(p.foreground);
                        ui.add(egui::Label::new(text).wrap());
                    });
                ui.add_space(8.0);
            }
        }
        ui.add(egui::Label::new(muted(&p, "Questions still wait for your answer.")).wrap());
        ui.add_space(12.0);
        ui.label(muted(&p, "Stays on for"));
        ui.add_space(4.0);
        if let Some(picked) = segmented_control(ui, &p, &MINUTES, minutes) {
            minutes = picked;
            crate::session::remember("yolo/minutes", picked);
        }
    };
    let enable = TextButton::new(ButtonKind::Danger, "Enable YOLO mode").icon(Icon::Zap);
    match confirm_dialog(ctx, &p, "hexu_yolo_confirm_panel", 460.0, "Enable YOLO mode?", content, enable) {
        Some(true) => state.enable_yolo_mode_for(minutes),
        Some(false) => state.yolo_confirm_open = false,
        None => {}
    }
}
