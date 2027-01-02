use crate::icons::Icon;
use crate::plugin_aot::{AotLoadStatus, render_plugin_ui_tree};
use crate::state::{AppState, ConnectionState};
use crate::theme::Palette;
use crate::ui::widgets::{ButtonKind, TextButton, empty_state};
use egui::Ui;

fn setup(ui: &mut Ui, state: &mut AppState, p: &Palette, title: &str, detail: &str) {
    let action = TextButton::new(ButtonKind::Primary, "Plugin settings");
    if empty_state(ui, p, Icon::Server, title, detail, Some(action)) {
        crate::ui::settings::open_plugins_section();
        state.open_view(crate::state::ActiveView::Settings);
    }
}

pub(super) fn show(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    if state.explorer_workspace_id().is_none() {
        empty_state(
            ui,
            p,
            Icon::Server,
            "No workspace selected",
            "Open a workspace to see its Sortie sessions.",
            None,
        );
        return;
    }
    if !matches!(state.connection, ConnectionState::Connected(_)) {
        super::show_waiting(ui, p, &state.connection, "Loading Sortie");
        return;
    }
    let message = if cfg!(windows) {
        Some((
            "Sortie UI unavailable on Windows",
            "The Sortie interface requires compiled plugins, which load on Linux and macOS.",
        ))
    } else if !state.has_plugin("sortie") {
        return setup(ui, state, p, "Set up Sortie", "Install and enable Sortie on the workspace’s daemon.");
    } else if !state.lists_compiled("sortie") {
        return setup(ui, state, p, "Enable Sortie", "Turn on Compiled plugins in Experimental settings and enable the Sortie UI.");
    } else if state.sortie_explorer_workspace().is_none() {
        Some(("Sortie sessions", "Return to the workspace conversation to use Sortie here."))
    } else {
        None
    };
    if let Some((title, detail)) = message {
        empty_state(ui, p, Icon::Server, title, detail, None);
        return;
    }

    let output = state.aot_plugins.output_for("sortie").cloned();
    let screen = output.as_ref().and_then(|out| out.screens.iter().find(|s| s.id == "sessions"));
    match state.aot_plugins.status("sortie") {
        AotLoadStatus::Failed(err) => {
            let action = TextButton::new(ButtonKind::Secondary, "Plugin settings");
            if empty_state(ui, p, Icon::CircleAlert, "Could not load Sortie", err, Some(action)) {
                crate::ui::settings::open_plugins_section();
                state.open_view(crate::state::ActiveView::Settings);
            }
            return;
        }
        AotLoadStatus::Compiling => {
            crate::ui::plugins::compiling_page(ui, p, "Sortie");
            return;
        }
        AotLoadStatus::Idle if !state.aot_plugins.can_compile() => {
            empty_state(ui, p, Icon::Server, "Sortie is not loaded", crate::plugin_aot::NO_COMPILER, None);
            return;
        }
        AotLoadStatus::Idle => {
            setup(ui, state, p, "Set up Sortie",
                "Compile Sortie to manage machines for this branch.");
            return;
        }
        AotLoadStatus::Loaded if screen.is_some_and(|s| !s.workspace_scoped) => {
            setup(ui, state, p, "Update and recompile Sortie",
                "Install the latest Sortie plugin and recompile it.");
            return;
        }
        AotLoadStatus::Loaded => {}
    }

    let scoped_screen = screen.filter(|s| !s.asleep && s.workspace_id.as_deref() == state.explorer_workspace_id());
    let Some(screen) = scoped_screen else {
        super::show_loading(ui, p, "Loading workspace sessions");
        return;
    };
    if let Some(err) = screen.tree.render_error() {
        let action = TextButton::new(ButtonKind::Secondary, "Plugin settings");
        if empty_state(ui, p, Icon::CircleAlert, "Could not display Sortie", err, Some(action)) {
            crate::ui::settings::open_plugins_section();
            state.open_view(crate::state::ActiveView::Settings);
        }
        return;
    }
    let scroll_key = match screen.workspace_id.as_deref() {
        Some(ws_id) => format!("sortie_sessions/{ws_id}"),
        None => "sortie_sessions".to_owned(),
    };
    let event = ui.push_id(("sortie_workspace", screen.workspace_id.as_deref()), |ui| {
        let area = egui::ScrollArea::vertical().auto_shrink([false, false]);
        super::tab_scroll(ui, &scroll_key, area, |ui, area| {
            area.show(ui, |ui| render_plugin_ui_tree(ui, p, &screen.tree))
        }).inner
    }).inner;
    if let Some(event) = event {
        state.dispatch_aot_event("sortie", &event, ui.ctx());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ExplorerTab;
    use crate::ui::explorer::show_right_explorer;

    fn render_texts(ctx: &egui::Context, state: &mut AppState) -> Vec<String> {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(420.0, 520.0));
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
    fn sortie_tab_distinguishes_no_workspace_connecting_disconnected_and_setup() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.show_right_explorer = true;
        state.explorer.active_tab = ExplorerTab::Sortie;

        let texts = render_texts(&ctx, &mut state);
        assert!(texts.iter().any(|t| t == "No workspace selected"), "{texts:?}");

        state.selected_workspace_id = Some("ws-1".into());
        state.connection = ConnectionState::Connecting("Connecting".into());
        let texts = render_texts(&ctx, &mut state);
        assert!(texts.iter().any(|t| t == "Loading Sortie"), "{texts:?}");
        assert!(!texts.iter().any(|t| t == "Not connected"), "{texts:?}");

        state.connection = ConnectionState::Disconnected("Daemon offline".into());
        let texts = render_texts(&ctx, &mut state);
        assert!(texts.iter().any(|t| t == "Not connected"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Daemon offline"), "{texts:?}");

        state.connection = ConnectionState::Connected(Default::default());
        let texts = render_texts(&ctx, &mut state);
        if !cfg!(windows) {
            assert!(texts.iter().any(|t| t == "Set up Sortie"), "{texts:?}");
            assert!(texts.iter().any(|t| t == "Plugin settings"), "{texts:?}");
        }
    }
}
