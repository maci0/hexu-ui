mod accounts;
pub(crate) mod activity_inspector;
pub mod add_project;
pub mod agent_data;
pub mod agent_graph;
pub mod agent_isolation;
pub(crate) mod arena;
mod kanban;
pub mod timeline_tasks;
pub(crate) mod work_cards;
pub mod browser;
pub mod bulk_archive;
#[cfg(hexu_ui_ghostty)]
mod cell_lines;
pub mod command_center;
pub(crate) mod transcript_search;
pub mod completions;
pub mod daemon_settings;
pub mod composer;
pub(crate) mod steer_queue;
pub mod composer_light;
pub mod cua;
pub mod curtain;
pub(crate) mod detail_render;
pub mod disk;
pub mod elements;
pub mod explorer;
pub(crate) mod execution_timeline;
mod turn_changes;
pub mod find;
mod file_menu;
mod fit;
pub mod frame_stats;
pub mod fs_stats;
pub mod glass;
pub mod help;
pub mod home;
pub(crate) mod file_delivery_card;
pub(crate) mod link_card;
pub(crate) mod link_menu;
pub mod manager_dictation;
#[cfg(target_os = "linux")]
mod mic_picker;
mod mode_rates;
mod model_picker;
pub(crate) mod microvm;
pub mod new_workspace;
mod worktree_commit_picker;
pub mod overview;
pub mod ping;
mod plugin_settings;
pub(crate) use plugin_settings::select_plugin;
pub mod plugins;
pub(crate) mod phone;
mod skills;
pub mod processes;
pub mod question;
pub mod pull_request;
pub mod queue;
pub mod schedules;
pub mod scratch;
pub mod session_import;
pub(crate) mod remote_devices;
pub mod settings;
pub(crate) mod mcp_settings;
pub(crate) mod shader;
#[cfg(all(test, feature = "bench"))]
pub(crate) use shader::offscreen as benchmark_offscreen;
pub(crate) mod setup;
pub mod sidebar;
pub mod split;
pub mod spydr;
pub mod bug_reports;
pub mod statistics;
mod storage;
pub mod stale;
pub mod office;
pub mod subagents;
pub mod sweep;
pub mod switcher;
pub mod suggestions;
pub mod tab_drag;
pub mod tabs;
pub(crate) mod terminal;
mod terminal_handoff;
mod theme_rows;
pub(crate) mod quick_terminal;
pub(crate) mod restore_bar;
pub mod workspace_map;
mod workspace_picker;
mod workspace_tab;
pub mod timeline;
pub mod titlebar;
pub(crate) mod turn_navigation;
pub mod turn_rail;
pub mod units;
pub mod update_toast;
pub mod vibe;
pub mod visual_ask;
pub mod voice_settings;
mod spelling;
pub mod widgets;
pub mod yolo;
mod classic_window;
pub mod win2k_window;
pub mod winxp_window;

mod app_frame;
mod dialogs;
mod input;
mod notifications;
pub(crate) mod question_queue;
mod page;
mod settings_view;
mod shortcuts;
mod tab_rail;
mod file_tabs;
mod window_titles;
#[cfg(test)]
pub(crate) mod tests;

use crate::state::AppState;
use egui::Vec2;

pub use app_frame::render_app;
pub use input::accept_slow_clicks;
pub(crate) use notifications::{compact_markdown_preview, plain_markdown_text};
pub(crate) use input::SpaceHold;
use page::paint_sheet;
use settings_view::dispatch_settings;
use shortcuts::palette_keys;
use tab_rail::paint_fade;
use window_titles::write_workspace_short_label;
pub(crate) use window_titles::{
    active_workspace, view_label, workspace_project_icon, workspace_project_name,
};
pub use window_titles::{APP_TITLE, window_title, write_window_title};

/// Space between the content card and the window's edge.
const CARD_MARGIN: f32 = 8.0;
const CARD_RADIUS: f32 = 12.0;

fn across(x: f32) -> egui::emath::TSTransform {
    egui::emath::TSTransform::from_translation(Vec2::new(x, 0.0))
}

/// Sends `ViewportCommand::Title` only when the computed window title changes.
pub fn sync_window_title(ctx: &egui::Context, state: &mut AppState) {
    let mut buf = std::mem::take(&mut state.window_title_buf);
    buf.clear();
    write_window_title(state, &mut buf);
    if buf != state.last_window_title {
        state.last_window_title.clear();
        state.last_window_title.push_str(&buf);
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(state.last_window_title.clone()));
    }
    state.window_title_buf = buf;
}
