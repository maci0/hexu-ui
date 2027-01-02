use crate::keybindings::{ChordMatch, KeyStroke, ShortcutAction, is_function_key, is_modifier_key};
use crate::motion;
use crate::pane;
use crate::state::{ActiveView, AppState, CommandScope};
use crate::toast::Toast;
use crate::ui::widgets::ScrollKey;
use crate::ui::{
    timeline_tasks, browser, bug_reports, completions, explorer, find, input, quick_terminal, settings,
    sidebar, stroll, tabs, widgets,
};
use crate::{media, mermaid};
use egui::{Key, Modifiers};
use std::time::Duration;

fn on_board(state: &AppState) -> bool {
    state.active_view == ActiveView::Tasks && state.config.timeline_tasks.use_kanban_board()
}

/// Whether a modal, confirmation dialog, or fullscreen overlay is covering the workspace.
fn has_covering_modal(ctx: &egui::Context, state: &AppState, on_stroll: bool) -> bool {
    let has_dialog = !state.command_center.open
        && !on_stroll
        && ctx.memory(|m| m.top_modal_layer().is_some());
    has_dialog
        || state.add_project.open
        || state.manager.dictation.open
        || state.manager.rename_open
        || state.manager.resources.confirming()
        || state.yolo_confirm_open
        || state.detach_confirm_agent.is_some()
        || state.goal_clear_confirm.is_some()
        || !state.drop_workspace_confirm.is_empty()
        || state.is_asking()
        || state.account_dialog.is_some()
        || state.daemon_control.has_modal()
        || state.lan.confirm_remove_host.is_some()
        || bug_reports::is_question_open(state)
        || browser::is_dialog_open(state)
        || (state.active_view == ActiveView::Settings && bug_reports::is_confirming(ctx))
        || (state.active_view == ActiveView::Skills && state.skills.pending.is_some())
        || explorer::is_diff_open(state)
        || super::turn_changes::preview(ctx).is_some()
        || media::is_lightbox_open(ctx)
        || mermaid::is_fullscreen_open(ctx)
        || crate::markdown::is_file_preview_open(ctx)
        || crate::plugin_aot::is_dialog_open(ctx)
        || (state.active_view == ActiveView::Processes && state.process_page.has_prompt())
}

fn allows_key_repeat(action: ShortcutAction) -> bool {
    matches!(action, ShortcutAction::NextSplitPane | ShortcutAction::PrevSplitPane)
}

/// The keys that open the palette. On the board `/` goes to its filter.
pub(super) fn palette_keys(state: &AppState) -> String {
    let key = state
        .config
        .keybindings
        .display_for(ShortcutAction::CommandCenter);
    if key.is_empty() {
        if on_board(state) {
            String::new()
        } else {
            "/".to_owned()
        }
    } else if on_board(state) {
        key
    } else {
        format!("{key} or /")
    }
}

/// The part of moving between workspaces that is not one press of a key: what was visited, the side
/// buttons of the mouse, and what shows while Cmd/Ctrl or Alt is held.
pub(super) fn navigate_frame(ctx: &egui::Context, state: &mut AppState) {
    state.note_visit();
    let (cmd_held, alt, has_keys, blurred, now) = ctx.input(|i| {
        let blurred = !i.focused
            || i.events
                .iter()
                .any(|event| matches!(event, egui::Event::WindowFocused(false)));
        let has_keys = i.events.iter().any(|event| match event {
            egui::Event::Key {
                pressed: true, key, ..
            } => !is_modifier_key(*key),
            egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_) => true,
            _ => false,
        });
        (
            !blurred && i.modifiers.command_only(),
            !blurred && i.modifiers.alt,
            has_keys,
            blurred,
            i.time,
        )
    });
    if blurred || state.keybinding_recorder.is_some() {
        state.chord_state.clear();
    } else if let Some(wait) = state.chord_state.tick(now) {
        ctx.request_repaint_after(Duration::from_secs_f64(wait));
    }
    let on_stroll = stroll::is_open(ctx);
    let covered = has_covering_modal(ctx, state, on_stroll);
    if !state.command_center.open
        && state.keybinding_recorder.is_none()
        && !on_stroll
        && !covered
        && !egui::Popup::is_any_open(ctx)
    {
        for (button, by) in [(egui::PointerButton::Extra1, -1), (egui::PointerButton::Extra2, 1)] {
            if !matches!(state.active_view, ActiveView::Browser | ActiveView::Cua)
                && !state.active_split_is_browser()
                && ctx.input(|i| i.pointer.button_pressed(button))
            {
                state.step_workspace(by);
            }
        }
    }
    let show_hints_held = if blurred
        || state.keybinding_recorder.is_some()
        || state.command_center.open
        || on_stroll
        || covered
        || state.terminal_has_focus(ctx)
    {
        false
    } else if state.jump_hints.shown {
        cmd_held
    } else {
        cmd_held && !has_keys
    };
    let (changed, wait) = state.jump_hints.update(show_hints_held, now);
    if changed {
        state.changes.pane(pane::Pane::Sidebar);
        ctx.request_repaint();
    }
    if let Some(wait) = wait {
        ctx.request_repaint_after(Duration::from_secs_f64(wait));
    }
    // Letting go of Alt opens the chosen workspace. A window that lost the focus chooses nothing.
    if !alt && let Some(switcher) = state.switcher.take()
        && !blurred
        && let Some(id) = switcher.ids.get(switcher.at)
        && state.workspaces.contains_key(id)
    {
        state.select_workspace(id.clone());
    }
}

/// Takes Alt+Q, and the letter that some systems send with it.
fn take_switcher_key(input: &mut egui::InputState, modifiers: Modifiers) -> bool {
    let pressed = input.consume_key(modifiers, Key::Q);
    if pressed {
        let is_letter = |event: &egui::Event| matches!(event, egui::Event::Text(text) if ["q", "Q", "œ", "Œ"].contains(&text.as_str()));
        input.events.retain(|event| !is_letter(event));
    }
    pressed
}

/// Consumes key events matching user-configured shortcuts or multi-key chords.
fn consume_keybinding_events(
    input: &mut egui::InputState,
    state: &mut AppState,
    terminal_focused: bool,
    allowed: impl Fn(ShortcutAction) -> bool,
) -> (Vec<ShortcutAction>, bool, bool) {
    let now = input.time;
    let mut triggered = Vec::new();
    let mut armed_prefix = false;
    let mut consumed_any = false;
    let old = std::mem::take(&mut input.events);
    input.events.reserve(old.len());
    let mut idx = 0;
    while idx < old.len() {
        let mut matched_event = false;
        if let egui::Event::Key {
            key,
            physical_key,
            pressed: true,
            repeat,
            modifiers,
        } = &old[idx]
        {
            let relevant = state.chord_state.is_pending()
                || modifiers.command
                || modifiers.alt
                || is_function_key(*key);
            if relevant
                && let Some(stroke) = KeyStroke::from_egui_event(*key, *physical_key, *modifiers)
            {
                if *repeat {
                    // Holding down a chord prefix must not cancel the armed chord, and holding
                    // a non-repeatable bound shortcut must not re-fire or leak stray text.
                    if state
                        .chord_state
                        .active_pending(now)
                        .is_some_and(|pending| pending.stroke == stroke)
                    {
                        matched_event = true;
                    } else if !state.chord_state.is_pending() {
                        let can_try = !terminal_focused
                            || state.config.keybindings.claims_terminal_stroke(
                                &state.chord_state,
                                stroke,
                                now,
                                &allowed,
                            );
                        if can_try {
                            let starts_chord = ShortcutAction::ALL.into_iter().any(|action| {
                                allowed(action)
                                    && state.config.keybindings.binding(action).strokes.len() == 2
                                    && state.config.keybindings.binding(action).first() == Some(stroke)
                            });
                            if starts_chord {
                                matched_event = true;
                            } else if let Some(action) = ShortcutAction::ALL.into_iter().find(|&action| {
                                allowed(action)
                                    && state.config.keybindings.binding(action).strokes == [stroke]
                            }) {
                                if allows_key_repeat(action) {
                                    triggered.push(action);
                                    consumed_any = true;
                                }
                                matched_event = true;
                            }
                        }
                    }
                } else {
                    let can_try = !terminal_focused
                        || state.config.keybindings.claims_terminal_stroke(
                            &state.chord_state,
                            stroke,
                            now,
                            &allowed,
                        );
                    if can_try {
                        match state.config.keybindings.match_stroke(
                            &mut state.chord_state,
                            stroke,
                            now,
                            &allowed,
                        ) {
                            ChordMatch::Triggered(action) => {
                                triggered.push(action);
                                matched_event = true;
                                consumed_any = true;
                            }
                            ChordMatch::Prefix(_) => {
                                armed_prefix = true;
                                matched_event = true;
                                consumed_any = true;
                            }
                            ChordMatch::Cancelled => {
                                matched_event = true;
                                consumed_any = true;
                            }
                            ChordMatch::None => {}
                        }
                    }
                }
            }
        }
        if matched_event {
            // Drop immediately following Event::Text emitted for the consumed key press.
            if matches!(old.get(idx + 1), Some(egui::Event::Text(_))) {
                idx += 2;
            } else {
                idx += 1;
            }
            continue;
        }
        input.events.push(old[idx].clone());
        idx += 1;
    }
    (triggered, armed_prefix, consumed_any)
}

fn execute_shortcut_action(
    ctx: &egui::Context,
    state: &mut AppState,
    action: ShortcutAction,
    palette_toggle: &mut Option<CommandScope>,
) {
    match action {
        ShortcutAction::CommandCenter => *palette_toggle = Some(CommandScope::All),
        ShortcutAction::CommandCenterCommands => *palette_toggle = Some(CommandScope::Commands),
        ShortcutAction::CommandCenterFiles => *palette_toggle = Some(CommandScope::Files),
        ShortcutAction::NextAttention => sidebar::next_attention(state),
        ShortcutAction::NewWorkspace => state.open_new_agent_in_workspace(None),
        ShortcutAction::NewAgent => {
            let ws = state.selected_workspace_id.clone();
            state.open_new_agent_in_workspace(ws);
        }
        ShortcutAction::CloseTab => {
            if state.active_view == ActiveView::Browser {
                browser::close_active_tab(state);
            } else if state.active_view == ActiveView::Cua {
                state.close_cua_tab();
            } else if state.active_view == ActiveView::Spydr {
                state.close_spydr_tab();
            } else if let Some(cur) = state.selected_agent_id.clone() {
                state.ask_to_close_tab(&cur);
            }
        }
        ShortcutAction::SplitRight => {
            state.split_active(crate::tabs_layout::SplitAxis::Horizontal, None);
        }
        ShortcutAction::SplitDown => {
            state.split_active(crate::tabs_layout::SplitAxis::Vertical, None);
        }
        ShortcutAction::CloseSplitPane => {
            if let Some(pane) = state.split_layout.as_ref().map(|l| l.active_pane) {
                state.close_split_pane(pane);
            }
        }
        ShortcutAction::ToggleMaximizePane => {
            state.toggle_maximize_split_pane(None);
        }
        ShortcutAction::UnsplitAll => {
            state.unsplit_all(None);
        }
        ShortcutAction::NextSplitPane => {
            state.focus_next_split_pane(1);
        }
        ShortcutAction::PrevSplitPane => {
            state.focus_next_split_pane(-1);
        }
        ShortcutAction::ToggleBroadcast => {
            if state.broadcast.active {
                state.clear_broadcast();
                state.show_toast(Toast::done("Multi-send is off"));
            } else if state.is_split() {
                state.broadcast_to_split_panes();
            } else {
                state.broadcast_to_open_tabs();
            }
        }
        ShortcutAction::NewTabGroup => {
            if let Some(cur) = state.selected_agent_id.clone() {
                let gid = state.create_tab_group(Some(cur), None);
                if let Some(g) = state.tab_groups.get(&gid) {
                    state.show_toast(Toast::done(format!("Added to {}", g.name)).detail(tabs::RENAME_GROUP));
                }
            }
        }
        ShortcutAction::FocusMode => {
            state.focus_mode = !state.focus_mode;
        }
        ShortcutAction::ZenMode => {
            state.toggle_zen_mode(ctx);
        }
        ShortcutAction::VibeMode => {
            state.toggle_vibe_mode(ctx);
        }
        ShortcutAction::QuickTerminal => {
            if quick_terminal::is_usable(state) {
                quick_terminal::toggle(ctx, state);
            }
        }
        ShortcutAction::ToggleSidebar => {
            state.focus_mode = false;
            state.show_left_sidebar = !state.show_left_sidebar;
        }
        ShortcutAction::ToggleExplorer => {
            state.focus_mode = false;
            state.show_right_explorer = !state.show_right_explorer;
            if state.show_right_explorer {
                state.sync_explorer_for_selected();
            }
        }
        ShortcutAction::FocusComposer => {
            state.focus_composer = true;
        }
        ShortcutAction::ToggleDictation => {
            state.toggle_dictation(ctx);
        }
        ShortcutAction::CycleTheme => {
            let next = state.theme.next();
            state.set_theme(ctx, next);
        }
        ShortcutAction::Stroll => {
            if motion::is_calm() {
                state.show_toast(Toast::note("Zen Mode has no paseo"));
            } else {
                stroll::open(ctx);
            }
        }
        ShortcutAction::OpenTasks => {
            if state.config.timeline_tasks.use_kanban_board() {
                if state.active_view == ActiveView::Tasks {
                    state.active_view = ActiveView::Conversation;
                } else {
                    state.open_view(ActiveView::Tasks);
                }
            }
        }
        ShortcutAction::OpenSettings => {
            if state.active_view == ActiveView::Settings {
                state.active_view = ActiveView::Conversation;
            } else {
                state.open_view(ActiveView::Settings);
            }
        }
    }
}

pub(super) fn handle_shortcuts(ctx: &egui::Context, state: &mut AppState) {
    // Let the Settings Keyboard shortcuts recorder capture raw keys without firing app actions.
    if state.keybinding_recorder.is_some() {
        return;
    }
    let on_stroll = stroll::is_open(ctx);
    let covered = has_covering_modal(ctx, state, on_stroll);
    if state.terminal_has_focus(ctx) {
        // Intercept terminal-safe split/zoom shortcuts and any user-remapped app shortcuts,
        // leaving unmapped shell chords (Ctrl+C, Ctrl+D, Ctrl+W, Ctrl+K, Ctrl+[, etc.) untouched.
        let modal_open = state.command_center.open
            || on_stroll
            || covered
            || egui::Popup::is_any_open(ctx);
        if !modal_open {
            enum TerminalFindKey {
                Open,
                Prev,
                Next,
            }
            let find_key = ctx.input_mut(|i| {
                if i.consume_key(Modifiers::COMMAND, Key::F) {
                    Some(TerminalFindKey::Open)
                } else if i.consume_key(Modifiers::SHIFT, Key::F3)
                    || i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::G)
                {
                    Some(TerminalFindKey::Prev)
                } else if i.consume_key(Modifiers::NONE, Key::F3)
                    || i.consume_key(Modifiers::COMMAND, Key::G)
                {
                    Some(TerminalFindKey::Next)
                } else {
                    None
                }
            });
            match find_key {
                Some(TerminalFindKey::Open) => {
                    state.open_terminal_find_for_focused(ctx);
                }
                Some(TerminalFindKey::Prev) => {
                    state.step_terminal_find_for_focused(ctx, false);
                }
                Some(TerminalFindKey::Next) => {
                    state.step_terminal_find_for_focused(ctx, true);
                }
                None => {}
            }
        }
        let qt_open = state.quick_terminal.open_id().is_some();
        let qt_usable = quick_terminal::is_usable(state);
        let qt_overridden = state
            .config
            .keybindings
            .is_overridden(ShortcutAction::QuickTerminal);
        let qt_custom_toggle =
            qt_open && qt_usable && qt_overridden && state.quick_terminal.dock.ime_preedit.is_none();
        if !modal_open && (!qt_open || qt_custom_toggle) {
            let split_visible = state.is_split_visible();
            let kanban_on = state.config.timeline_tasks.use_kanban_board();
            let close_split_default = !state
                .config
                .keybindings
                .is_overridden(ShortcutAction::CloseSplitPane);
            let has_selected_agent = state.selected_agent_id.is_some();
            let allowed = |action: ShortcutAction| {
                if qt_open {
                    return action == ShortcutAction::QuickTerminal;
                }
                match action {
                    ShortcutAction::CloseSplitPane
                    | ShortcutAction::ToggleMaximizePane
                    | ShortcutAction::UnsplitAll
                    | ShortcutAction::NextSplitPane
                    | ShortcutAction::PrevSplitPane => split_visible,
                    ShortcutAction::OpenTasks => kanban_on,
                    ShortcutAction::QuickTerminal => qt_usable && qt_overridden,
                    ShortcutAction::NewTabGroup => has_selected_agent,
                    _ => true,
                }
            };
            let (triggered, armed_prefix, _) =
                ctx.input_mut(|i| consume_keybinding_events(i, state, true, allowed));
            if armed_prefix {
                ctx.request_repaint_after(Duration::from_secs_f64(
                    crate::keybindings::CHORD_TIMEOUT_SECS,
                ));
            }
            let mut palette_toggle = None;
            for action in triggered {
                execute_shortcut_action(ctx, state, action, &mut palette_toggle);
            }
            if let Some(scope) = palette_toggle {
                state.restore_theme_preview(ctx);
                egui::Popup::close_all(ctx);
                state.command_center.open_with_scope(scope);
            }
            // Keep legacy Ctrl+Alt+W alias for CloseSplitPane when default binding is active.
            if !qt_open && split_visible && close_split_default {
                ctx.input_mut(|i| {
                    if i.consume_key(Modifiers::COMMAND | Modifiers::ALT, Key::W)
                        && let Some(pane) = state.split_layout.as_ref().map(|l| l.active_pane)
                    {
                        state.close_split_pane(pane);
                    }
                });
            }
        }
        return;
    }
    if state.terminal_find_focused_slot(ctx).is_some() {
        let modal_open = state.command_center.open
            || on_stroll
            || covered
            || egui::Popup::is_any_open(ctx);
        if modal_open {
            return;
        }
        enum TerminalFindFocusedKey {
            Close,
            Open,
            Prev,
            Next,
        }
        let find_key = ctx.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::Escape) {
                Some(TerminalFindFocusedKey::Close)
            } else if i.consume_key(Modifiers::COMMAND, Key::F) {
                Some(TerminalFindFocusedKey::Open)
            } else if i.consume_key(Modifiers::SHIFT, Key::F3)
                || i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::G)
            {
                Some(TerminalFindFocusedKey::Prev)
            } else if i.consume_key(Modifiers::NONE, Key::F3)
                || i.consume_key(Modifiers::COMMAND, Key::G)
            {
                Some(TerminalFindFocusedKey::Next)
            } else {
                None
            }
        });
        match find_key {
            Some(TerminalFindFocusedKey::Close) => {
                state.close_terminal_find_if_focused(ctx);
            }
            Some(TerminalFindFocusedKey::Open) => {
                state.open_terminal_find_for_focused(ctx);
            }
            Some(TerminalFindFocusedKey::Prev) => {
                state.step_terminal_find_for_focused(ctx, false);
            }
            Some(TerminalFindFocusedKey::Next) => {
                state.step_terminal_find_for_focused(ctx, true);
            }
            None => {}
        }
        return;
    }
    let editing = ctx.text_edit_focused();
    // egui has taken the focus by the time that Escape gets here.
    let was_editing = std::mem::replace(&mut state.was_editing, editing);
    let chord_pending = state.chord_state.is_pending();
    let has_shortcut_or_nav_key = ctx.input(|i| {
        i.events.iter().any(|ev| {
            matches!(
                ev,
                egui::Event::Key {
                    pressed: true,
                    modifiers,
                    key,
                    ..
                } if chord_pending
                    || modifiers.ctrl
                    || modifiers.command
                    || modifiers.alt
                    || is_function_key(*key)
                    || (state.dictation.is_recording() && *key == Key::Enter)
                    || matches!(
                        key,
                        Key::Escape
                            | Key::PageUp
                            | Key::PageDown
                            | Key::Home
                            | Key::End
                            | Key::ArrowUp
                            | Key::ArrowDown
                            | Key::Slash
                    )
            )
        })
    });
    if !has_shortcut_or_nav_key {
        ScrollKey::clear(ctx);
        return;
    }
    let mut finish_dictation = false;
    let mut cancel_dictation = false;
    let mut palette_toggle: Option<CommandScope> = None;
    let mut close_palette = false;
    let mut close_popups = false;
    // An open menu closes itself on Escape.
    let overlay_open = covered
        || on_stroll
        || completions::is_open(ctx)
        || egui::Popup::is_any_open(ctx);
    let on_board = on_board(state);
    let slash_searches = !on_board
        && !editing
        && !state.command_center.open
        && !completions::is_open(ctx)
        && !egui::Popup::is_any_open(ctx);
    let search_escape = state.active_view == ActiveView::Settings
        && !state.dictation.is_recording()
        && !state.dictation.is_transcribing()
        && settings::search_wants_escape(ctx);
    // Its form goes from one question to the next with the keys for Back and Forward.
    let asks_questions = state.pending_permissions_for_selected().iter().any(|request| request.questions().is_some());

    let split_visible = state.is_split_visible();
    let kanban_on = state.config.timeline_tasks.use_kanban_board();
    let qt_usable = quick_terminal::is_usable(state);
    let qt_overridden = state
        .config
        .keybindings
        .is_overridden(ShortcutAction::QuickTerminal);
    let close_split_default = !state
        .config
        .keybindings
        .is_overridden(ShortcutAction::CloseSplitPane);
    let has_selected_agent = state.selected_agent_id.is_some();

    let allowed = |action: ShortcutAction| {
        if covered {
            return action == ShortcutAction::CycleTheme;
        }
        if on_stroll {
            return matches!(
                action,
                ShortcutAction::CycleTheme
                    | ShortcutAction::NextAttention
                    | ShortcutAction::CommandCenter
                    | ShortcutAction::CommandCenterCommands
            );
        }
        match action {
            ShortcutAction::CloseSplitPane
            | ShortcutAction::ToggleMaximizePane
            | ShortcutAction::UnsplitAll
            | ShortcutAction::NextSplitPane
            | ShortcutAction::PrevSplitPane => split_visible,
            ShortcutAction::OpenTasks => kanban_on,
            ShortcutAction::QuickTerminal => qt_usable && qt_overridden,
            ShortcutAction::NewTabGroup => has_selected_agent,
            _ => true,
        }
    };

    let mut focused_reply = if !overlay_open && !search_escape && ctx.input(|i| i.key_pressed(Key::Escape)) {
        explorer::board::focused_reply_workspace(ctx, state)
    } else {
        None
    };
    // The message box, the find bar and the filter of the sidebar leave Escape to the rest of the
    // window. Every other field, and what is open in the Explorer, takes it first. A reply on the
    // board closes below.
    let left_field = was_editing && !editing && !state.dictation.is_active() && {
        let shared = [
            input::chat_input_field(ctx, state),
            Some(find::field_id()),
            sidebar::filter_field(ctx).filter(|_| !state.sidebar_filter.is_empty()),
        ];
        !ctx.memory(|m| shared.into_iter().flatten().any(|field| m.had_focus_last_frame(field)))
    };
    let escape_is_taken =
        focused_reply.is_none() && (left_field || (!editing && explorer::has_open_part(state)));
    let open_question = widgets::open_question(ctx);
    let mut kept_question = None;
    let mut close_reply = None;
    let mut triggered_actions = Vec::new();
    let mut armed_prefix = false;

    ctx.input_mut(|i| {
        let (matched, prefix, consumed) = consume_keybinding_events(i, state, false, allowed);
        if prefix {
            armed_prefix = true;
        }
        if consumed && !matched.iter().any(|a| {
            matches!(
                a,
                ShortcutAction::CommandCenter
                    | ShortcutAction::CommandCenterCommands
                    | ShortcutAction::CommandCenterFiles
            )
        }) {
            close_palette = true;
        }
        triggered_actions = matched;

        // The rest acts on what the dialog or the picture covers.
        if covered {
            return;
        }
        if slash_searches && take_slash(i) {
            palette_toggle = Some(CommandScope::All);
        }
        if on_stroll {
            return;
        }
        let events = i.events.len();
        if take_switcher_key(i, Modifiers::ALT | Modifiers::SHIFT) {
            close_popups = true;
            state.step_switcher(-1);
        } else if take_switcher_key(i, Modifiers::ALT) {
            close_popups = true;
            state.step_switcher(1);
        }
        if let Some(switcher) = &mut state.switcher {
            for (key, by) in [(Key::ArrowRight, 1), (Key::ArrowLeft, -1), (Key::ArrowDown, 4), (Key::ArrowUp, -4)] {
                if i.consume_key(Modifiers::ALT, key) {
                    switcher.step(by);
                }
            }
            if i.consume_key(Modifiers::ALT, Key::Escape) {
                state.switcher = None;
            }
        } else if !matches!(state.active_view, ActiveView::Browser | ActiveView::Cua)
            && !state.active_split_is_browser()
            && !state.command_center.open
            && (editing || !asks_questions)
        {
            // On a Mac, Option and an arrow move by a word.
            let modifiers = if cfg!(target_os = "macos") { Modifiers::MAC_CMD | Modifiers::CTRL } else { Modifiers::ALT };
            if i.consume_key(modifiers, Key::ArrowLeft) {
                state.step_workspace(-1);
            } else if i.consume_key(modifiers, Key::ArrowRight) {
                state.step_workspace(1);
            }
        }
        if state.dictation.is_recording()
            && !state.command_center.open
            && !overlay_open
            && i.consume_key(Modifiers::NONE, Key::Enter)
        {
            finish_dictation = true;
        }
        if state.active_view == ActiveView::Conversation && !state.command_center.open {
            find::take_keys(i, state);
        }
        // The first of each pair has more modifiers, so it goes first.
        if i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab)
            || i.consume_key(Modifiers::CTRL, Key::PageUp)
        {
            tabs::step_tab(state, -1);
        }
        if i.consume_key(Modifiers::CTRL, Key::Tab) || i.consume_key(Modifiers::CTRL, Key::PageDown)
        {
            tabs::step_tab(state, 1);
        }
        // Legacy Ctrl+Alt+W alias for closing the active split pane when default binding is active.
        if state.is_split_visible()
            && close_split_default
            && i.consume_key(Modifiers::COMMAND | Modifiers::ALT, Key::W)
            && let Some(pane) = state.split_layout.as_ref().map(|l| l.active_pane)
        {
            state.close_split_pane(pane);
        }
        // Escape: topmost overlay first. It cancels a running agent only in Conversation with
        // nothing open.
        if !state.command_center.open
            && !overlay_open
            && !search_escape
            && !escape_is_taken
            && i.consume_key(Modifiers::NONE, Key::Escape)
        {
            if state.dictation.is_recording() || state.dictation.is_transcribing() {
                cancel_dictation = true;
            } else if focused_reply.is_some() {
                close_reply = focused_reply.take();
            } else if open_question.is_some() {
                kept_question = open_question;
            } else if state.active_view == ActiveView::Conversation && find::close_bar(state) {
                // Only the bar closed.
            } else if state.block_details.is_some() {
                state.block_details = None;
            } else if state.active_view == ActiveView::Schedules && state.schedules.editor.is_some() {
                if !was_editing {
                    state.schedules.editor = None;
                }
            } else if !state.sidebar_filter.is_empty() {
                state.sidebar_filter.clear();
                state.sidebar_tree.mark_dirty();
            } else if on_board && timeline_tasks::deselect_task() {
                // Only the details closed.
            } else if state.active_view == ActiveView::AgentGraph && state.graph.view.step_back() {
                // Back from the past, or from the chosen agent.
            } else if state.active_view == ActiveView::Processes && state.process_page.step_back() {
                // Only the details of a figure closed.
            } else if state.active_view == ActiveView::Spydr && state.spydr.view.step_back() {
                // Back to the tree.
            } else if state.active_view != ActiveView::Conversation {
                if !was_editing {
                    state.active_view = ActiveView::Conversation;
                }
            } else if let Some(id) = state.selected_agent_id.clone()
                && state.agents.get(&id).is_some_and(|a| a.snapshot.is_running())
            {
                state.stop_agent(id);
            }
        }
        // The message box would take these as a new line and a deleted word.
        if state.active_view == ActiveView::Conversation
            && !state.command_center.open
            && !overlay_open
            && state.waits_for_approval()
        {
            let keys = [(Modifiers::ALT, Key::Enter, true), (Modifiers::ALT | Modifiers::SHIFT, Key::Backspace, false)];
            for (modifiers, key, allow) in keys {
                // A key held down must not answer the next request too.
                let fresh = |e: &egui::Event| {
                    matches!(e, egui::Event::Key { key: k, pressed: true, repeat: false, .. } if *k == key)
                };
                let fresh = i.events.iter().any(fresh);
                if i.consume_key(modifiers, key) && fresh {
                    state.answer_approval(allow, i.time);
                }
            }
        }
        // Cmd/Ctrl+1..9 opens a visible workspace as the sidebar lists them, Alt+1..9 a tab
        let num_keys = [
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ];
        for (idx, key) in num_keys.into_iter().enumerate() {
            if i.consume_key(Modifiers::ALT, key) {
                tabs::jump_to_tab(state, idx + 1);
            }
            if i.consume_key(Modifiers::COMMAND, key) {
                let mut tree = std::mem::take(&mut state.sidebar_tree);
                tree.ensure_fresh(state, state.use_builtin_nested_workspaces());
                let id = tree.jump_targets().nth(idx).map(ToOwned::to_owned);
                state.sidebar_tree = tree;
                match id {
                    Some(id) if state.workspaces.contains_key(&id) => state.select_workspace(id),
                    Some(id) => state.select_agent(id),
                    None => {}
                }
            }
        }
        // Keys listed in palette mirror its actions.
        if i.events.len() < events && palette_toggle.is_none() {
            close_palette = true;
        }
    });

    if close_popups {
        egui::Popup::close_all(ctx);
    }
    if armed_prefix {
        ctx.request_repaint_after(Duration::from_secs_f64(
            crate::keybindings::CHORD_TIMEOUT_SECS,
        ));
    }
    if let Some(question) = kept_question {
        widgets::keep_question(ctx, question);
    }
    if let Some(workspace) = close_reply {
        explorer::board::close_reply(ctx, state, workspace);
    }
    for action in triggered_actions {
        execute_shortcut_action(ctx, state, action, &mut palette_toggle);
    }

    if let Some(scope) = palette_toggle {
        if state.command_center.open && state.command_center.scope == scope {
            state.close_command_center(ctx);
        } else {
            state.restore_theme_preview(ctx);
            // A menu would stay open below the palette.
            egui::Popup::close_all(ctx);
            state.command_center.open_with_scope(scope);
        }
    } else if close_palette {
        state.close_command_center(ctx);
    }

    // A key that nothing on screen could use must not scroll what comes next.
    ScrollKey::clear(ctx);
    if !state.command_center.open
        && !overlay_open
        // The board moves its selection with the same keys.
        && !on_board
        && let Some(key) = ScrollKey::take(ctx)
    {
        key.set(ctx);
    }

    if cancel_dictation {
        state.cancel_dictation(ctx);
    } else if finish_dictation {
        state.finish_dictation(ctx);
    }
}

/// Takes the slash key and its text. What is typed after it goes to the palette in the same frame.
fn take_slash(input: &mut egui::InputState) -> bool {
    let pressed = input.consume_key(egui::Modifiers::NONE, egui::Key::Slash);
    if pressed && let Some(at) = input.events.iter().position(|e| matches!(e, egui::Event::Text(t) if t == "/")) {
        input.events.remove(at);
    }
    pressed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybindings::KeyChord;
    use crate::ui::tests::test_ctx_and_state;
    use egui::{Pos2, Rect, Vec2};

    fn run_shortcuts(ctx: &egui::Context, state: &mut AppState, time: f64, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            time: Some(time),
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            events,
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            handle_shortcuts(ui.ctx(), state);
            navigate_frame(ui.ctx(), state);
        });
        out.drop_without_applying_deltas();
    }

    fn key_event(key: Key, modifiers: Modifiers, repeat: bool) -> Vec<egui::Event> {
        vec![
            egui::Event::ModifiersChanged(modifiers),
            egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat,
                modifiers,
            },
        ]
    }

    #[test]
    fn palette_keys_handles_bound_and_unbound_on_and_off_board() {
        let (_, mut state) = test_ctx_and_state();
        assert_eq!(palette_keys(&state), "Ctrl+K or /");
        state.active_view = ActiveView::Tasks;
        assert_eq!(palette_keys(&state), "Ctrl+K");
        state
            .config
            .keybindings
            .set_binding(ShortcutAction::CommandCenter, KeyChord::unbound());
        assert_eq!(palette_keys(&state), "");
        state.active_view = ActiveView::Conversation;
        assert_eq!(palette_keys(&state), "/");
    }

    #[test]
    fn repeated_chord_prefix_does_not_cancel_armed_chord() {
        let (ctx, mut state) = test_ctx_and_state();
        state.config.keybindings.set_binding(
            ShortcutAction::CommandCenter,
            KeyChord::parse("Ctrl+Shift+O").unwrap(),
        );
        state.config.keybindings.set_binding(
            ShortcutAction::OpenSettings,
            KeyChord::parse("Ctrl+K, Ctrl+S").unwrap(),
        );

        run_shortcuts(&ctx, &mut state, 1.0, key_event(Key::K, Modifiers::COMMAND, false));
        assert!(state.chord_state.is_pending());

        // Key-repeat of held Ctrl+K must keep the chord armed.
        run_shortcuts(&ctx, &mut state, 1.25, key_event(Key::K, Modifiers::COMMAND, true));
        assert!(state.chord_state.is_pending());
        assert_ne!(state.active_view, ActiveView::Settings);

        // Second chord stroke triggers OpenSettings.
        run_shortcuts(&ctx, &mut state, 1.4, key_event(Key::S, Modifiers::COMMAND, false));
        assert!(!state.chord_state.is_pending());
        assert_eq!(state.active_view, ActiveView::Settings);
    }

    #[test]
    fn repeated_toggle_shortcut_does_not_double_toggle() {
        let (ctx, mut state) = test_ctx_and_state();
        let initial = state.show_left_sidebar;
        run_shortcuts(&ctx, &mut state, 1.0, key_event(Key::B, Modifiers::COMMAND, false));
        assert_eq!(state.show_left_sidebar, !initial);

        // Held key repeat must not flip the sidebar back.
        run_shortcuts(&ctx, &mut state, 1.2, key_event(Key::B, Modifiers::COMMAND, true));
        assert_eq!(state.show_left_sidebar, !initial);
    }

    #[test]
    fn covering_modals_block_shortcuts_and_mouse_side_navigation() {
        let (ctx, mut state) = test_ctx_and_state();
        state.goal_clear_confirm = Some("agent-0".into());

        run_shortcuts(&ctx, &mut state, 1.0, key_event(Key::N, Modifiers::COMMAND, false));
        assert_eq!(state.active_view, ActiveView::Conversation);

        // Mouse back/forward buttons must not fire while a covering modal is open.
        assert!(has_covering_modal(&ctx, &state, false));
        state.goal_clear_confirm = None;
        state.lan.confirm_remove_host = Some(("h1".into(), "box".into()));
        assert!(has_covering_modal(&ctx, &state, false));
        state.lan.confirm_remove_host = None;
        assert!(!has_covering_modal(&ctx, &state, false));
    }

    #[test]
    fn slash_does_not_open_palette_while_popup_is_open() {
        let (ctx, mut state) = test_ctx_and_state();
        egui::Popup::open_id(&ctx, egui::Id::unique("test_popup_slash"));
        let mut events = key_event(Key::Slash, Modifiers::NONE, false);
        events.push(egui::Event::Text("/".into()));
        run_shortcuts(&ctx, &mut state, 1.0, events);
        assert!(!state.command_center.open);
    }

    #[test]
    fn custom_quick_terminal_binding_closes_open_focused_quick_terminal() {
        let (ctx, mut state) = test_ctx_and_state();
        state.connection = crate::state::ConnectionState::Connected(Default::default());
        state.config.keybindings.set_binding(
            ShortcutAction::QuickTerminal,
            KeyChord::parse("F12").unwrap(),
        );
        // Open Quick Terminal and simulate its terminal widget holding keyboard focus.
        quick_terminal::toggle(&ctx, &mut state);
        assert!(state.quick_terminal.open_id().is_some());
        let term_id = egui::Id::unique("test_qt_term");
        state.quick_terminal.dock.focus = Some(term_id);
        ctx.memory_mut(|m| m.request_focus(term_id));
        run_shortcuts(&ctx, &mut state, 1.0, Vec::new());
        assert!(state.terminal_has_focus(&ctx));

        // Pressing the custom binding again closes the focused Quick Terminal.
        run_shortcuts(&ctx, &mut state, 1.1, key_event(Key::F12, Modifiers::NONE, false));
        assert!(state.quick_terminal.open_id().is_none());
    }
}
