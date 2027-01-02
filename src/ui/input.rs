use crate::icons::Icon;
use crate::state::{ActiveView, AppState};
use crate::theme::{icon_px, ui_font};
use crate::ui::widgets::paint_icon;
use crate::ui::{browser, bug_reports, composer, explorer, manager_dictation, new_workspace, stroll};
use crate::{media, mermaid};
use egui::{Align2, CornerRadius, Key, Modifiers, Pos2, Rect, Stroke, StrokeKind, Vec2};
use fastframe_fonts::Weight;
use std::time::Duration;

/// Counts a press and release as a click however long they are apart. With egui's limit of 0.8 s, a
/// slow frame between the two loses the click.
pub fn accept_slow_clicks(ctx: &egui::Context) {
    ctx.options_mut(|options| options.input_options.max_click_duration = f64::INFINITY);
}

/// Wheel state held back from background panels while a fullscreen preview modal is open.
pub(super) struct HeldWheel {
    smooth_scroll_delta: Vec2,
    events: Vec<egui::Event>,
}

/// Whether a fullscreen zoomable preview modal owns scrollwheel input this frame.
pub(super) fn is_preview_modal_open(ctx: &egui::Context) -> bool {
    media::is_lightbox_open(ctx) || mermaid::is_fullscreen_open(ctx)
}

/// Stashes wheel input before background scroll areas run so a fullscreen preview modal consumes it.
pub(super) fn hold_preview_wheel(ctx: &egui::Context) -> HeldWheel {
    ctx.input_mut(|i| {
        let smooth_scroll_delta = std::mem::take(&mut i.smooth_scroll_delta);
        let mut events = Vec::new();
        i.events.retain(|ev| {
            if matches!(ev, egui::Event::MouseWheel { .. }) {
                events.push(ev.clone());
                false
            } else {
                true
            }
        });
        HeldWheel { smooth_scroll_delta, events }
    })
}

/// Restores stashed wheel input immediately before the fullscreen preview modal renders.
pub(super) fn restore_preview_wheel(ctx: &egui::Context, held: HeldWheel) {
    ctx.input_mut(|i| {
        i.smooth_scroll_delta += held.smooth_scroll_delta;
        i.events.extend(held.events);
    });
}

pub(crate) enum SpaceHold {
    Waiting { deadline: f64, field: egui::Id, agent: Option<String>, started_focused: bool },
    Held { stream: Option<String> },
    ManagerHeld { started_at: f64 },
}

pub(super) fn handle_space_hold(ctx: &egui::Context, state: &mut AppState, now: f64) {
    use egui::Event;

    // 1. Global Manager dictation shortcut: Ctrl+Space on all platforms
    // works from anywhere in the app (including focused inputs/views) without touching bare Space.
    if let Some(SpaceHold::ManagerHeld { started_at }) = state.space_hold {
        let still_held = (ctx.current_pass_index() > 0 && now == started_at)
            || ctx.input(|i| i.focused && i.key_down(Key::Space) && !i.key_released(Key::Space));
        if !still_held {
            state.space_hold = None;
            let held_to_talk = (now - started_at) >= manager_dictation::HOLD_TO_SEND_THRESHOLD_SECS
                && ctx.input(|i| i.focused && i.key_released(Key::Space) && !i.key_pressed(Key::Escape));
            state.release_manager_dictation_hold(ctx, held_to_talk);
            return;
        }
        ctx.input_mut(|i| {
            i.events.retain(|event| match event {
                Event::Key { key: Key::Space, .. } => false,
                Event::Text(text) => text != " ",
                _ => true,
            });
        });
        return;
    }

    let manager_shortcut_idle = state.manager.dictation.open
        || !state.dictation.is_active()
        || (state.vibe.active
            && state.dictation.phase == crate::dictation::DictationPhase::Listening
            && state.dictation.stream_id().is_none());
    let manager_shortcut_pressed = state.setup.is_none()
        && state.manager_available()
        && manager_shortcut_idle
        && ctx.input(|i| {
            i.focused
                && i.events.iter().any(|event| {
                    matches!(
                        event,
                        Event::Key {
                            key: Key::Space,
                            pressed: true,
                            repeat: false,
                            modifiers,
                            ..
                        } if manager_dictation::is_shortcut_modifiers(*modifiers)
                    )
                })
        });
    if manager_shortcut_pressed {
        if state.manager.dictation.open {
            if state.dictation.is_recording() {
                state.finish_manager_dictation_shortcut(ctx);
            } else if !state.manager.dictation.waiting_for_manager {
                state.toggle_dictation(ctx);
            }
        } else {
            state.open_manager_dictation(ctx);
            if state.manager.dictation.open {
                state.space_hold = Some(SpaceHold::ManagerHeld { started_at: now });
            }
        }
        ctx.input_mut(|i| {
            i.events.retain(|event| match event {
                Event::Key { key: Key::Space, .. } => false,
                Event::Text(text) => text != " ",
                _ => true,
            });
        });
        return;
    }

    // 2. Empty-composer bare Space hold-to-dictate behavior.
    if !ctx.input(|i| i.focused && i.key_down(Key::Space) && !i.key_released(Key::Space)) {
        match state.space_hold.take() {
            Some(SpaceHold::Held { stream: Some(id) })
                if state.dictation.stream_id() == Some(&id) =>
            {
                if state.dictation.is_recording()
                    && ctx.input(|i| i.focused && i.key_released(Key::Space))
                    && let Some(dictation) = &mut state.space_dictation
                {
                    dictation.released = true;
                }
                state.finish_dictation(ctx);
                state.changes.everything();
            }
            Some(SpaceHold::Waiting { field, agent, started_focused: true, .. })
                if ctx.input(|i| i.focused && i.key_released(Key::Space))
                    && agent == state.selected_agent_id
                    && chat_input_field(ctx, state) == Some(field)
                    && ctx.memory(|m| m.has_focus(field)) =>
            {
                let draft = if field == composer::composer_id() {
                    &mut state.composer_text
                } else {
                    &mut state.new_workspace.prompt
                };
                if draft.is_empty() {
                    draft.push(' ');
                    state.changes.everything();
                }
            }
            _ => {}
        }
        return;
    }

    if !matches!(state.space_hold, Some(SpaceHold::Held { .. })) {
        let pending = state.space_hold.take();
        let Some(field) = chat_input_field(ctx, state) else { return };
        if field != composer::composer_id() && field != new_workspace::prompt_id() {
            return;
        }
        let focused = ctx.memory(|m| m.has_focus(field));
        if (!focused
            && (ctx.text_edit_focused()
                || state.terminal_has_focus(ctx)
                || (state.active_view == ActiveView::Conversation && state.find.open)
                || state.manager.dictation.open
                || ctx.memory(|m| m.top_modal_layer().is_some())))
            || state.vibe.active || state.setup.is_some()
            || state.dictation.is_active() || state.has_space_transcript()
            || ctx.input(|i| i.events.iter().any(|event| match event {
                Event::Text(text) => text != " ",
                Event::Paste(_) | Event::Cut => true,
                Event::Key { key, pressed: true, .. } => *key != Key::Space,
                _ => false,
            }))
        {
            return;
        }
        let empty = if field == composer::composer_id() {
            state.composer_text.is_empty() && state.pasted_images.is_empty()
        } else {
            state.new_workspace.prompt.is_empty() && state.new_workspace_images.is_empty()
        };
        let Some(SpaceHold::Waiting { deadline, field: original, ref agent, started_focused }) = pending else {
            if empty && ctx.input(|i| i.events.iter().any(|event| matches!(event,
                Event::Key { key: Key::Space, pressed: true, repeat: false, modifiers, .. }
                if modifiers.is_none()
            ))) {
                let delay = state.config.space_hold_dictation_delay();
                ctx.input_mut(|i| i.events.retain(|event| match event {
                    Event::Key { key: Key::Space, .. } => false,
                    Event::Text(text) => text != " ",
                    _ => true,
                }));
                if delay.is_zero() {
                    start_space_dictation(ctx, state, field, focused);
                } else {
                    state.space_hold = Some(SpaceHold::Waiting {
                        deadline: now + delay.as_secs_f64(),
                        field,
                        agent: state.selected_agent_id.clone(),
                        started_focused: focused,
                    });
                    ctx.request_repaint_after(delay);
                }
            }
            return;
        };
        if original != field || agent != &state.selected_agent_id
            || !empty || (started_focused && !focused)
        {
            return;
        }
        if now < deadline {
            state.space_hold = pending;
            ctx.request_repaint_after(Duration::from_secs_f64(deadline - now));
            ctx.input_mut(|i| i.events.retain(|event| match event {
                Event::Key { key: Key::Space, .. } => false,
                Event::Text(text) => text != " ",
                _ => true,
            }));
            return;
        }
        start_space_dictation(ctx, state, field, started_focused);
    }

    // Key repeat delivers separate key and text events.
    ctx.input_mut(|i| i.events.retain(|event| match event {
        Event::Key { key: Key::Space, .. } => false,
        Event::Text(text) => text != " ",
        _ => true,
    }));
}

fn start_space_dictation(ctx: &egui::Context, state: &mut AppState, field: egui::Id, focused: bool) {
    if !focused {
        state.focus_composer = true;
    }
    let chat = field == composer::composer_id();
    let new_workspace = field == new_workspace::prompt_id();
    state.toggle_dictation(ctx);
    if (chat || new_workspace) && state.dictation.is_recording() {
        let agent_id = chat.then(|| state.selected_agent_id.clone()).flatten();
        state.track_space_dictation(agent_id);
    }
    state.space_hold = Some(SpaceHold::Held {
        stream: state.dictation.stream_id().map(str::to_owned),
    });
    state.changes.everything();
}

fn is_cut_command(modifiers: Modifiers, key: Key) -> bool {
    key == Key::Cut
        || (modifiers.command_only() && key == Key::X)
        || (cfg!(target_os = "windows") && modifiers.shift && key == Key::Delete)
}

fn is_copy_command(modifiers: Modifiers, key: Key) -> bool {
    key == Key::Copy
        || (modifiers.command_only() && key == Key::C)
        || (cfg!(target_os = "windows") && modifiers.ctrl && key == Key::Insert)
}

fn is_paste_command(modifiers: Modifiers, key: Key) -> bool {
    key == Key::Paste
        || (modifiers.command_only() && key == Key::V)
        || (cfg!(target_os = "windows") && modifiers.shift && key == Key::Insert)
}

pub(super) fn chat_input_field(ctx: &egui::Context, state: &AppState) -> Option<egui::Id> {
    let field = match state.active_view {
        ActiveView::Conversation if state.selected_agent_id.is_some() => composer::composer_id(),
        ActiveView::NewWorkspace if !state.creating => new_workspace::prompt_id(),
        ActiveView::BugReports if state.bug_reports.form.open => bug_reports::report_field(),
        _ => return None,
    };
    if state.command_center.open
        || state.add_project.open
        || state.yolo_confirm_open
        || state.detach_confirm_agent.is_some()
        || state.goal_clear_confirm.is_some()
        || !state.drop_workspace_confirm.is_empty()
        || state.is_asking()
        || state.account_dialog.is_some()
        || state.switcher.is_some()
        || state.daemon_control.has_modal()
        || state.manager.resources.confirming()
        || state.manager.dictation.open
        || state.manager.rename_open
        || state.lan.confirm_remove_host.is_some()
        || state.plugin_link.is_some()
        || state.visual_ask.has_modal()
        || browser::is_dialog_open(state)
        || bug_reports::is_question_open(state)
        || explorer::is_diff_open(state)
        || super::turn_changes::preview(ctx).is_some()
        || media::is_lightbox_open(ctx)
        || mermaid::is_fullscreen_open(ctx)
        || crate::markdown::is_file_preview_open(ctx)
        || crate::plugin_aot::is_dialog_open(ctx)
        || stroll::is_open(ctx)
        || egui::Popup::is_any_open(ctx)
    {
        return None;
    }
    Some(field)
}

pub(super) fn can_paste_image_to_chat(ctx: &egui::Context, state: &AppState) -> bool {
    let Some(field) = chat_input_field(ctx, state) else { return false };
    ctx.memory(|m| m.focused() == Some(field)) || !ctx.text_edit_focused()
}

/// Translates clipboard shortcuts (Cut/Copy/Paste) and `Event::PasteImage` before widgets run.
///
/// With `eframe::NativeOptions::clipboard_shortcuts = false` Ctrl+V/Cmd+V come here, so that images
/// copied from browsers (`image/png` + `text/html`) or Spectacle (`image/png` + `text/uri-list`),
/// non-PNG formats and copied image files attach to the chat instead of being swallowed or pasted
/// as HTML/URIs.
pub(super) fn handle_clipboard_events(ctx: &egui::Context, state: &mut AppState) {
    handle_clipboard_events_full(
        ctx,
        state,
        crate::clipboard::read_clipboard_for_chat,
        crate::clipboard::read_clipboard_for_terminal,
        crate::clipboard::read_clipboard_text,
    );
}

#[cfg(test)]
pub(super) fn handle_clipboard_events_with(
    ctx: &egui::Context,
    state: &mut AppState,
    read_chat: impl FnMut(u64) -> Option<crate::clipboard::ClipboardPaste>,
    read_text: impl FnMut() -> Option<String>,
) {
    let read_text = std::cell::RefCell::new(read_text);
    handle_clipboard_events_full(
        ctx,
        state,
        read_chat,
        |_| (read_text.borrow_mut())().map(crate::clipboard::ClipboardTerminalPaste::Text),
        || (read_text.borrow_mut())(),
    );
}

fn handle_clipboard_events_full(
    ctx: &egui::Context,
    state: &mut AppState,
    mut read_chat: impl FnMut(u64) -> Option<crate::clipboard::ClipboardPaste>,
    mut read_terminal: impl FnMut(u64) -> Option<crate::clipboard::ClipboardTerminalPaste>,
    mut read_text: impl FnMut() -> Option<String>,
) {
    let has_relevant = ctx.input(|i| {
        i.events.iter().any(|ev| match ev {
            egui::Event::Copy | egui::Event::PasteImage(_) => true,
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                is_cut_command(*modifiers, *key)
                    || is_copy_command(*modifiers, *key)
                    || is_paste_command(*modifiers, *key)
            }
            _ => false,
        })
    });
    if !has_relevant {
        return;
    }

    let terminal_focused = state.terminal_has_focus(ctx);
    if terminal_focused {
        crate::markdown::reserve_keyboard_copy(ctx);
    }
    let active_terminal = terminal_focused
        .then(|| state.active_terminal_id(Some(ctx)))
        .flatten();
    let board_target = state.board_attachment_target(ctx, true);
    let chat_image_target = board_target.is_none() && !terminal_focused && can_paste_image_to_chat(ctx, state);
    let mut paste_count = 0usize;
    let mut pasted_color_images = Vec::new();

    ctx.input_mut(|i| {
        let old = std::mem::take(&mut i.events);
        i.events.reserve(old.len());
        for ev in old {
            match ev {
                egui::Event::PasteImage(img) if board_target.is_some() || chat_image_target || active_terminal.is_some() => {
                    pasted_color_images.push(img);
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if is_cut_command(modifiers, key) => {
                    i.events.push(egui::Event::Cut);
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if is_copy_command(modifiers, key) => {
                    i.events.push(egui::Event::Copy);
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if is_paste_command(modifiers, key) => {
                    paste_count += 1;
                }
                other => i.events.push(other),
            }
        }
    });

    if let Some(target) = board_target.clone() && !pasted_color_images.is_empty() {
        let images = std::mem::take(&mut pasted_color_images);
        state.stage_board_attachments(ctx, target, move || images.into_iter().map(|image| {
            let image = crate::clipboard::pasted_image_from_color_image(0, &image)
                .ok_or_else(|| "Could not encode clipboard image".to_owned())?;
            Ok(crate::board::AttachmentSource::Bytes("Clipboard.png".into(), image.png_bytes))
        }).collect());
    }
    for color_img in pasted_color_images {
        let next_id = state.next_pasted_image_id;
        if let Some(img) = crate::clipboard::pasted_image_from_color_image(next_id, &color_img) {
            if let Some(tid) = active_terminal.clone() {
                state.next_pasted_image_id += 1;
                state.handle_terminal_paste(
                    tid,
                    crate::clipboard::ClipboardTerminalPaste::Image(img),
                );
            } else {
                state.paste_images([img]);
            }
        }
    }

    let mut pasted_texts = Vec::new();
    for _ in 0..paste_count {
        if let Some(target) = board_target.clone() {
            if let Some(text) = read_text().filter(|text| !text.is_empty()) {
                pasted_texts.push(text);
            } else {
                state.stage_board_attachments(ctx, target, || {
                    crate::clipboard::read_clipboard_image(0).into_iter().map(|image| {
                        Ok(crate::board::AttachmentSource::Bytes("Clipboard.png".into(), image.png_bytes))
                    }).collect()
                });
            }
        } else if chat_image_target {
            match read_chat(state.next_pasted_image_id) {
                Some(crate::clipboard::ClipboardPaste::Images(imgs)) => {
                    state.paste_images(imgs);
                }
                Some(crate::clipboard::ClipboardPaste::Files(paths)) => {
                    state.handle_dropped_paths_for_target(&paths, None);
                }
                Some(crate::clipboard::ClipboardPaste::Text(text)) if !text.is_empty() => {
                    pasted_texts.push(text);
                }
                _ => {}
            }
        } else if let Some(tid) = active_terminal.clone() {
            match read_terminal(state.next_pasted_image_id) {
                Some(crate::clipboard::ClipboardTerminalPaste::Text(text)) if !text.is_empty() => {
                    pasted_texts.push(text);
                }
                Some(other @ (crate::clipboard::ClipboardTerminalPaste::Image(_)
                | crate::clipboard::ClipboardTerminalPaste::Files(_))) => {
                    if matches!(other, crate::clipboard::ClipboardTerminalPaste::Image(_)) {
                        state.next_pasted_image_id += 1;
                    }
                    state.handle_terminal_paste(tid, other);
                }
                _ => {}
            }
        } else if let Some(text) = read_text()
            && !text.is_empty()
        {
            pasted_texts.push(text);
        }
    }

    if !pasted_texts.is_empty() {
        ctx.input_mut(|i| {
            for text in pasted_texts {
                i.events.push(egui::Event::Paste(text));
            }
        });
    }
}

fn overlay_corner_radius(p: &crate::theme::Palette, modern: u8) -> CornerRadius {
    if p.macos9 || p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(modern)
    }
}

fn paint_drop_card(
    ui: &mut egui::Ui,
    p: &crate::theme::Palette,
    icon: Icon,
    accent: egui::Color32,
    border: egui::Color32,
    title: &str,
    subtitle: &str,
    card_w: f32,
    pad: i8,
) {
    let p = &p.on_own_surface();
    let radius = overlay_corner_radius(p, 12);
    let frame = egui::Frame::new()
        .fill(p.surface1)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(radius)
        .shadow(p.shadow(ui.visuals().popup_shadow))
        .inner_margin(egui::Margin::symmetric(pad, pad))
        .show(ui, |ui| {
            ui.set_width((card_w - f32::from(pad) * 2.0).max(40.0));
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                let icon_box = icon_px(24.0) + 2.0;
                let (icon_rect, _) =
                    ui.allocate_exact_size(Vec2::splat(icon_box), egui::Sense::hover());
                paint_icon(ui, icon, icon_rect.center(), 24.0, accent);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(title)
                            .font(ui_font(Weight::Medium, 14.0))
                            .color(p.foreground),
                    )
                    .wrap(),
                );
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(subtitle)
                            .font(ui_font(Weight::Regular, 12.0))
                            .color(p.foreground_muted),
                    )
                    .wrap(),
                );
            });
        });
    if let Some(g) = p.glass {
        super::glass::paint_glass_overlay_chrome(ui.painter(), frame.response.rect, 12.0, g, 0.92);
    }
}

fn paint_sidebar_drop_overlay(ctx: &egui::Context, state: &AppState, sidebar_rect: Rect) {
    let p = state.palette.on_own_surface();
    let is_remote = state.is_remote_host();
    let (icon, accent, border, title, subtitle) = if is_remote {
        let warn = p.status_text(p.status_warning, p.surface1);
        (
            Icon::FolderOpen,
            warn,
            warn,
            "Local host required",
            "Local folders only create workspaces on the local host",
        )
    } else {
        (
            Icon::FolderPlus,
            p.status_text(p.accent_text(), p.surface1),
            p.border_accent,
            "Drop folder to create workspace",
            "You will be asked to confirm before creating",
        )
    };
    egui::Area::new(egui::Id::unique("hexu_sidebar_drop_overlay"))
        .order(egui::Order::Tooltip)
        .fixed_pos(sidebar_rect.min)
        .default_size(sidebar_rect.size())
        .fade_in(false)
        .interactable(false)
        .show(ctx, |ui| {
            ui.set_min_size(sidebar_rect.size());
            ui.set_max_size(sidebar_rect.size());
            let highlight = sidebar_rect.shrink(4.0);
            if highlight.is_positive() {
                let tint = p
                    .surface_sidebar
                    .lerp_to_gamma(accent, 0.14)
                    .gamma_multiply(0.92);
                ui.painter().rect(
                    highlight,
                    overlay_corner_radius(&p, 10),
                    tint,
                    Stroke::new(2.0, border),
                    StrokeKind::Inside,
                );
            }
        });
    let card_w = (sidebar_rect.width() - 24.0)
        .min(300.0)
        .max((sidebar_rect.width() - 12.0).min(180.0))
        .max(80.0);
    egui::Area::new(egui::Id::unique("hexu_sidebar_drop_card"))
        .order(egui::Order::Tooltip)
        .pivot(Align2::CENTER_CENTER)
        .fixed_pos(sidebar_rect.center().round())
        .fade_in(false)
        .interactable(false)
        .show(ctx, |ui| {
            paint_drop_card(ui, &p, icon, accent, border, title, subtitle, card_w, 14);
        });
}

pub(super) fn handle_file_drag_drop(ctx: &egui::Context, state: &mut AppState) {
    let terminal_target = state.active_terminal_id(Some(ctx));
    let board_target = state.board_attachment_target(ctx, false);
    let queued_before = state.drop_workspace_confirm.len();
    state.drain_wayland_dnd_events(terminal_target.clone(), ctx, board_target.clone());
    let hovering = state.wayland_dnd_hovering || ctx.input(|i| !i.raw.hovered_files.is_empty());
    let dnd_pos = state.dnd_pointer_pos(ctx);
    let sidebar_hover_rect = hovering
        .then(|| {
            state
                .sidebar_drop_rect
                .filter(|rect| dnd_pos.is_some_and(|pos| rect.contains(pos)))
        })
        .flatten();
    if let Some(sidebar_rect) = sidebar_hover_rect {
        paint_sidebar_drop_overlay(ctx, state, sidebar_rect);
    } else if hovering {
        let p = state.palette.on_own_surface();
        let is_remote = state.is_remote_host();
        let (icon, title, subtitle) = if board_target.is_some() {
            (Icon::File, "Drop to attach to board", "Files go to the board composer")
        } else {
            match (terminal_target.is_some(), is_remote) {
                (true, true) => (
                    Icon::SquareTerminal,
                    "Drop to upload to terminal",
                    "Files upload to the remote host and insert their path",
                ),
                (true, false) => (
                    Icon::SquareTerminal,
                    "Drop to insert path",
                    "Shell-escaped paths go into the active terminal",
                ),
                (false, true) => (
                    Icon::Image,
                    "Drop to upload and attach",
                    "Files upload to the remote host for this conversation",
                ),
                (false, false) => (
                    Icon::Image,
                    "Drop to attach",
                    "Images and files go to the message box",
                ),
            }
        };
        let screen = ctx.viewport_rect();
        egui::Area::new(egui::Id::unique("hexu_drop_overlay"))
            .order(egui::Order::Tooltip)
            .fixed_pos(screen.min)
            .default_size(screen.size())
            .fade_in(false)
            .interactable(false)
            .show(ctx, |ui| {
                if p.win2k {
                    crate::win2k::paint_dialog_shade(ui.painter(), screen);
                } else {
                    let scrim = if p.dark {
                        p.surface_sidebar.gamma_multiply(0.55)
                    } else {
                        p.foreground.gamma_multiply(0.28)
                    };
                    ui.painter().rect_filled(screen, 0.0, scrim);
                }
            });
        let card_w = (screen.width() - 32.0)
            .min(360.0)
            .max((screen.width() - 16.0).min(180.0))
            .max(80.0);
        egui::Area::new(egui::Id::unique("hexu_drop_card"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .fade_in(false)
            .interactable(false)
            .show(ctx, |ui| {
                paint_drop_card(
                    ui,
                    &p,
                    icon,
                    p.status_text(p.accent_text(), p.surface1),
                    p.border_accent,
                    title,
                    subtitle,
                    card_w,
                    16,
                );
            });
    }

    for drop in std::mem::take(&mut state.positioned_file_drops) {
        route_file_drop(ctx, state, drop.paths, drop.pos, &board_target, &terminal_target);
    }
    let dropped: Vec<_> = ctx.input(|i| {
        i.raw.dropped_files.iter().map(|f| f.path().to_owned()).collect()
    });
    if !dropped.is_empty() {
        route_file_drop(ctx, state, dropped, dnd_pos, &board_target, &terminal_target);
    }
    if state.drop_workspace_confirm.len() != queued_before {
        ctx.request_repaint();
    }
}

fn route_file_drop(
    ctx: &egui::Context,
    state: &mut AppState,
    paths: Vec<std::path::PathBuf>,
    pos: Option<Pos2>,
    board_target: &Option<crate::board::ComposerTarget>,
    terminal_target: &Option<String>,
) {
    if state.is_pos_in_sidebar_drop(pos) {
        state.handle_sidebar_dropped_paths(&paths);
    } else if let Some(target) = board_target.clone() {
        state.stage_board_attachments(ctx, target, move || {
            paths.into_iter().map(|path| Ok(crate::board::AttachmentSource::Path(path))).collect()
        });
    } else {
        state.handle_dropped_paths_for_target(&paths, terminal_target.clone());
    }
}
