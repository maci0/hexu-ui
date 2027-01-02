use super::broadcast::{BroadcastAction, show_broadcast_bar, show_broadcast_picker};
use super::buttons::{send_action_disc, stop_disc};
use super::editor::show_text;
use super::{
    DISC, DraggedSession, attach_button, box_radius, composer_frame, composer_text_well, dictation_disc,
    send_disc, show_attachments, show_dictation_strip,
};
use crate::config::SendBehavior;
use crate::display::plural;
use crate::icons::Icon;
use crate::state::AppState;
use crate::ui::completions::{Completions, session_reference};
use crate::ui::composer_light;
use egui::{CornerRadius, Pos2, Rect, Stroke, StrokeKind, Ui, Vec2};

/// A new tab can still have a selected agent behind it. Bind every edit to the
/// visible target instead of inferring it from the selection.
#[derive(Clone, Copy)]
pub(in crate::ui) enum Target<'a> {
    Draft {
        cwd: Option<&'a str>,
        lack: Option<&'static str>,
    },
    Chat {
        agent_id: &'a str,
        cwd: &'a str,
        is_running: bool,
        target_provider_label: Option<&'a str>,
        queue_switch: bool,
    },
}

impl<'a> Target<'a> {
    pub(super) fn agent_id(self) -> Option<&'a str> {
        match self {
            Self::Draft { .. } => None,
            Self::Chat { agent_id, .. } => Some(agent_id),
        }
    }

    pub(super) fn completions(self) -> Completions<'a> {
        let cwd = match self {
            Self::Draft { cwd, .. } => cwd,
            Self::Chat { cwd, .. } => Some(cwd),
        };
        Completions { agent_id: self.agent_id(), cwd }
    }

    pub(super) fn text(self, state: &mut AppState) -> &mut String {
        match self {
            Self::Draft { .. } => &mut state.new_workspace.prompt,
            Self::Chat { .. } => &mut state.composer_text,
        }
    }

    pub(super) fn images(self, state: &mut AppState) -> &mut Vec<crate::clipboard::PastedImage> {
        match self {
            Self::Draft { .. } => &mut state.new_workspace_images,
            Self::Chat { .. } => &mut state.pasted_images,
        }
    }
}

#[derive(Default)]
pub(in crate::ui) struct InputActions {
    pub(in crate::ui) send: Option<SendBehavior>,
    pub(in crate::ui) clicked: bool,
    pub(super) cancel: bool,
    pub(super) broadcast: Option<BroadcastAction>,
}

fn handle_session_drop(response: &egui::Response, ui: &Ui, state: &mut AppState, agent_id: &str) {
    let Some(source) = response.dnd_hover_payload::<DraggedSession>() else {
        return;
    };
    if source.0 == agent_id {
        return;
    }
    let Some(reference) = session_reference(state, &source.0) else {
        return;
    };
    ui.ctx().set_cursor_icon(egui::CursorIcon::Copy);
    ui.painter().rect_stroke(
        response.rect,
        CornerRadius::same(18),
        Stroke::new(1.0, state.palette.border_focus),
        StrokeKind::Inside,
    );
    if ui.input(|i| i.pointer.primary_released()) && response.dnd_release_payload::<DraggedSession>().is_some() {
        if state.composer_text.ends_with(|c: char| !c.is_whitespace()) {
            state.composer_text.push(' ');
        }
        state.composer_text.push_str(&reference);
        state.composer_text.push(' ');
        state.history_cursor = None;
        state.cursor_to_end = true;
        state.focus_composer = true;
        ui.ctx().request_repaint();
    }
}

/// Shared message surface. The caller binds the settings to draft or session state.
pub(in crate::ui) fn show_input(
    ui: &mut Ui,
    state: &mut AppState,
    target: Target<'_>,
    settings: impl FnOnce(&mut Ui, &mut AppState),
) -> InputActions {
    let p = state.palette;
    let id = match target {
        Target::Draft { .. } => crate::ui::new_workspace::prompt_id(),
        Target::Chat { .. } => super::composer_id(),
    };
    let creating = target.agent_id().is_none() && state.creating;
    let focused = !creating && ui.memory(|m| m.has_focus(id));
    let text = match target {
        Target::Draft { .. } => &state.new_workspace.prompt,
        Target::Chat { .. } => &state.composer_text,
    };
    if state.use_draft_aliases()
        && let Some(preview) = crate::plugins::expand_draft_alias(&state.aliases.aliases, text)
    {
        if target.agent_id().is_none() {
            use crate::ui::widgets::{ButtonKind, CONTROL_HEIGHT, TextButton};
            let row = Vec2::new(ui.available_width(), crate::theme::ui_row(CONTROL_HEIGHT));
            ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let expand = preview.is_ok() && !creating
                    && TextButton::new(ButtonKind::Ghost, "Expand alias").show(ui, &p).clicked();
                super::show_alias_preview(ui, &p, &preview);
                if expand && let Ok(text) = preview {
                    state.new_workspace.prompt = text;
                    state.focus_composer = true;
                    state.cursor_to_end = true;
                }
            });
        } else {
            super::show_alias_preview(ui, &p, &preview);
        }
    }
    show_dictation_strip(ui, state, &p, None, true);
    let (broadcast_count, broadcast) =
        if target.agent_id().is_some() { show_broadcast_bar(ui, state, &p) } else { (0, None) };
    let mut out = InputActions { broadcast, ..Default::default() };
    let mut frame = composer_frame(&p, focused, state.config.density.composer_pad_v());
    if broadcast_count > 1 {
        frame.stroke = Stroke::new(1.0, p.accent_bright.gamma_multiply(if focused { 0.85 } else { 0.55 }));
    }
    let mut text_field = Rect::NOTHING;
    let response = frame
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            out.send = composer_text_well(ui, &p, |ui| {
                ui.add_enabled_ui(!creating, |ui| {
                    show_attachments(ui, target.images(state), &p, id);
                    show_text(ui, state, &p, id, focused, target, broadcast_count)
                })
                .inner
            });
            text_field = ui.min_rect();
            crate::e2e::record_rect("composer_input", text_field);
            let local_command = target.agent_id().is_some() && state.composer_text.trim_start().starts_with('!');
            if local_command {
                ui.colored_label(
                    p.foreground_muted,
                    egui::RichText::new("Local shell command · runs without sending to model").small(),
                );
            }
            ui.add_space(8.0);
            let bar = super::toolbar_row(ui);
            let cy = bar.center().y;
            if !creating {
                attach_button(ui, state, &p, bar, id);
            }
            let can_send = !target.text(state).trim().is_empty() || !target.images(state).is_empty();
            let disc_at = Pos2::new(bar.right() - DISC * 0.5, cy);
            crate::e2e::record_rect("composer_send", Rect::from_center_size(disc_at, Vec2::splat(DISC)));
            match target {
                Target::Draft { lack, .. } => {
                    let new_agent = state.new_workspace.workspace_id.is_some();
                    let empty = !can_send;
                    let waiting_for_dictation =
                        state.dictation.is_transcribing() && !state.space_dictation_targets_other_composer();
                    let send_blocked_empty = waiting_for_dictation && empty;
                    let vm = state.runs_in_microvm();
                    let vm_blocked = vm.then(|| crate::ui::microvm::draft_blocked(ui.ctx(), state)).flatten();
                    let lack = lack.or_else(|| vm_blocked.as_ref().map(|blocked| blocked.reason()));
                    let label = lack.unwrap_or(if send_blocked_empty {
                        "Waiting for transcription"
                    } else {
                        match (new_agent, empty) {
                            _ if vm => "Run in microVM",
                            (true, true) => "Start agent without a message",
                            (true, false) => "Start agent",
                            (false, true) => "Create workspace without a message",
                            (false, false) => "Create workspace",
                        }
                    });
                    let keys = state.config.send_shortcut.label();
                    if creating {
                        crate::ui::new_workspace::busy_disc(ui, &p, disc_at, id, new_agent);
                    } else if send_disc(
                        ui,
                        &p,
                        disc_at,
                        id,
                        label,
                        keys,
                        lack.is_none() && !send_blocked_empty && !(vm && empty),
                    ) {
                        out.clicked = true;
                        out.send = Some(state.config.send_behavior);
                    }
                }
                Target::Chat { is_running, target_provider_label, queue_switch, .. } => {
                    if is_running && !can_send && broadcast_count <= 1 {
                        out.cancel = stop_disc(ui, &p, disc_at, id);
                    } else {
                        let keys = state.config.send_shortcut.label();
                        let (icon, label) = if local_command {
                            (Icon::SquareTerminal, "Run local command".to_owned())
                        } else if state.broadcast.active && broadcast_count > 1 {
                            (Icon::ArrowUp, format!("Send to {}", plural(broadcast_count, "tab")))
                        } else {
                            match (target_provider_label, is_running && can_send) {
                                (Some(target), _) if queue_switch => {
                                    (Icon::Clock, format!("Queue switch to {target}"))
                                }
                                (Some(target), _) => (Icon::ArrowUp, format!("Send and switch to {target}")),
                                (None, true) => {
                                    let (icon, label) = match state.config.send_behavior {
                                        SendBehavior::Steer => (Icon::ArrowRight, "Send into the current turn"),
                                        SendBehavior::Queue => (Icon::Clock, "Send after the current turn"),
                                        SendBehavior::Interrupt => (Icon::Zap, "Interrupt and send now"),
                                    };
                                    (icon, label.to_owned())
                                }
                                (None, false) => (Icon::ArrowUp, "Send".to_owned()),
                            }
                        };
                        if send_action_disc(ui, &p, disc_at, id, (icon, &label), keys, can_send) {
                            out.clicked = true;
                            out.send = Some(state.config.send_behavior);
                        }
                    }
                }
            }
            let mic_at = Pos2::new(bar.right() - DISC - 4.0 - DISC * 0.5, cy);
            if !creating && crate::dictation::CAPTURE_AVAILABLE && dictation_disc(ui, state, &p, mic_at, id) {
                state.toggle_dictation(&ui.ctx().clone());
            }
            let mut right = bar.right() - if crate::dictation::CAPTURE_AVAILABLE { 2.0 * DISC } else { DISC };
            if let Some(agent) = target.agent_id() {
                right -= show_broadcast_picker(
                    ui,
                    state,
                    &p,
                    right - 10.0,
                    cy,
                    id,
                    broadcast_count,
                    &mut out.broadcast,
                );
                right -= super::freeze::show(ui, state, agent, id, Pos2::new(right - 14.0, cy));
            }
            let mut toolbar = super::settings_toolbar(ui, bar, right);
            if creating {
                toolbar.disable();
            }
            settings(&mut toolbar, state);
        })
        .response;
    let edge = response.rect;
    if let Some(g) = p.glass {
        crate::ui::glass::paint_glass_overlay_chrome(
            ui.painter(),
            edge,
            f32::from(box_radius(&p)),
            g,
            if focused { 1.0 } else { 0.72 },
        );
    }
    if let Some(agent) = target.agent_id() {
        let lit = if p.nextstep { text_field } else { edge };
        composer_light::show(ui, &p, agent, state.agent_status(agent), lit, box_radius(&p), state.anim_time());
        handle_session_drop(&response, ui, state, agent);
    }
    if focused && target.completions().show(ui, &p, state, id, edge, |s| target.text(s)) {
        state.focus_composer = true;
    }
    out
}
