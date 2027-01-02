mod activity;
mod details;
mod empty;
mod headers;
mod messages;
mod permissions;
mod quotes;
pub(super) use quotes::active_label_selection;
mod rows;
mod scroll;
mod subagents;
mod tool_labels;
mod tools;
mod view;
mod work_card;

#[cfg(test)]
mod tests;

pub use activity::show_todo_items;
pub use details::{DetailStyle, show_diff, show_rule, show_tool_detail};
pub use empty::{open_connection_settings, show_unconnected, unconnected_note};
pub use headers::paint_diff_stats;
pub use rows::unfold_turn_of;
pub use tool_labels::{paint_call_icon, relative_path, shorten_path, tool_row_icon, tool_target};
pub use view::{show_timeline, show_timeline_for};

pub(crate) use activity::format_running_tool_badge;
pub(super) use details::{has_known_detail, show_known_detail, show_markdown};
pub(super) use headers::{RowHeader, row_header};
pub(in crate::ui) use messages::split_hexu_ui_context;
pub(super) use scroll::above_jump_button;
pub(super) use subagents::{
    LinkedSubagent, linked_subagent_description, linked_subagents, show_linked_subagents,
};

use crate::config::{AgentStepsLevel, ChatDisplay, ContentWidthPreset};
use crate::markdown::MdStyle;
use crate::protocol::{AgentMetric, AgentUsage, ProviderSnapshotEntry, ProviderSubagentDescriptor};
use crate::state::{AgentEntry, RemoteImageState};
use crate::theme::Palette;
use crate::ui::timeline_tasks::BlockDetailsTarget;
use scroll::Anchor;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;

/// The hover fill of a tool row reaches this far past the text column, so its icon lines up with
/// the text.
const ROW_OUTSET: f32 = 8.0;
/// Row header icon center X and label start X.
const ICON_X: f32 = 8.0;
const LABEL_X: f32 = 24.0;
/// Space between a card's edge and its content.
const CARD_PAD: f32 = 12.0;
/// Extra space above and below an open tool card.
const OPEN_CARD_GAP: f32 = 4.0;
const TOOL_ROW_HEIGHT: f32 = 28.0;
/// Height of the copy and time row under a message.
const FOOTER_HEIGHT: f32 = 24.0;

/// Corner radius honoring classic square (`win2k`, `macos9`, `nextstep`) and Windows XP themes.
pub(super) const fn themed_radius(p: &Palette, standard: u8) -> egui::CornerRadius {
    if p.win2k || p.macos9 || p.nextstep {
        egui::CornerRadius::ZERO
    } else if p.winxp {
        egui::CornerRadius::same(if standard > 4 { 4 } else { standard })
    } else {
        egui::CornerRadius::same(standard)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TimelineOpts {
    pub content_width: ContentWidthPreset,
    pub user_bubble_percent: u8,
    pub content_font_size: f32,
    pub code_font_size: f32,
    pub auto_expand_reasoning: bool,
    pub display: ChatDisplay,
    pub message_gap: f32,
    pub tool_gap: f32,
    pub agent_steps: Option<AgentStepsLevel>,
    pub tool_icons: bool,
    pub open_failed_calls: bool,
    pub block_details_panel: bool,
    pub rich_turn_footer: bool,
    pub quote_actions: bool,
}

enum TimelineAction {
    PreviousTurn(u64),
    ForkTurn(String),
    PluginSlot(crate::plugin_slots::SlotEvent),
    OpenDetails(BlockDetailsTarget),
    OpenProviderSubagent(String),
    OpenAttachedFile(PathBuf),
    DownloadArtifact { cwd: String, path: String },
    Quote(String),
    Toast(String),
    SetUserBubblePercent { percent: u8, commit: bool },
    StopAgent,
}

/// What rows need to draw themselves.
#[derive(Clone)]
pub(super) struct RowContext<'a> {
    pub(super) p: &'a Palette,
    message_slot: &'a crate::plugin_slots::SlotItems<'a>,
    agent_id: &'a str,
    agents: &'a HashMap<String, AgentEntry>,
    provider_subagents: &'a [ProviderSubagentDescriptor],
    cwd: Option<&'a str>,
    providers: &'a [ProviderSnapshotEntry],
    provider: Option<&'a str>,
    model: Option<String>,
    thinking: Option<String>,
    usage: Option<&'a AgentUsage>,
    session_metrics: &'a [AgentMetric],
    anim_time: f64,
    /// Cached wall-clock Unix seconds for the current frame.
    now_secs: i64,
    opts: TimelineOpts,
    /// Last turn still active (working or awaiting reply).
    live: bool,
    /// Whether the quiet-working row can offer an inline Stop action.
    can_stop: bool,
    /// Seconds since the last observed activity for a running agent, if known.
    quiet_secs: Option<i64>,
    /// Set when a click opens or closes a row.
    toggled: &'a Cell<bool>,
    /// The row to scroll back to, and where its top is.
    wanted: Option<u64>,
    wanted_top: &'a Cell<Option<f32>>,
    /// The first row in view and its top.
    first: &'a Cell<Option<(u64, f32)>>,
    anchor: &'a Anchor,
    /// Side-effect emitted by a timeline control (open details, quote, copy toast).
    action: &'a RefCell<Option<TimelineAction>>,
    turn_navigation: bool,
    fork_turn: bool,
    remote_images: &'a HashMap<String, RemoteImageState>,
    remote_image_requests: &'a RefCell<Vec<String>>,
    /// True only when the active Find bar has a non-empty query.
    find_active: bool,
    /// Key covering active Find query and current match for retained rows.
    find_key: u64,
    execution_selection: &'a Cell<Option<u64>>,
    execution_jump: &'a Cell<Option<u64>>,
}

impl<'a> RowContext<'a> {
    /// The title of the agent with this id, or the project and name of a workspace.
    fn title_of(&self, id: &str) -> Option<Cow<'a, str>> {
        if !id.starts_with("wks_") {
            return Some(self.agents.get(id)?.snapshot.display_title().into());
        }
        let inside = |agent: &&AgentEntry| agent.snapshot.workspace_id.as_deref() == Some(id);
        let agent = self.agents.values().find(inside)?;
        let name = agent.project.as_ref().and_then(|p| p.workspace_name.as_deref());
        Some(match name.filter(|name| !matches!(*name, "" | "Main")) {
            Some(name) => format!("{} · {name}", agent.project_label).into(),
            None => agent.project_label.as_str().into(),
        })
    }

    const fn images(&self) -> crate::media::DaemonImages<'a> {
        crate::media::DaemonImages { cache: self.remote_images, requests: self.remote_image_requests }
    }

    const fn detail_style(&self) -> DetailStyle<'a> {
        DetailStyle {
            images: Some(self.images()),
            p: self.p,
            cwd: self.cwd,
            font_size: self.opts.content_font_size,
            code_font_size: self.opts.code_font_size,
            wrap: true,
            raw: false,
        }
    }

    const fn md_style(&self) -> MdStyle {
        MdStyle {
            font_size: self.opts.content_font_size,
            code_font_size: self.opts.code_font_size,
            muted: false,
        }
    }
}
