//! Centered Manager Dictation prompt overlay opened with Ctrl+Space from anywhere in the app.

use super::SpaceHold;
use super::composer::{DISC, dictation_disc, select_all, show_dictation_strip, take_send_key};
use crate::icons::Icon;
use crate::manager::{Attachment, DictationContext};
use crate::state::AppState;
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::subagents::pill_frame;
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, FieldStyle, TextButton, confirm_dialog, growing_field_with_id,
    loading_row, muted, paint_hover, paint_icon, row_galley_top, text_field, text_tooltip,
    tooltip, truncated_galley,
};
use egui::{
    Color32, CornerRadius, Id, Key, Modifiers, Pos2, Rect, RichText, Role, Sense, Stroke,
    StrokeKind, Ui, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;
use std::cell::RefCell;
use std::sync::Arc;

const CONTEXT_PREVIEW_CACHE_MAX: usize = 8;

thread_local! {
    static CONTEXT_PREVIEW_CACHE: RefCell<Vec<(Attachment, serde_json::Value, Arc<str>)>> =
        const { RefCell::new(Vec::new()) };
    #[cfg(test)]
    static CONTEXT_PREVIEW_FORMATS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn pretty_context_preview(kind: Attachment, value: &serde_json::Value) -> Arc<str> {
    if let Some(hit) = CONTEXT_PREVIEW_CACHE.with_borrow(|cache| {
        cache
            .iter()
            .find(|(k, v, _)| *k == kind && v == value)
            .map(|(_, _, text)| Arc::clone(text))
    }) {
        return hit;
    }
    #[cfg(test)]
    CONTEXT_PREVIEW_FORMATS.set(CONTEXT_PREVIEW_FORMATS.get() + 1);
    let formatted: Arc<str> = serde_json::to_string_pretty(value).unwrap_or_default().into();
    CONTEXT_PREVIEW_CACHE.with_borrow_mut(|cache| {
        if let Some(pos) = cache.iter().position(|(k, _, _)| *k == kind) {
            cache.remove(pos);
        } else if cache.len() >= CONTEXT_PREVIEW_CACHE_MAX {
            cache.remove(0);
        }
        cache.push((kind, value.clone(), Arc::clone(&formatted)));
    });
    formatted
}

/// Minimum hold to finish recording on release.
/// A quick tap keeps recording until the user stops it.
pub const HOLD_TO_SEND_THRESHOLD_SECS: f64 = 0.16;

/// Shortcut label shown in tooltips, Settings, and the Onboarding Wizard.
pub const fn shortcut_label() -> &'static str {
    "Ctrl+Space"
}

/// Whether `modifiers` match the global Manager dictation shortcut (`Ctrl+Space` on all platforms).
pub const fn is_shortcut_modifiers(modifiers: Modifiers) -> bool {
    modifiers.ctrl && !modifiers.alt && !modifiers.mac_cmd && !modifiers.shift
}

pub(crate) fn selected_chat_text(
    ctx: &egui::Context,
    is_visible: impl Fn(&str) -> bool,
) -> Option<std::sync::Arc<str>> {
    crate::markdown::active_chat_selection(ctx, &is_visible)
        .or_else(|| super::timeline::active_label_selection(ctx, &is_visible))
}

/// Persistent widget ID for the editable Manager dictation prompt field.
pub fn input_id() -> Id {
    Id::unique("manager_dictation_input")
}

/// Shows the "Send to Manager" prompt while it is open.
pub fn show(ctx: &egui::Context, state: &mut AppState) {
    if !state.manager.dictation.open {
        return;
    }
    let p = state.palette;
    let recording = state.dictation.is_recording();
    let transcribing = state.dictation.is_transcribing();
    let waiting = state.manager.dictation.waiting_for_manager;
    let title = format!("Send to {}", state.manager_display_name());
    let has_text = !state.manager.dictation.text.trim().is_empty();
    let is_held = matches!(state.space_hold, Some(SpaceHold::ManagerHeld { .. }));
    let mut entered = false;
    let mut toggle_mic = false;
    let content = |ui: &mut Ui| {
        let action = if state.config.review_manager_dictation_before_send {
            "review"
        } else {
            "send after transcription"
        };
        let listening = if is_held {
            format!("Listening. Release {} after a hold to {action}.", shortcut_label())
        } else {
            format!("Listening. Press {} again to {action}.", shortcut_label())
        };
        // Escape closes the whole prompt.
        show_dictation_strip(ui, state, &p, Some(&listening), false);
        if recording || transcribing {
            ui.add_space(4.0);
        }
        if waiting {
            loading_row(ui, &p, &format!("Opening {}. Press Esc to cancel.", state.manager_display_name()));
            ui.add_space(4.0);
        }
        show_instant_command(ui, state);
        let draft = &mut state.manager.dictation;
        show_context(ui, &p, &mut draft.context, &mut draft.preview);
        entered = !waiting
            && !transcribing
            && ui.memory(|mem| mem.has_focus(input_id()))
            && take_send_key(ui, state.config.send_shortcut);
        let hint = format!("Message to {}", state.manager_display_name());
        let row = ui.available_rect_before_wrap();
        let mic_at = Pos2::new(
            row.right() - DISC * 0.5,
            row.top() + ui_row(CONTROL_HEIGHT) * 0.5,
        );
        let reserved = if waiting { 0.0 } else { DISC + 6.0 };
        let width = (row.width() - reserved).max(34.0);
        let field = growing_field_with_id(
            ui,
            &p,
            input_id(),
            &mut state.manager.dictation.text,
            &hint,
            width,
        );
        field.widget_info(|| WidgetInfo::labeled(Role::TextInput, ui.is_enabled(), hint.as_str()));
        if std::mem::take(&mut state.manager.dictation.focus_input) {
            field.request_focus();
        }
        if !waiting {
            toggle_mic = dictation_disc(ui, state, &p, mic_at, input_id());
        }
    };
    let send = TextButton::new(ButtonKind::Primary, "Send")
        .icon(Icon::ArrowUp)
        .enabled(!waiting && !transcribing && (has_text || recording));
    let answer = confirm_dialog(ctx, &p, "manager_dictation", ui_row(520.0), &title, content, send);

    if answer == Some(false) {
        state.cancel_manager_dictation(ctx);
    } else if toggle_mic {
        state.toggle_dictation(ctx);
    } else if entered && state.dictation.is_recording() {
        state.finish_dictation(ctx);
    } else if answer == Some(true) || entered {
        if state.dictation.is_recording() {
            state.finish_and_send_manager_dictation(ctx);
        } else {
            state.submit_manager_dictation(ctx);
        }
    } else {
        return;
    }
    ctx.request_repaint();
}

/// The command understood so far, which runs as soon as the user is done.
fn show_instant_command(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    let Some(label) = state.instant_manager_command().map(|plan| plan.label.clone()) else {
        return;
    };
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), ui_row(22.0)),
        Sense::hover(),
    );
    let spoken = format!("Ready: {label}");
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &spoken));
    let middle = rect.center().y;
    let zap_tint = p.status_text(p.accent_bright, p.surface1);
    paint_icon(ui, Icon::Zap, Pos2::new(rect.left() + 9.0, middle), 14.0, zap_tint);
    let max_w = (rect.width() - 24.0).max(0.0);
    let font = ui_font(Weight::Medium, 12.5);
    let truncated = if max_w > 8.0 {
        let galley = truncated_galley(ui.painter(), &label, font, Color32::PLACEHOLDER, max_w);
        let is_cut = galley.text() != label;
        let top = row_galley_top(ui.painter(), middle, &galley);
        ui.painter().galley(Pos2::new(rect.left() + 24.0, top), galley, p.foreground);
        is_cut
    } else {
        true
    };
    if truncated {
        text_tooltip(response, &p, &label, ui_font(Weight::Regular, 12.0));
    }
    ui.add_space(4.0);
}

enum ContextAction {
    Preview,
    Remove,
}

/// One thing that goes with the message, with a button that leaves it out.
fn context_pill(ui: &mut Ui, p: &Palette, item: Attachment, label: &str, open: bool) -> Option<ContextAction> {
    const MARK: f32 = 19.0;
    const CROSS: f32 = 18.0;
    const FRAME_PAD_X: f32 = 20.0;
    let icon = match item {
        Attachment::Active => Icon::Eye,
        Attachment::Selection => Icon::Quote,
        Attachment::Tabs => Icon::MessageSquare,
        Attachment::Splits => Icon::Columns2,
        Attachment::BrowserTabs => Icon::Globe,
        Attachment::Terminals => Icon::SquareTerminal,
        Attachment::Panels => Icon::PanelRight,
    };
    let avail_text_w = (ui.max_rect().width() - FRAME_PAD_X - MARK - CROSS).max(0.0);
    let max_text_w = avail_text_w.max(ui_row(40.0).min(avail_text_w));
    let text = truncated_galley(
        ui.painter(),
        label,
        ui_font(Weight::Regular, 12.0),
        Color32::PLACEHOLDER,
        max_text_w,
    );
    let truncated = text.text() != label;
    let (rect, pill, color) = pill_frame(ui, p, MARK + text.size().x + CROSS, open);
    let middle = rect.center().y;
    paint_icon(ui, icon, Pos2::new(rect.left() + 7.0, middle), 13.0, color);
    let top = row_galley_top(ui.painter(), middle, &text);
    ui.painter().galley(Pos2::new(rect.left() + MARK, top), text, color);
    pill.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), open, label));
    let at = Pos2::new(rect.right() - 5.0, middle);
    let cross_rect = Rect::from_center_size(at, Vec2::splat(18.0));
    let cross = ui
        .interact(cross_rect, pill.id.with("remove"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let cross_hot = cross.hovered() || cross.has_focus();
    let cross_radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(3)
    } else {
        CornerRadius::same(9)
    };
    paint_hover(ui, p, cross.id, cross_rect, cross_radius, cross_hot);
    if cross.has_focus() {
        ui.painter().rect_stroke(
            cross_rect,
            cross_radius,
            Stroke::new(1.0, p.border_focus),
            StrokeKind::Inside,
        );
    }
    let name = format!("Remove {label}");
    cross.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), &name));
    paint_icon(ui, Icon::X, at, 12.0, if cross_hot { p.foreground } else { p.foreground_muted });
    if tooltip(cross, p, &name, None).clicked() {
        return Some(ContextAction::Remove);
    }
    let action_hint = if open { "Hide what is sent" } else { "Show what is sent" };
    let tip = if truncated {
        format!("{label} · {action_hint}")
    } else {
        action_hint.to_owned()
    };
    tooltip(pill, p, &tip, None).clicked().then_some(ContextAction::Preview)
}

fn show_context(
    ui: &mut Ui,
    p: &Palette,
    context: &mut DictationContext,
    preview: &mut Option<Attachment>,
) {
    if context.items().next().is_none() {
        return;
    }
    ui.label(
        RichText::new("Attached context")
            .font(ui_font(Weight::Medium, 12.0))
            .color(p.foreground_muted),
    );
    let mut remove = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(6.0);
        for (item, label, _) in context.items() {
            // In a child `Ui` they would never wrap, and widen the dialog.
            match context_pill(ui, p, item, label, *preview == Some(item)) {
                Some(ContextAction::Preview) => *preview = (*preview != Some(item)).then_some(item),
                Some(ContextAction::Remove) => remove = Some(item),
                None => {}
            }
        }
    });
    ui.add_space(4.0);
    if let Some(item) = remove {
        context.remove(item);
        if *preview == Some(item) {
            *preview = None;
        }
    }
    if let Some((kind, _, value)) = context.items().find(|(kind, _, _)| Some(*kind) == *preview) {
        let preview_radius = if p.macos9 || p.win2k || p.nextstep {
            CornerRadius::ZERO
        } else if p.winxp {
            CornerRadius::same(4)
        } else {
            CornerRadius::same(8)
        };
        let text = pretty_context_preview(kind, value);
        egui::Frame::new()
            .fill(p.surface0)
            .stroke(egui::Stroke::new(1.0, p.border))
            .corner_radius(preview_radius)
            .inner_margin(egui::Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical()
                    .id_salt("manager_context_preview")
                    .max_height(ui_row(125.0))
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(text.as_ref())
                                    .font(crate::theme::ui_mono(12.0))
                                    .color(p.foreground_muted),
                            )
                            .wrap()
                            .selectable(true),
                        );
                    });
            });
        ui.add_space(6.0);
    }
}

/// Asks for the name of the Manager while that dialog is open.
pub fn show_rename_dialog(ctx: &egui::Context, state: &mut AppState) {
    if !state.manager.rename_open {
        return;
    }
    let p = state.palette;
    let mut entered = false;
    let content = |ui: &mut Ui| {
        let detail =
            "The name in the sidebar, its tab and the voice prompt. Leave it empty for Manager.";
        ui.add(egui::Label::new(muted(&p, detail)).wrap());
        ui.add_space(8.0);
        let width = ui.available_width();
        let draft = &mut state.manager.rename_draft;
        let field = text_field(
            ui,
            &p,
            "manager_name",
            draft,
            "Manager",
            width,
            FieldStyle::default(),
        );
        field.widget_info(|| WidgetInfo::labeled(Role::TextInput, ui.is_enabled(), "Manager name"));
        if std::mem::take(&mut state.manager.rename_focus) {
            field.request_focus();
            select_all(ui.ctx(), field.id, draft);
        }
        entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    };
    let save = TextButton::new(ButtonKind::Primary, "Save");
    let answer = confirm_dialog(
        ctx,
        &p,
        "manager_rename",
        ui_row(420.0),
        "Rename Manager",
        content,
        save,
    );
    if entered || answer == Some(true) {
        let name = std::mem::take(&mut state.manager.rename_draft);
        state.set_manager_name(&name, true);
    }
    if entered || answer.is_some() {
        state.manager.rename_open = false;
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_that_is_too_wide_goes_on_in_the_next_row() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        let mut context = DictationContext::capture(&state, Some("highlighted text"));
        let out = ctx.run_ui(Default::default(), |ui| {
            ui.set_max_width(260.0);
            show_context(ui, &state.palette, &mut context, &mut None);
            assert!(ui.min_rect().width() <= 260.0, "{:?}", ui.min_rect());
        });
        let nodes = out.platform_output.accesskit_update.as_ref().unwrap().nodes.iter();
        let removes = nodes.filter(|(_, node)| node.label().is_some_and(|label| label.starts_with("Remove ")));
        let rows: std::collections::BTreeSet<_> = removes.filter_map(|(_, node)| Some(node.bounds()?.y0 as i32)).collect();
        out.drop_without_applying_deltas();
        assert!(rows.len() > 1, "{rows:?}");
    }

    #[test]
    fn manager_dictation_removes_an_individual_attachment_through_the_overlay() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let palette = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let state = AppState::new(
            crate::config::DEFAULT_DAEMON_URL.into(),
            None,
            crate::theme::ThemeKind::PaseoDark,
            fastframe_text::detect(),
            None,
            Default::default(),
        );
        let mut context = DictationContext::capture(&state, Some("highlighted text"));
        let mut preview = Some(Attachment::Selection);
        let mut render = |events| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                show_context(ui, &palette, &mut context, &mut preview)
            });
            out.textures_delta.clear();
            out
        };
        let out = render(vec![]);
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let (node, _) = nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Remove Selected text · 16 characters"))
            .expect("selection has an accessible remove button");
        render(vec![egui::Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Click,
                target_tree: egui::accesskit::TreeId::ROOT,
                target_node: *node,
                data: None,
            },
        )]);
        assert_eq!(preview, None);
        assert!(
            context
                .items()
                .any(|(kind, _, _)| kind == Attachment::Active)
        );
        assert!(
            !context
                .items()
                .any(|(kind, _, _)| kind == Attachment::Selection)
        );
    }

    #[test]
    fn shortcut_modifiers_match_ctrl_space_and_reject_other_modifiers() {
        assert!(is_shortcut_modifiers(Modifiers::CTRL));
        assert!(!is_shortcut_modifiers(Modifiers::NONE));
        assert!(!is_shortcut_modifiers(Modifiers::ALT));
        assert!(!is_shortcut_modifiers(Modifiers::MAC_CMD));
        assert!(!is_shortcut_modifiers(Modifiers::SHIFT));
        assert_eq!(shortcut_label(), "Ctrl+Space");
    }

    #[test]
    fn context_preview_cache_hits_and_stays_bounded() {
        CONTEXT_PREVIEW_CACHE.with_borrow_mut(Vec::clear);
        CONTEXT_PREVIEW_FORMATS.set(0);

        let v1 = serde_json::json!({"activeView": "conversation"});
        let v2 = serde_json::json!({"activeView": "settings"});
        let a = pretty_context_preview(Attachment::Active, &v1);
        let b = pretty_context_preview(Attachment::Active, &v1);
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(CONTEXT_PREVIEW_FORMATS.get(), 1);

        // Changing value misses and refreshes the entry for that Attachment.
        let c = pretty_context_preview(Attachment::Active, &v2);
        assert!(!Arc::ptr_eq(&a, &c));
        assert_eq!(CONTEXT_PREVIEW_FORMATS.get(), 2);

        for kind in [
            Attachment::Active,
            Attachment::Selection,
            Attachment::Tabs,
            Attachment::Splits,
            Attachment::BrowserTabs,
            Attachment::Terminals,
            Attachment::Panels,
        ] {
            let _ = pretty_context_preview(kind, &v1);
        }
        let len = CONTEXT_PREVIEW_CACHE.with_borrow(Vec::len);
        assert!(len <= CONTEXT_PREVIEW_CACHE_MAX, "cache exceeded bound: {len}");
    }

    #[test]
    fn narrow_manager_dictation_overlay_and_rename_dialog_fit_viewport() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.manager.dictation.open = true;
        state.manager.dictation.text = "Hello Manager".into();
        state.manager.dictation.context = DictationContext::capture(&state, Some("selected text"));

        let width = 220.0;
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 480.0))),
                ..Default::default()
            },
            |ui| show(ui.ctx(), &mut state),
        );
        let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
        let input_bounds = nodes
            .iter()
            .find(|(_, n)| n.role() == egui::accesskit::Role::TextInput)
            .and_then(|(_, n)| n.bounds())
            .expect("dictation text input");
        let mic_bounds = nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Dictate"))
            .and_then(|(_, n)| n.bounds())
            .expect("dictation mic button");
        assert!(
            input_bounds.x1 <= mic_bounds.x0 + 1.0,
            "input {input_bounds:?} overlaps mic {mic_bounds:?}"
        );
        out.drop_without_applying_deltas();

        state.manager.dictation.open = false;
        state.manager.rename_open = true;
        state.manager.rename_draft = "Jarvis".into();
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 480.0))),
                events: vec![egui::Event::Key {
                    key: Key::Escape,
                    physical_key: Some(Key::Escape),
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| show_rename_dialog(ui.ctx(), &mut state),
        );
        out.drop_without_applying_deltas();
        assert!(!state.manager.rename_open);
    }
}
