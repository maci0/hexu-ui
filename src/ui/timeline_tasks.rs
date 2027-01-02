//! Timeline and task enhancements: semantic program/MCP tool icons, Block Details side panel,
//! and Kanban Tasks board with details sidebar and keyboard navigation.

use crate::client::UiCommand;
use crate::compaction;
use crate::display::{
    error_text, head, home_relative, model_name, plural, provider_name, relative_time,
    single_line_summary,
};
use crate::icons::{FileIcon, Icon};
use crate::keybindings::ShortcutAction;
use crate::markdown::MdStyle;
use crate::protocol::{
    AgentPermissionRequest, AgentSnapshot, AgentStatus, PermissionAnswer, ProviderSnapshotEntry, ProviderSubagentDescriptor, TodoItem,
    ToolCallDetail, thinking_label,
};
use crate::session::{recall, remember, remember_flag};
use crate::state::{AgentEntry, AppState, TimelineRow, TimelineRowKind};
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::composer::usage_tone;
use crate::ui::explorer::show_source;
use crate::ui::fit::{self, FitPanel};
use crate::ui::processes::paint_cpu_use;
use crate::ui::question::{asked, short_title, subject};
use crate::ui::timeline::{
    DetailStyle, has_known_detail, linked_subagent_description, linked_subagents, paint_call_icon,
    paint_diff_stats, relative_path, shorten_path, show_diff, show_known_detail, show_linked_subagents,
    show_rule, show_todo_items, show_tool_detail, show_unconnected, tool_row_icon, tool_target,
};
use crate::ui::frame_stats;
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, CONTROL_RADIUS, IconButton, MenuRow, TextButton, Tone,
    cached_no_wrap_galley, clear_of_fades, confirm_dialog, context_menu, copy_button,
    elided_galley, empty_state, first_baseline, frame_render_metrics, hairline, has_open_menu,
    hover_fill, key_hints, label_at, menu_caption, menu_row, menu_separator, muted, neutral_fill,
    notice, page_header, paint_cached_text, paint_file_icon, paint_focus_ring, paint_hover,
    paint_icon, paint_meter, paint_meter_mark, paint_status_indicator, paint_truncated_text,
    painted_fill, pointer_in, row_galley_top, search_field_with_key, segmented_control,
    show_with_end_fades, tooltip, truncated_galley, ui_text, wrapped_galley,
};
use crate::win2k;
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Key, Layout, Margin, Modifiers, Pos2, Rangef, Rect,
    Sense, Stroke, StrokeKind, Ui, Vec2,
};
use fastframe_fonts::Weight;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

// ---------------------------------------------------------------------------
// 1. Semantic program & MCP service icon resolution
// ---------------------------------------------------------------------------

/// Resolves a semantic icon for a tool call by inspecting shell commands and MCP server names,
/// matching the timeline’s tool icon rules.
pub fn resolve_tool_icon(label: &str, detail: Option<&ToolCallDetail>) -> Option<Icon> {
    let kind = detail.map_or("", |d| d.kind.as_str());
    if kind == "shell"
        && let Some(cmd) = detail.and_then(|d| d.command.as_deref())
        && let Some(icon) = shell_program_icon(cmd)
    {
        return Some(icon);
    }
    if kind == "git" || kind == "worktree_setup" {
        return Some(Icon::GitBranch);
    }
    if kind == "mcp" || label.starts_with("mcp__") || label.contains(" / ") {
        if let Some(icon) = mcp_service_icon(label) {
            return Some(icon);
        }
        return Some(Icon::Plug);
    }
    None
}

/// Extracts the primary program name from a shell command, skipping `cd ... &&`, env vars,
/// `sudo`/`env`, and common runners (`npx`, `bunx`, `uvx`, `pnpx`).
pub fn extract_shell_program(command: &str) -> Option<String> {
    // Take the last chained command if the command starts with `cd ... &&` or `cd ... ;`
    let mut rest = command.trim();
    loop {
        if rest.starts_with("cd ") {
            if let Some(idx) = rest.find("&&") {
                rest = rest[idx + 2..].trim_start();
                continue;
            }
            if let Some(idx) = rest.find(';') {
                rest = rest[idx + 1..].trim_start();
                continue;
            }
        }
        break;
    }

    let mut tokens = rest.split_whitespace().peekable();
    while let Some(&tok) = tokens.peek() {
        // Skip env assignments like FOO=bar
        if tok.contains('=') && !tok.starts_with('-') && !tok.starts_with('/') {
            tokens.next();
            continue;
        }
        let base = tok.rsplit('/').next().unwrap_or(tok);
        if matches!(
            base,
            "sudo" | "env" | "command" | "exec" | "time" | "nohup" | "nice" | "timeout"
        ) {
            tokens.next();
            // Skip flags belonging to wrapper (e.g. `env -u FOO`, `timeout 10`)
            while let Some(&next) = tokens.peek() {
                if next.starts_with('-') {
                    let flag = tokens.next().unwrap();
                    if matches!(flag, "-u" | "-C" | "-S" | "-g" | "-U")
                        && tokens.peek().is_some_and(|t| !t.starts_with('-'))
                    {
                        tokens.next();
                    }
                } else if base == "timeout"
                    && next.chars().all(|c| c.is_ascii_digit() || c == 's')
                {
                    tokens.next();
                } else {
                    break;
                }
            }
            continue;
        }
        break;
    }

    let first = tokens.next()?;
    let mut prog = normalize_program(first);
    // Runners: look at the next non-flag token if it's a known tool.
    if matches!(prog.as_str(), "npx" | "pnpx" | "bunx" | "uvx" | "pipx") {
        for tok in tokens {
            if !tok.starts_with('-') {
                let candidate = normalize_program(tok);
                if !candidate.is_empty() {
                    prog = candidate;
                }
                break;
            }
        }
    }
    (!prog.is_empty()).then_some(prog)
}

fn normalize_program(raw: &str) -> String {
    let base = raw.rsplit('/').next().unwrap_or(raw);
    let base = base.strip_suffix(".exe").unwrap_or(base);
    let base = base.to_ascii_lowercase();
    // Strip version suffixes like python3.12 -> python, pip3 -> pip
    if let Some(prefix) = base.strip_prefix("python")
        && prefix.chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        return "python".to_owned();
    }
    if let Some(prefix) = base.strip_prefix("pip")
        && prefix.chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        return "pip".to_owned();
    }
    base
}

fn shell_program_icon(command: &str) -> Option<Icon> {
    let prog = extract_shell_program(command)?;
    let icon = match prog.as_str() {
        "git" | "gh" | "glab" => Icon::GitBranch,
        "claude" => Icon::BrandClaude,
        "codex" => Icon::BrandOpenAi,
        "gemini" => Icon::BrandGemini,
        "opencode" => Icon::BrandOpenCode,
        "cursor-agent" | "cursor" => Icon::BrandCursor,
        "copilot" => Icon::BrandCopilot,
        "omp" | "pi" => Icon::BrandPi,
        "microagent" => Icon::BrandMicroagent,
        "glm-acp-agent" => Icon::BrandZai,
        "rg" | "grep" | "egrep" | "fgrep" | "fd" | "find" | "ag" => Icon::Search,
        "curl" | "wget" | "http" | "xh" | "playwright" | "puppeteer" | "chrome" | "chromium" => {
            Icon::Globe
        }
        "diff" | "difft" | "colordiff" => Icon::FileDiff,
        "tar" | "zip" | "unzip" | "gzip" | "gunzip" | "7z" | "xz" => Icon::Archive,
        "ssh" | "scp" | "sftp" | "rsync" | "mosh" | "kubectl" | "helm" | "docker" | "podman" => {
            Icon::Server
        }
        "open" | "xdg-open" => Icon::ExternalLink,
        "hexu" | "paseo" => Icon::Sparkles,
        "pytest" | "vitest" | "jest" | "mocha" | "cargo" | "make" | "cmake" => Icon::Play,
        _ => return None,
    };
    Some(icon)
}

fn mcp_service_icon(label: &str) -> Option<Icon> {
    let norm: String = label
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if norm.contains("github") || norm.contains("gitlab") || norm.contains("bitbucket") || norm.contains("git") {
        Some(Icon::GitBranch)
    } else if norm.contains("browser")
        || norm.contains("playwright")
        || norm.contains("puppeteer")
        || norm.contains("chrome")
        || norm.contains("fetch")
        || norm.contains("firecrawl")
    {
        Some(Icon::Globe)
    } else if norm.contains("search")
        || norm.contains("brave")
        || norm.contains("tavily")
        || norm.contains("perplexity")
        || norm.contains("exa")
    {
        Some(Icon::Search)
    } else if norm.contains("filesystem") || norm.contains("gdrive") || norm.contains("googledrive") {
        Some(Icon::FolderOpen)
    } else if norm.contains("memory") || norm.contains("sequentialthinking") {
        Some(Icon::Brain)
    } else if norm.contains("time") || norm.contains("calendar") || norm.contains("schedule") {
        Some(Icon::Clock)
    } else if norm.contains("slack")
        || norm.contains("discord")
        || norm.contains("telegram")
        || norm.contains("feishu")
        || norm.contains("lark")
        || norm.contains("teams")
    {
        Some(Icon::MessageSquare)
    } else if norm.contains("hexu") || norm.contains("paseo") {
        Some(Icon::Sparkles)
    } else {
        Some(Icon::Plug)
    }
}

// ---------------------------------------------------------------------------
// 2. Block Details side panel
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WorkFilter {
    #[default]
    All,
    Read,
    Edit,
    Shell,
    Search,
    Failed,
}

impl WorkFilter {
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::Read,
        Self::Edit,
        Self::Shell,
        Self::Search,
        Self::Failed,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Read => "Read",
            Self::Edit => "Edit",
            Self::Shell => "Shell",
            Self::Search => "Search",
            Self::Failed => "Failed",
        }
    }

    pub fn matches(self, row: &TimelineRow) -> bool {
        let TimelineRowKind::ToolCall {
            status,
            detail,
            error,
            ..
        } = &row.kind
        else {
            return self == Self::All;
        };
        let kind = detail.as_ref().map_or("", |d| d.kind.as_str());
        match self {
            Self::All => true,
            Self::Read => kind == "read",
            Self::Edit => matches!(kind, "edit" | "write"),
            Self::Shell => matches!(kind, "shell" | "worktree_setup" | "git"),
            Self::Search => matches!(kind, "search" | "fetch"),
            Self::Failed => is_tool_failed(status, error.as_deref()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockDetailsTarget {
    /// One timeline row: a tool call, reasoning, or a task list.
    Row {
        agent_id: String,
        row_id: u64,
        /// The work card whose list it was opened from.
        from: Option<Box<BlockDetailsTarget>>,
    },
    /// The calls of a work card.
    WorkCard {
        agent_id: String,
        row_ids: Vec<u64>,
        filter: WorkFilter,
    },
    /// An edited file: what a work card's calls changed in it, or all of it as it is on disk.
    EditedFile {
        agent_id: String,
        path: String,
        row_ids: Vec<u64>,
        show_full_file: bool,
    },
}

impl BlockDetailsTarget {
    pub fn agent_id(&self) -> &str {
        match self {
            Self::Row { agent_id, .. }
            | Self::WorkCard { agent_id, .. }
            | Self::EditedFile { agent_id, .. } => agent_id,
        }
    }
}

/// What a click or key in the details panel asks for.
enum DetailsEvent {
    Close,
    Open(BlockDetailsTarget),
    OpenProviderSubagent(String),
    Zoom(i16),
    ResetZoom,
    Quote(String),
}

/// Details panel header bar.
#[derive(Default)]
struct DetailsHeader<'a> {
    /// `None` uses the file icon for `title`.
    icon: Option<Icon>,
    /// `(running, failed)` call state.
    call: (bool, bool),
    title: &'a str,
    /// Muted text after the title.
    note: &'a str,
    back: Option<&'a BlockDetailsTarget>,
    /// Index among navigable rows and `(prev, next)` neighbors.
    step: Option<(usize, usize, Option<BlockDetailsTarget>, Option<BlockDetailsTarget>)>,
    /// Whether keyboard step shortcuts (`Left` / `Right`) may fire.
    nav_free: bool,
}

const DETAILS_WRAP_KEY: &str = "timeline_tasks/details/wrap";
const DETAILS_RAW_KEY: &str = "timeline_tasks/details/raw";

/// The panel beside the conversation with everything about one call, card, or edited file.
pub fn show_block_details_panel(ui: &mut Ui, state: &mut AppState) {
    let shown_agent = state.selected_agent_id.as_deref();
    let target = state
        .block_details
        .take_if(|t| shown_agent != Some(t.agent_id()) || !state.config.timeline_tasks.use_block_details());
    drop(target);
    let Some(target) = state.block_details.clone() else {
        return;
    };
    let p = state.palette;
    let mut event = None;
    let mut wrap = recall::<bool>(DETAILS_WRAP_KEY).unwrap_or(true);
    let (can_zoom, can_wrap) = match &target {
        BlockDetailsTarget::Row { agent_id, row_id, .. } => {
            let is_todo = state
                .timelines
                .get(agent_id)
                .and_then(|tl| tl.rows.iter().find(|r| r.id == *row_id))
                .is_some_and(|r| matches!(r.kind, TimelineRowKind::Todo { .. }));
            (!is_todo, !is_todo)
        }
        BlockDetailsTarget::WorkCard { .. } => (false, false),
        BlockDetailsTarget::EditedFile { show_full_file, .. } => (true, !show_full_file),
    };
    if !ui.ctx().egui_wants_keyboard_input()
        && !egui::Popup::is_any_open(ui.ctx())
        && state.loss_question.is_none()
        && !state.command_center.open
    {
        ui.ctx().input_mut(|i| {
            let mut pressed = |key| i.consume_key(Modifiers::NONE, key);
            if pressed(Key::Escape) {
                event = Some(DetailsEvent::Close);
            } else if can_zoom
                && (pressed(Key::Plus)
                    || i.consume_key(Modifiers::SHIFT, Key::Plus)
                    || pressed(Key::Equals)
                    || i.consume_key(Modifiers::SHIFT, Key::Equals))
            {
                event = Some(DetailsEvent::Zoom(10));
            } else if can_zoom && pressed(Key::Minus) {
                event = Some(DetailsEvent::Zoom(-10));
            } else if can_zoom && pressed(Key::Num0) {
                event = Some(DetailsEvent::ResetZoom);
            } else if can_wrap && pressed(Key::W) {
                wrap = !wrap;
                remember(DETAILS_WRAP_KEY, wrap);
            }
        });
    }

    let avail = ui.available_width();
    let min_w = 320.0_f32.min((avail * 0.6).max(220.0_f32.min(avail)));
    let max_w = (avail * 0.55).max(min_w);
    let usual = (avail * 0.4).clamp(min_w.min(340.0), 520.0).min(max_w);
    let id = "timeline_tasks_block_details";
    let panel = egui::Panel::right(id)
        .default_size(usual)
        .frame(egui::Frame::new().fill(p.surface1).inner_margin(Margin {
            bottom: frame_stats::strip(state) as i8,
            ..Margin::ZERO
        }))
        .show_separator_line(true);
    FitPanel { id, panel, widths: Rangef::new(min_w, max_w) }
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            // Prose fills any width. The rule beside the panel is part of it.
            fit::lacks(ui.painter(), |_| usual - 1.0 - ui.max_rect().width());
            let shown = match &target {
                BlockDetailsTarget::Row { row_id, from, .. } => {
                    show_row_details(ui, state, &p, &target, *row_id, from.as_deref(), wrap)
                }
                BlockDetailsTarget::WorkCard { row_ids, filter, .. } => {
                    show_card_details(ui, state, &p, &target, row_ids, *filter)
                }
                BlockDetailsTarget::EditedFile { path, row_ids, show_full_file, .. } => {
                    show_file_details(ui, state, &p, &target, (path, row_ids, *show_full_file), wrap)
                }
            };
            event = event.take().or(shown);
        });

    let zoom = &mut state.config.timeline_tasks.details_zoom_percent;
    let new_zoom = match event {
        Some(DetailsEvent::Zoom(by)) => zoom.saturating_add_signed(by).clamp(60, 190),
        Some(DetailsEvent::ResetZoom) => 100,
        _ => *zoom,
    };
    if new_zoom != *zoom {
        *zoom = new_zoom;
        state.config.save();
    }
    match event {
        Some(DetailsEvent::Close) => state.block_details = None,
        Some(DetailsEvent::Open(target)) => state.block_details = Some(target),
        Some(DetailsEvent::OpenProviderSubagent(subagent_id)) => {
            let parent_id = target.agent_id().to_owned();
            state.block_details = None;
            state.open_provider_subagent(parent_id, subagent_id);
        }
        Some(DetailsEvent::Quote(text)) => insert_quote_into_composer(state, &text),
        _ => {}
    }
}

fn details_zoom(state: &AppState) -> f32 {
    f32::from(state.config.timeline_tasks.details_zoom_percent) / 100.0
}

fn show_row_details(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    target: &BlockDetailsTarget,
    row_id: u64,
    from: Option<&BlockDetailsTarget>,
    wrap: bool,
) -> Option<DetailsEvent> {
    let agent_id = target.agent_id();
    let zoom = details_zoom(state);
    let code_size = (state.config.code_font_size * zoom).round();
    let prose_size = (state.config.content_font_size * zoom).round();
    let by_program = state.config.timeline_tasks.use_tool_icons();
    let quotes = state.config.timeline_tasks.use_quote_actions();
    let cwd = state.agents.get(agent_id).map(|a| a.snapshot.cwd.clone());
    let agent_live = state
        .agents
        .get(agent_id)
        .is_some_and(|a| a.snapshot.is_running());
    let nav_free = state.loss_question.is_none() && !state.command_center.open;
    let anim_time = state.anim_time();
    let provider_subagents = state
        .provider_subagents
        .get(agent_id)
        .map_or(&[][..], Vec::as_slice);
    let Some(rows) = state.timelines.get_mut(agent_id).map(|tl| &mut tl.rows) else {
        return Some(DetailsEvent::Close);
    };

    let steps: Vec<u64> = match from {
        Some(BlockDetailsTarget::WorkCard { row_ids, .. }) => row_ids.clone(),
        _ => rows
            .iter()
            .filter(|row| has_details(row, provider_subagents))
            .map(|row| row.id)
            .collect(),
    };
    let at = steps.iter().position(|id| *id == row_id);
    let neighbour = |at: Option<usize>| {
        Some(BlockDetailsTarget::Row {
            agent_id: agent_id.to_owned(),
            row_id: *steps.get(at?)?,
            from: from.cloned().map(Box::new),
        })
    };
    let step = at.filter(|_| steps.len() > 1).map(|at| {
        let (before, after) = (neighbour(at.checked_sub(1)), neighbour(Some(at + 1)));
        (at + 1, steps.len(), before, after)
    });
    let Some(row) = rows.iter_mut().find(|row| row.id == row_id) else {
        return Some(DetailsEvent::Close);
    };
    let mut call = (false, false);
    let (icon, title, copied) = match &row.kind {
        TimelineRowKind::ToolCall { call_id, name, status, detail, error, .. } => {
            call = call_state_for_agent(status, error.as_deref(), agent_live);
            let detail = detail.as_deref();
            let icon = tool_row_icon(name, detail, by_program);
            let mut copy = tool_copy_text(detail, error.as_deref());
            if copy.is_empty() {
                let linked = linked_subagents(provider_subagents, call_id, name, detail);
                if let Some(desc) = linked_subagent_description(&linked, detail) {
                    copy = desc;
                }
            }
            (icon, name.clone(), Cow::Borrowed(copy))
        }
        TimelineRowKind::Reasoning { md, .. } => (Icon::Brain, "Thinking".to_owned(), Cow::Borrowed(md.source.as_str())),
        TimelineRowKind::Todo { items } => {
            let mark = |item: &TodoItem| if item.is_done() { 'x' } else { ' ' };
            let lines = items.iter().map(|item| format!("- [{}] {}", mark(item), item.text));
            (Icon::ListChecks, "Tasks".to_owned(), Cow::Owned(lines.collect::<Vec<_>>().join("\n")))
        }
        _ => return Some(DetailsEvent::Close),
    };

    let supports_raw_toggle = matches!(
        row.kind,
        TimelineRowKind::ToolCall { .. } | TimelineRowKind::Reasoning { .. }
    );
    let supports_wrap = supports_raw_toggle;
    let supports_zoom = supports_raw_toggle;
    let has_copy = !copied.trim().is_empty();
    let mut raw = recall::<bool>(DETAILS_RAW_KEY).unwrap_or(false);
    let header = DetailsHeader {
        icon: Some(icon),
        call,
        title: &title,
        note: "",
        back: from,
        step,
        nav_free,
    };
    let mut event = details_header(ui, p, header, anim_time);
    if supports_raw_toggle || supports_zoom || supports_wrap || has_copy {
        let tools = details_tools(
            ui,
            p,
            supports_zoom.then_some(zoom),
            supports_wrap.then_some(wrap),
            supports_raw_toggle,
            |ui| {
                if supports_raw_toggle
                    && let Some(picked) =
                        segmented_control(ui, p, &[(false, "Formatted"), (true, "Raw")], raw)
                {
                    raw = picked;
                    remember(DETAILS_RAW_KEY, raw);
                }
            },
            |ui| {
                if has_copy {
                    copy_button(ui, p, "Copy", &copied);
                }
                let quote = IconButton::new(Icon::Quote, "Quote in the message box").small();
                (quotes && has_copy && quote.show(ui, p).clicked())
                    .then(|| DetailsEvent::Quote(copied.into_owned()))
            },
        );
        event = event.or(tools);
    }
    let mut open_subagent = None;
    let requests = Default::default();
    let images = Some(crate::media::DaemonImages { cache: &state.remote_images, requests: &requests });
    details_body(ui, ("timeline_tasks_details_row", row_id, raw), wrap, |ui| match &mut row.kind {
        TimelineRowKind::ToolCall { call_id, name, detail, error, .. } => {
            let cwd = cwd.as_deref();
            let style = DetailStyle { images, p, cwd, font_size: prose_size, code_font_size: code_size, wrap, raw };
            let linked = linked_subagents(provider_subagents, call_id, name, detail.as_deref());
            let extra = linked_subagent_description(&linked, detail.as_deref());
            let has_body = has_known_detail(detail.as_deref(), error.as_deref()) || extra.is_some();
            if !linked.is_empty() {
                if let Some(child_id) = show_linked_subagents(ui, p, anim_time, &linked, name) {
                    open_subagent = Some(child_id);
                }
                if has_body {
                    show_rule(ui, style);
                }
            }
            if has_body {
                show_known_detail(ui, detail.as_deref(), error.as_deref(), extra, style);
            } else if linked.is_empty() {
                show_tool_detail(ui, detail.as_deref(), error.as_deref(), style);
            }
        }
        TimelineRowKind::Reasoning { md, .. } => {
            if raw {
                let style = DetailStyle {
                    images: None,
                    p,
                    cwd: cwd.as_deref(),
                    font_size: prose_size,
                    code_font_size: code_size,
                    wrap,
                    raw: true,
                };
                crate::ui::detail_render::show_section_header(ui, p, "Thinking", None, false);
                crate::ui::detail_render::show_raw_block(
                    ui,
                    &md.source,
                    p.foreground,
                    style,
                    crate::ui::detail_render::MAX_DETAIL_LINES,
                );
            } else {
                let style = MdStyle { font_size: prose_size, code_font_size: code_size, muted: false };
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(12, 10))
                    .show(ui, |ui| md.render_with_images(ui, &p.on_card(), style, cwd.as_deref(), None, images));
            }
        }
        TimelineRowKind::Todo { items } => {
            if items.is_empty() {
                egui::Frame::new()
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        notice(ui, p, Icon::ListChecks, Tone::Neutral, "No tasks in this list.");
                    });
            } else {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(12, 7))
                    .show(ui, |ui| show_todo_items(ui, p, items, 16.0));
            }
        }
        _ => {}
    });
    for path in requests.into_inner() {
        state.request_remote_image(&path);
    }
    if let Some(child_id) = open_subagent {
        return Some(DetailsEvent::OpenProviderSubagent(child_id));
    }
    event
}

fn is_tool_failed(status: &str, error: Option<&str>) -> bool {
    crate::core_services::activity_presentation().classify_tool_phase(status)
        == hexu_activity_api::ToolPhase::Failed
        || error.is_some()
}

/// `(running, failed)` call state.
fn call_state(status: &str, error: Option<&str>) -> (bool, bool) {
    (
        crate::state::is_tool_running_status(status),
        is_tool_failed(status, error),
    )
}

/// `(running, failed)` call state gated on whether the owning agent is currently running.
fn call_state_for_agent(status: &str, error: Option<&str>, live: bool) -> (bool, bool) {
    let (running, failed) = call_state(status, error);
    (live && running, failed)
}

/// Selects timeline rows whose ids appear in `row_ids`, using a hash set for large lists.
fn matching_rows<'a>(rows: &'a [TimelineRow], row_ids: &[u64]) -> Vec<&'a TimelineRow> {
    if row_ids.len() > 16 {
        let wanted: std::collections::HashSet<u64, crate::ui::widgets::FxBuildHasher> =
            row_ids.iter().copied().collect();
        rows.iter().filter(|row| wanted.contains(&row.id)).collect()
    } else {
        rows.iter().filter(|row| row_ids.contains(&row.id)).collect()
    }
}

/// Whether a row can be opened in the details panel.
fn has_details(row: &TimelineRow, provider_subagents: &[ProviderSubagentDescriptor]) -> bool {
    match &row.kind {
        TimelineRowKind::ToolCall { call_id, name, detail, error, .. } => {
            let linked = linked_subagents(provider_subagents, call_id, name, detail.as_deref());
            !linked.is_empty() || has_known_detail(detail.as_deref(), error.as_deref())
        }
        TimelineRowKind::Reasoning { .. } | TimelineRowKind::Todo { .. } => true,
        _ => false,
    }
}

fn show_card_details(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    target: &BlockDetailsTarget,
    row_ids: &[u64],
    filter: WorkFilter,
) -> Option<DetailsEvent> {
    let agent_id = target.agent_id();
    let cwd = state.agents.get(agent_id).map(|a| a.snapshot.cwd.as_str());
    let agent_live = state
        .agents
        .get(agent_id)
        .is_some_and(|a| a.snapshot.is_running());
    let by_program = state.config.timeline_tasks.use_tool_icons();
    let code_size = state.config.code_font_size;
    let rows = state
        .timelines
        .get(agent_id)
        .map_or(&[][..], |tl| tl.rows.as_slice());
    let calls: Vec<&TimelineRow> = matching_rows(rows, row_ids)
        .into_iter()
        .filter(|row| matches!(row.kind, TimelineRowKind::ToolCall { .. }))
        .collect();

    let filtered: Vec<&TimelineRow> = calls
        .iter()
        .copied()
        .filter(|row| filter.matches(row))
        .collect();
    let mut title = plural(calls.len(), "tool call");
    if filtered.len() < calls.len() {
        title = format!("{} of {title}", filtered.len());
    }
    let header = DetailsHeader { icon: Some(Icon::Summary), title: &title, ..Default::default() };
    let mut event = details_header(ui, p, header, 0.0);

    // Kinds that would show nothing, or the same as all of them, are left out.
    let mut counts = [0usize; WorkFilter::ALL.len()];
    for row in &calls {
        for (idx, kind) in WorkFilter::ALL.into_iter().enumerate() {
            if kind.matches(row) {
                counts[idx] += 1;
            }
        }
    }
    let choices: Vec<_> = WorkFilter::ALL
        .into_iter()
        .enumerate()
        .filter(|&(idx, kind)| {
            kind == WorkFilter::All || kind == filter || (counts[idx] > 0 && counts[idx] < calls.len())
        })
        .map(|(_, kind)| (kind, kind.label()))
        .collect();
    if choices.len() > 1 {
        egui::Frame::new().inner_margin(Margin::symmetric(12, 6)).show(ui, |ui| {
            if let Some(filter) = segmented_control(ui, p, &choices, filter) {
                event = Some(DetailsEvent::Open(BlockDetailsTarget::WorkCard {
                    agent_id: agent_id.to_owned(),
                    row_ids: row_ids.to_vec(),
                    filter,
                }));
            }
        });
        hairline(ui, p);
    }

    if filtered.is_empty() {
        egui::Frame::new()
            .inner_margin(Margin::symmetric(12, 16))
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.label(muted(p, "No matching tool calls."));
                    if filter != WorkFilter::All && !calls.is_empty() {
                        ui.add_space(8.0);
                        if TextButton::new(ButtonKind::Secondary, "Show all").show(ui, p).clicked() {
                            event = Some(DetailsEvent::Open(BlockDetailsTarget::WorkCard {
                                agent_id: agent_id.to_owned(),
                                row_ids: row_ids.to_vec(),
                                filter: WorkFilter::All,
                            }));
                        }
                    }
                });
            });
        return event;
    }

    let id = ("timeline_tasks_details_card", row_ids.first().copied().unwrap_or(0));
    let row_h = ui_row(28.0).max((code_size + 10.0).ceil());
    let mono = FontId::monospace(code_size);
    let mono_col = ui.fonts_mut(|f| f.glyph_width(&mono, '0')).max(1.0);
    egui::Frame::new()
        .inner_margin(Margin::symmetric(0, 4))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(id)
                .auto_shrink([false, false])
                .show_rows(ui, row_h, filtered.len(), |ui, range| {
                    for row in &filtered[range] {
                        let TimelineRowKind::ToolCall {
                            name,
                            status,
                            summary,
                            detail,
                            error,
                            diff_stats,
                            ..
                        } = &row.kind
                        else {
                            continue;
                        };
                        let size = Vec2::new(ui.available_width(), row_h);
                        let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
                        crate::render_cache::record_widget(&resp);
                        let hot = resp.hovered() || resp.has_focus();
                        let row_rect = rect.shrink2(Vec2::new(4.0, 0.0));
                        paint_hover(ui, p, resp.id, row_rect, CONTROL_RADIUS, hot);
                        paint_focus_ring(ui, p, row_rect, &resp);
                        let p = &p.in_row_on(hot, ui.stack().bg_color().blend(hover_fill(p)));
                        let cy = rect.center().y;
                        let slot = Pos2::new(rect.left() + 20.0, cy);
                        let icon = tool_row_icon(name, detail.as_deref(), by_program);
                        let state_of_call = call_state_for_agent(status, error.as_deref(), agent_live);
                        paint_call_icon(ui, p, slot, icon, state_of_call, state.anim_time());
                        let mut right = rect.right() - 12.0;
                        right -= paint_diff_stats(ui, p, right, cy, *diff_stats);
                        let left = rect.left() + 36.0;
                        let font = ui_font(Weight::Medium, 13.0);
                        let color = if hot { p.foreground } else { p.foreground_muted };
                        let (raw_text, is_path) = tool_target(summary, detail.as_deref(), cwd);
                        fit::lacks(ui.painter(), |width| {
                            width(name, &font) + 10.0 + width(&raw_text, &mono) - (right - left)
                        });
                        let name_room = (right - left).max(0.0);
                        let name_galley = truncated_galley(ui.painter(), name, font, color, name_room);
                        let name_cut = name_galley.elided;
                        let name_w = name_galley.size().x;
                        let name_top = row_galley_top(ui.painter(), cy, &name_galley);
                        ui.painter().galley(Pos2::new(left, name_top), name_galley, color);
                        let after = left + name_w + 10.0;
                        let mut target_cut = false;
                        if right > after && !raw_text.is_empty() {
                            let shown_text = if is_path {
                                shorten_path(&raw_text, ((right - after) / mono_col).max(0.0) as usize)
                            } else {
                                raw_text.clone()
                            };
                            let target_room = right - after;
                            let galley = truncated_galley(
                                ui.painter(),
                                &shown_text,
                                mono.clone(),
                                p.foreground_extra_muted,
                                target_room,
                            );
                            target_cut = galley.elided || shown_text != raw_text;
                            let top = row_galley_top(ui.painter(), cy, &galley);
                            ui.painter().galley(
                                Pos2::new(after, top),
                                galley,
                                p.foreground_extra_muted,
                            );
                        } else if !raw_text.is_empty() {
                            target_cut = true;
                        }
                        let a11y = if raw_text.is_empty() {
                            name.clone()
                        } else {
                            format!("{name}: {raw_text}")
                        };
                        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &a11y));
                        let resp = if name_cut || target_cut {
                            tooltip(resp, p, &a11y, None)
                        } else {
                            resp
                        };
                        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            event = Some(DetailsEvent::Open(BlockDetailsTarget::Row {
                                agent_id: agent_id.to_owned(),
                                row_id: row.id,
                                from: Some(Box::new(target.clone())),
                            }));
                        }
                    }
                });
        });
    event
}

fn show_file_details(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    target: &BlockDetailsTarget,
    (path, row_ids, full): (&str, &[u64], bool),
    wrap: bool,
) -> Option<DetailsEvent> {
    let agent_id = target.agent_id();
    let cwd = state.agents.get(agent_id).map(|a| a.snapshot.cwd.as_str());
    let zoom = details_zoom(state);
    let code_size = (state.config.code_font_size * zoom).round();
    let prose_size = (state.config.content_font_size * zoom).round();
    let shown = home_relative(Path::new(relative_path(path, cwd)));
    let (dir, name) = shown.rsplit_once('/').unwrap_or(("", &shown));
    let header = DetailsHeader { title: name, note: dir, ..Default::default() };
    let mut event = details_header(ui, p, header, 0.0);

    let rows = state
        .timelines
        .get(agent_id)
        .map_or(&[][..], |tl| tl.rows.as_slice());
    let edits = matching_rows(rows, row_ids);
    let file_stats = edits.iter().fold((0, 0), |acc, row| match &row.kind {
        TimelineRowKind::ToolCall { diff_stats, .. } => {
            (acc.0 + diff_stats.0, acc.1 + diff_stats.1)
        }
        _ => acc,
    });

    let mut picked = None;
    let tools = details_tools(
        ui,
        p,
        Some(zoom),
        (!full).then_some(wrap),
        true,
        |ui| {
            picked = segmented_control(ui, p, &[(false, "Changes"), (true, "Whole file")], full);
            if file_stats != (0, 0) {
                let font = ui_font(Weight::Medium, 11.5);
                let add_color = p.status_text(p.diff_add_text, p.surface1);
                let del_color = p.status_text(p.diff_del_text, p.surface1);
                let mut parts = Vec::with_capacity(2);
                for (count, prefix, color) in [
                    (file_stats.0, "+", add_color),
                    (file_stats.1, "−", del_color),
                ] {
                    if count == 0 {
                        continue;
                    }
                    let text = format!("{prefix}{count}");
                    let galley = cached_no_wrap_galley(ui.painter(), &text, font.clone(), color);
                    parts.push((galley, color));
                }
                let gap = 6.0;
                let total_w: f32 = parts.iter().map(|(g, _)| g.size().x).sum::<f32>()
                    + gap * parts.len().saturating_sub(1) as f32;
                if total_w > 0.0 && ui.available_width() >= total_w + 10.0 {
                    ui.add_space(10.0);
                    let (rect, _) = ui.allocate_exact_size(
                        Vec2::new(total_w, ui_row(CONTROL_HEIGHT)),
                        Sense::hover(),
                    );
                    let cy = rect.center().y;
                    let mut x = rect.left();
                    for (galley, color) in parts {
                        let w = galley.size().x;
                        let top = row_galley_top(ui.painter(), cy, &galley);
                        ui.painter().galley(Pos2::new(x, top), galley, color);
                        x += w + gap;
                    }
                }
            }
        },
        |ui| {
            copy_button(ui, p, "Copy path", path);
            None
        },
    );
    event = event.or(tools);
    if let Some(show_full_file) = picked {
        event = Some(DetailsEvent::Open(BlockDetailsTarget::EditedFile {
            agent_id: agent_id.to_owned(),
            path: path.to_owned(),
            row_ids: row_ids.to_vec(),
            show_full_file,
        }));
    }

    if full {
        let full_path = Path::new(cwd.unwrap_or_default()).join(path);
        match read_file(ui, &full_path) {
            Ok(content) => {
                let id = egui::Id::unique("timeline_tasks_details_file");
                show_source(ui, p, id, &full_path.to_string_lossy(), &content, code_size);
            }
            Err(message) => {
                egui::Frame::new()
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| notice(ui, p, Icon::TriangleAlert, Tone::Warning, &message));
            }
        }
        return event;
    }
    if edits.is_empty() {
        egui::Frame::new()
            .inner_margin(Margin::same(12))
            .show(ui, |ui| notice(ui, p, Icon::Info, Tone::Neutral, "No recorded edits for this file."));
        return event;
    }
    details_body(ui, ("timeline_tasks_details_edits", path), wrap, |ui| {
        let style = DetailStyle { images: None, p, cwd, font_size: prose_size, code_font_size: code_size, wrap, raw: false };
        for (i, row) in edits.into_iter().enumerate() {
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
    event
}

fn has_diff(detail: &ToolCallDetail) -> bool {
    detail.unified_diff.is_some() || detail.old_string.is_some() || detail.new_string.is_some()
}

fn details_body(ui: &mut Ui, id: impl std::hash::Hash + std::fmt::Debug, wrap: bool, content: impl FnOnce(&mut Ui)) {
    let area = egui::ScrollArea::new([!wrap, true]).id_salt(id).auto_shrink([false, false]);
    show_with_end_fades(ui, area, |ui, _| content(ui));
}

/// Returns where a step or the close button leads.
fn details_header(
    ui: &mut Ui,
    p: &Palette,
    header: DetailsHeader<'_>,
    anim_time: f64,
) -> Option<DetailsEvent> {
    let mut event = None;
    let size = Vec2::new(ui.available_width(), ui_row(40.0));
    let (bar, _) = ui.allocate_exact_size(size, Sense::hover());
    let cy = bar.center().y;
    let mut buttons = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(bar.shrink2(Vec2::new(8.0, 0.0)))
            .layout(Layout::right_to_left(Align::Center)),
    );
    buttons.spacing_mut().item_spacing.x = 2.0;
    let close = IconButton::new(Icon::X, "Close").shortcut("Esc").small();
    if close.show(&mut buttons, p).clicked() {
        event = Some(DetailsEvent::Close);
    }
    if let Some((at, count, before, after)) = header.step {
        let nav_free = header.nav_free
            && buttons.memory(|m| m.focused().is_none())
            && !buttons.ctx().egui_wants_keyboard_input()
            && !egui::Popup::is_any_open(buttons.ctx());
        for (icon, tip, keys, key, to) in [
            (Icon::ChevronRight, "Next", "Right", Key::ArrowRight, after),
            (Icon::ChevronLeft, "Previous", "Left", Key::ArrowLeft, before),
        ] {
            let usable = to.is_some();
            let button = IconButton::new(icon, tip).shortcut(keys).small();
            let clicked = buttons.add_enabled_ui(usable, |ui| button.show(ui, p).clicked()).inner;
            let pressed =
                usable && nav_free && buttons.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            if (clicked || pressed)
                && let Some(target) = to
            {
                event = Some(DetailsEvent::Open(target));
            }
        }
        buttons.add_space(4.0);
        let text = format!("{at} of {count}");
        let step_color = p.status_text(p.foreground_extra_muted, p.surface1);
        buttons.label(ui_text(text, 12.0, step_color));
    }
    let right = buttons.min_rect().left() - 10.0;

    let mut left = bar.left() + 12.0;
    if let Some(back) = header.back {
        let button = IconButton::new(Icon::ArrowLeft, "Back to tool calls").small();
        let id = ui.scope_id().with("details_back");
        if button.show_at(ui, p, Pos2::new(left + 8.0, cy), id).clicked() {
            event = Some(DetailsEvent::Open(back.clone()));
        }
        left += 26.0;
    }
    let icon_at = Pos2::new(left + 8.0, cy);
    match header.icon {
        Some(icon) => paint_call_icon(ui, p, icon_at, icon, header.call, anim_time),
        None => paint_file_icon(ui, FileIcon::for_name(header.title), icon_at, 16.0),
    }
    left += 24.0;
    let title_start = left;
    let title_font = ui_font(Weight::Medium, 13.0);
    let note_font = ui_font(Weight::Regular, 12.0);
    fit::lacks(ui.painter(), |width| {
        let extra = if header.note.is_empty() {
            0.0
        } else {
            8.0 + width(header.note, &note_font)
        };
        width(header.title, &title_font) + extra - (right - left)
    });
    let title_room = (right - left).max(0.0);
    let mut header_cut = false;
    if title_room > 8.0 && !header.title.is_empty() {
        let galley = truncated_galley(ui.painter(), header.title, title_font, p.foreground, title_room);
        header_cut |= galley.elided;
        let top = row_galley_top(ui.painter(), cy, &galley);
        let w = galley.size().x;
        ui.painter().galley(Pos2::new(left, top), galley, p.foreground);
        left += w + 8.0;
    } else if !header.title.is_empty() {
        header_cut = true;
    }
    if !header.note.is_empty() {
        let note_room = (right - left).max(0.0);
        if note_room > 8.0 {
            let color = p.status_text(p.foreground_extra_muted, p.surface1);
            let galley = truncated_galley(ui.painter(), header.note, note_font, color, note_room);
            header_cut |= galley.elided;
            let top = row_galley_top(ui.painter(), cy, &galley);
            ui.painter().galley(Pos2::new(left, top), galley, color);
        } else {
            header_cut = true;
        }
    }
    if header_cut && right > title_start {
        let tip_rect = Rect::from_x_y_ranges(title_start..=right, bar.y_range());
        let tip_resp = ui.interact(tip_rect, ui.scope_id().with("details_header_tip"), Sense::hover());
        let full = if header.note.is_empty() {
            header.title.to_owned()
        } else if header.icon.is_none() {
            if header.note.ends_with('/') {
                format!("{}{}", header.note, header.title)
            } else {
                format!("{}/{}", header.note, header.title)
            }
        } else {
            format!("{} · {}", header.title, header.note)
        };
        tooltip(tip_resp, p, &full, None);
    }
    hairline(ui, p);
    event
}

/// The bar below the header: `left` at the left edge, and at the right the text size, line wrapping
/// where it applies, and `right`. Stacks cleanly into two rows when the panel is narrow.
fn details_tools(
    ui: &mut Ui,
    p: &Palette,
    zoom: Option<f32>,
    wrap: Option<bool>,
    has_left: bool,
    left: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui) -> Option<DetailsEvent>,
) -> Option<DetailsEvent> {
    let avail_w = ui.available_width();
    let stacked = has_left && zoom.is_some() && avail_w < ui_row(350.0);
    let row_h = ui_row(40.0);
    let sub_h = ui_row(34.0);
    let total_h = if stacked { sub_h * 2.0 + 4.0 } else { row_h };
    let (bar, _) = ui.allocate_exact_size(Vec2::new(avail_w, total_h), Sense::hover());
    let bar = bar.shrink2(Vec2::new(8.0, 0.0));
    let right_rect = if stacked {
        Rect::from_min_max(
            Pos2::new(bar.left(), bar.top() + 2.0 + sub_h),
            Pos2::new(bar.right(), bar.bottom() - 2.0),
        )
    } else {
        bar
    };

    let builder = egui::UiBuilder::new()
        .max_rect(right_rect)
        .layout(Layout::right_to_left(Align::Center));
    let mut ui_right = ui.new_child(builder);
    ui_right.spacing_mut().item_spacing.x = 2.0;
    let mut event = right(&mut ui_right);
    if let Some(wrap) = wrap {
        let tip = if wrap { "Keep lines whole" } else { "Wrap lines" };
        let button = IconButton::new(Icon::TextWrap, tip).shortcut("W").small().active(wrap);
        if button.show(&mut ui_right, p).clicked() {
            remember(DETAILS_WRAP_KEY, !wrap);
        }
    }
    if let Some(zoom) = zoom {
        ui_right.add_space(6.0);
        let can_zoom_in = zoom < 1.895;
        let larger = IconButton::new(Icon::Plus, "Larger text").shortcut("+").small();
        if ui_right
            .add_enabled_ui(can_zoom_in, |ui| larger.show(ui, p).clicked())
            .inner
        {
            event = Some(DetailsEvent::Zoom(10));
        }
        let percent = format!("{:.0}%", zoom * 100.0);
        let size = Vec2::new(ui_row(40.0), ui_row(24.0));
        let (rect, resp) = ui_right.allocate_exact_size(size, Sense::click());
        crate::render_cache::record_widget(&resp);
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        let hot = resp.hovered() || resp.has_focus();
        paint_hover(ui, p, resp.id, rect, CONTROL_RADIUS, hot);
        paint_focus_ring(ui, p, rect, &resp);
        let row_p = p.in_row_on(hot, p.surface1.blend(hover_fill(p)));
        let color = if hot { row_p.foreground } else { row_p.foreground_muted };
        let font = ui_font(Weight::Regular, 12.0);
        let accessible = format!("Reset text size, {percent}");
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &accessible)
        });
        paint_cached_text(ui.painter(), rect.center(), Align2::CENTER_CENTER, percent, font, color);
        if tooltip(resp, p, "Reset text size", Some("0")).clicked() {
            event = Some(DetailsEvent::ResetZoom);
        }
        let can_zoom_out = zoom > 0.605;
        let smaller = IconButton::new(Icon::Minus, "Smaller text").shortcut("-").small();
        if ui_right
            .add_enabled_ui(can_zoom_out, |ui| smaller.show(ui, p).clicked())
            .inner
        {
            event = Some(DetailsEvent::Zoom(-10));
        }
    }

    if has_left {
        let left_rect = if stacked {
            Rect::from_min_max(
                Pos2::new(bar.left() + 4.0, bar.top() + 2.0),
                Pos2::new((bar.right() - 4.0).max(bar.left() + 4.0), bar.top() + 2.0 + sub_h),
            )
        } else {
            let left_min = bar.left() + 4.0;
            let left_max = (ui_right.min_rect().left() - 8.0).max(left_min);
            bar.with_min_x(left_min).with_max_x(left_max)
        };
        let builder = egui::UiBuilder::new()
            .max_rect(left_rect)
            .layout(Layout::left_to_right(Align::Center));
        let mut ui_left = ui.new_child(builder);
        ui_left.shrink_clip_rect(left_rect);
        left(&mut ui_left);
    }

    hairline(ui, p);
    event
}

/// What copying or quoting a tool call takes: its result, or else what it worked on.
pub fn tool_copy_text<'a>(detail: Option<&'a ToolCallDetail>, error: Option<&'a str>) -> &'a str {
    let texts = detail.map(|d| {
        [
            &d.unified_diff,
            &d.output,
            &d.content,
            &d.result,
            &d.text,
            &d.command,
            &d.file_path,
            &d.path,
            &d.description,
        ]
    });
    let text = texts.into_iter().flatten().flatten().find(|text| !text.trim().is_empty());
    text.map_or(error.unwrap_or_default(), String::as_str)
}

/// File contents cached until file metadata (mtime or length) changes.
fn read_file(ui: &Ui, path: &Path) -> Result<Arc<str>, String> {
    type Stamp = Option<(Option<std::time::SystemTime>, u64)>;
    type Read = (std::path::PathBuf, Stamp, Result<Arc<str>, String>);
    let stamp: Stamp = std::fs::metadata(path)
        .ok()
        .map(|m| (m.modified().ok(), m.len()));
    let id = egui::Id::unique("timeline_tasks_details_file_text");
    let kept = ui.data(|d| d.get_temp::<Read>(id));
    if let Some((_, _, text)) = kept.filter(|(at, when, _)| at == path && *when == stamp) {
        return text;
    }
    let text = read_text_preview(path).map(Arc::from);
    let read: Read = (path.to_path_buf(), stamp, text.clone());
    ui.data_mut(|d| d.insert_temp(id, read));
    text
}

fn read_text_preview(path: &Path) -> Result<String, String> {
    const MAX_BYTES: u64 = 1024 * 1024;
    let failed = |e: std::io::Error| format!("The file could not be read: {}.", error_text(&e));
    let meta = std::fs::metadata(path).map_err(failed)?;
    if !meta.is_file() {
        return Err("This is not a regular file.".to_owned());
    }
    if meta.len() > MAX_BYTES {
        return Err("The file is larger than 1 MB.".to_owned());
    }
    let bytes = std::fs::read(path).map_err(failed)?;
    String::from_utf8(bytes)
        .ok()
        .filter(|text| !text.contains('\0'))
        .ok_or_else(|| "The file is not text.".to_owned())
}

/// Puts a quoted excerpt in the message box and focuses it.
pub fn insert_quote_into_composer(state: &mut AppState, text: &str) {
    if text.trim().is_empty() {
        return;
    }
    if !state.composer_text.is_empty() && !state.composer_text.ends_with('\n') {
        state.composer_text.push_str("\n\n");
    } else if !state.composer_text.is_empty() {
        state.composer_text.push('\n');
    }
    state.history_cursor = None;
    state.history_saved_draft.clear();
    for line in text.trim_matches(['\r', '\n']).lines() {
        state.composer_text.push_str("> ");
        state.composer_text.push_str(line);
        state.composer_text.push('\n');
    }
    state.composer_text.push('\n');
    state.focus_composer = true;
    state.cursor_to_end = true;
}

// ---------------------------------------------------------------------------
// 3. Kanban Tasks Board (with details sidebar + keyboard nav)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KanbanLane {
    Waiting,
    Running,
    Review,
    Done,
    Archived,
}

impl KanbanLane {
    const ACTIVE: [Self; 4] = [Self::Waiting, Self::Running, Self::Review, Self::Done];
    const ALL: [Self; 5] = [
        Self::Waiting,
        Self::Running,
        Self::Review,
        Self::Done,
        Self::Archived,
    ];

    const fn key(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Running => "running",
            Self::Review => "review",
            Self::Done => "done",
            Self::Archived => "archived",
        }
    }

    fn fold_key(self) -> String {
        format!("timeline_tasks/lane/fold/{}", self.key())
    }

    const fn title(self) -> &'static str {
        match self {
            Self::Waiting => "Waiting",
            Self::Running => "Running",
            Self::Review => "To review",
            Self::Done => "Done",
            Self::Archived => "Archived",
        }
    }

    const fn empty_text(self) -> &'static str {
        match self {
            Self::Waiting => "Nothing waits for you",
            Self::Running => "Nothing runs",
            Self::Review => "Nothing to review",
            Self::Done => "Nothing done yet",
            Self::Archived => "Nothing archived",
        }
    }

    const fn accent(self, p: &Palette) -> Color32 {
        match self {
            Self::Waiting => p.dot_warning,
            Self::Running => p.dot_running,
            Self::Review => p.dot_success,
            Self::Done => p.dot_idle,
            Self::Archived => p.foreground_extra_muted,
        }
    }

    const fn from_status(status: AgentStatus) -> Self {
        match status {
            AgentStatus::NeedsInput => Self::Waiting,
            AgentStatus::Running => Self::Running,
            AgentStatus::Failed | AgentStatus::RateLimited | AgentStatus::Unread => Self::Review,
            AgentStatus::Idle => Self::Done,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum BoardSort {
    #[default]
    Updated,
    Created,
    Title,
    Project,
}

impl BoardSort {
    const ALL: [Self; 4] = [Self::Updated, Self::Created, Self::Title, Self::Project];

    const fn label(self) -> &'static str {
        match self {
            Self::Updated => "Updated",
            Self::Created => "Created",
            Self::Title => "Title",
            Self::Project => "Project",
        }
    }
}

enum KanbanAction {
    Select(String),
    OpenAgent(String),
    StopAgent(String),
    MarkRead(String),
    ArchiveAgent(String),
    RespondPermission {
        agent_id: String,
        request_id: String,
        answer: PermissionAnswer,
    },
    OpenTerminals(String),
}

/// What a click on a card or in the details of a task asks for.
enum TaskEvent {
    Act(KanbanAction),
    Close,
}

const MAX_CARD_HEIGHTS: usize = 2048;

#[derive(Default)]
struct KanbanCache {
    fingerprint: u64,
    /// UI font size, display scale, font atlas generation, and theme flags that affect card layout.
    layout_key: (u32, u32, u32, bool, bool, bool, bool, bool, bool),
    lanes: std::sync::Arc<[Vec<String>; 5]>,
    /// Live agent revision and subtotal in lane order. Replaced with the lanes.
    active_cost: Option<(u64, f64)>,
    #[cfg(test)]
    cost_lookups: usize,
    #[cfg(test)]
    hits: u64,
    #[cfg(test)]
    misses: u64,
    all_providers: std::sync::Arc<BTreeMap<String, String>>,
    /// Cached `(width_key, shape_key, height)` per card id so width or geometry-affecting content
    /// changes never reuse stale heights.
    card_heights: std::collections::HashMap<String, (u32, u64, f32), crate::ui::widgets::FxBuildHasher>,
    /// Quantized card width per lane for `lane_heights`/`lane_tops` invalidation on resize.
    lane_card_widths: [u32; 5],
    /// Parallel height array per lane (`0.0` = unmeasured) to avoid per-card HashMap lookups.
    lane_heights: [std::sync::Arc<Vec<f32>>; 5],
    /// Cumulative prefix sums (`len == lane_heights[l].len() + 1`) when all card heights in the
    /// lane are known (> 0), enabling O(log N) viewport culling.
    lane_tops: [std::sync::Arc<Vec<f32>>; 5],
}

/// Content signature covering every field that can change a task card's height.
fn card_shape_key(state: &AppState, id: &str, lane: KanbanLane) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = crate::ui::widgets::FxHasher::default();
    (lane as u8).hash(&mut h);
    let Some(entry) = state.graph.entry(&state.agents, id) else {
        return h.finish();
    };
    let snap = &entry.snapshot;
    snap.display_title().hash(&mut h);
    snap.last_usage
        .as_ref()
        .and_then(context_window_ratio)
        .is_some()
        .hash(&mut h);
    let archived = lane == KanbanLane::Archived || !state.agents.contains_key(id);
    if !archived {
        let status = state.agent_status(id);
        let request = (lane == KanbanLane::Waiting)
            .then(|| snap.pending_permissions.as_deref().and_then(<[_]>::first))
            .flatten();
        if let Some(req) = request {
            true.hash(&mut h);
            req.id.hash(&mut h);
            req.kind.hash(&mut h);
            req.title.hash(&mut h);
            req.actions.as_ref().map(|a| a.len()).hash(&mut h);
            if !matches!(req.kind.as_str(), "question" | "plan") {
                subject(req).hash(&mut h);
            }
        } else {
            false.hash(&mut h);
            if matches!(status, AgentStatus::Failed | AgentStatus::RateLimited) {
                snap.last_error.hash(&mut h);
            }
        }
    }
    h.finish()
}

impl KanbanCache {
    fn bound_card_heights(&mut self) {
        if self.card_heights.len() <= MAX_CARD_HEIGHTS {
            return;
        }
        let active: std::collections::HashSet<&str, crate::ui::widgets::FxBuildHasher> =
            self.lanes.iter().flatten().map(String::as_str).collect();
        self.card_heights.retain(|id, _| active.contains(id.as_str()));
        if self.card_heights.len() > MAX_CARD_HEIGHTS {
            self.card_heights.clear();
        }
    }

    fn reset_all_heights(&mut self) {
        self.card_heights.clear();
        self.lane_card_widths = [0; 5];
        for lane_idx in 0..5 {
            self.lane_heights[lane_idx] =
                std::sync::Arc::new(vec![0.0; self.lanes[lane_idx].len()]);
            self.lane_tops[lane_idx] = std::sync::Arc::new(Vec::new());
        }
    }

    fn total_cost(&mut self, state: &AppState) -> f64 {
        let revision = state.agents.revision();
        let (active, archived) = self.lanes.split_at(KanbanLane::Archived as usize);
        let cost = |entry: &AgentEntry| {
            entry.snapshot.last_usage.as_ref()?.total_cost_usd.filter(|&c| c > 0.0)
        };
        let subtotal = if let Some((rev, subtotal)) = self.active_cost && rev == revision {
            subtotal
        } else {
            let mut live_only = true;
            let subtotal = active
                .iter()
                .flatten()
                .filter_map(|id| {
                    #[cfg(test)]
                    { self.cost_lookups += 1; }
                    let entry = state.agents.get(id).or_else(|| {
                        live_only = false;
                        state.graph.archived.get(id)
                    })?;
                    cost(entry)
                })
                .sum();
            self.active_cost = live_only.then_some((revision, subtotal));
            subtotal
        };
        // The archive is untracked. Continue the same floating-point sum in display order.
        archived
            .iter()
            .flatten()
            .filter_map(|id| cost(state.graph.entry(&state.agents, id)?))
            .fold(subtotal, |sum, c| sum + c)
    }
}

/// How many cards out of view a frame measures in each lane. The rest count as high as the average
/// until their turn comes: to lay out all of them at once takes longer than a frame.
const UNSEEN_CARDS: usize = 2;

fn build_lane_tops(heights: &[f32]) -> Vec<f32> {
    if heights.is_empty() || heights.iter().any(|&h| h <= 0.0) {
        return Vec::new();
    }
    let mut tops = Vec::with_capacity(heights.len() + 1);
    let mut y = 0.0_f32;
    tops.push(y);
    for &h in heights {
        y += h + CARD_GAP;
        tops.push(y);
    }
    tops
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TaskCounts {
    waiting: usize,
    running: usize,
    review: usize,
    done: usize,
    archived: usize,
}

impl TaskCounts {
    const fn total(self) -> usize {
        self.waiting + self.running + self.review + self.done + self.archived
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TaskCountsKey {
    agents_version: u64,
    agents_revision: u64,
    agents_len: usize,
    provider_subagents_version: u64,
    graph_revision: u64,
    archived_len: usize,
    lists_subagents: bool,
    show_subagents: bool,
}

#[derive(Default)]
struct TaskCountsCache {
    key: Option<TaskCountsKey>,
    counts: TaskCounts,
    hits: u64,
    misses: u64,
}

thread_local! {
    static KANBAN_CACHE: std::cell::RefCell<KanbanCache> =
        std::cell::RefCell::new(KanbanCache::default());
    static TASK_COUNTS_CACHE: std::cell::RefCell<TaskCountsCache> =
        std::cell::RefCell::new(TaskCountsCache::default());
    static PENDING_JUMP_LANE: std::cell::Cell<Option<KanbanLane>> =
        const { std::cell::Cell::new(None) };
}

fn compute_task_counts(state: &AppState, show_subagents: bool) -> TaskCounts {
    let mut counts = TaskCounts::default();
    for (id, entry) in &state.agents {
        let snap = &entry.snapshot;
        if snap.archived_at.is_some() {
            continue;
        }
        if !show_subagents && crate::subagents::parent_id(snap).is_some() {
            continue;
        }
        match KanbanLane::from_status(state.agent_status(id)) {
            KanbanLane::Waiting => counts.waiting += 1,
            KanbanLane::Running => counts.running += 1,
            KanbanLane::Review => counts.review += 1,
            KanbanLane::Done => counts.done += 1,
            KanbanLane::Archived => counts.archived += 1,
        }
    }
    for (id, entry) in &state.graph.archived {
        if state.agents.contains_key(id) {
            continue;
        }
        if !show_subagents && crate::subagents::parent_id(&entry.snapshot).is_some() {
            continue;
        }
        counts.archived += 1;
    }
    counts
}

fn cached_task_counts(state: &AppState, show_subagents: bool) -> TaskCounts {
    let key = TaskCountsKey {
        agents_version: state.agents_version,
        agents_revision: state.agents.revision(),
        agents_len: state.agents.len(),
        provider_subagents_version: state.provider_subagents_version,
        graph_revision: state.graph.revision(),
        archived_len: state.graph.archived.len(),
        lists_subagents: state.lists_subagents(),
        show_subagents,
    };
    TASK_COUNTS_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.key == Some(key) {
            cache.hits += 1;
            return cache.counts;
        }
        cache.misses += 1;
        let counts = compute_task_counts(state, show_subagents);
        cache.key = Some(key);
        cache.counts = counts;
        counts
    })
}

/// Opens the Tasks board focused on `lane`, unfolding it and enabling the Archived lane if needed.
pub(crate) fn open_board_lane(state: &mut AppState, lane: KanbanLane) {
    remember(&lane.fold_key(), false);
    if lane == KanbanLane::Archived {
        remember_flag("timeline_tasks/board/archived", true);
    }
    PENDING_JUMP_LANE.with(|cell| cell.set(Some(lane)));
    state.open_view(crate::state::ActiveView::Tasks);
}

#[allow(clippy::too_many_arguments)]
fn kanban_fingerprint(
    state: &AppState,
    query: &str,
    provider_filter: &str,
    show_subagents: bool,
    show_archived: bool,
    sort: BoardSort,
) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut mix = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x100000001b3);
    };
    mix(state.agents_version);
    mix(state.agents.revision());
    mix(state.workspaces_version);
    mix(state.agents.len() as u64);
    mix(state.workspaces.len() as u64);
    mix(state.provider_subagents_version);
    mix(state.providers.len() as u64);
    for entry in &state.providers {
        for b in entry.provider.as_bytes() {
            mix(u64::from(*b));
        }
        mix(0xfe);
        if let Some(label) = entry.label.as_deref() {
            for b in label.as_bytes() {
                mix(u64::from(*b));
            }
        }
        mix(0xfd);
    }
    mix(state.graph.revision());
    mix(state.graph.archived.len() as u64);
    mix(u64::from(state.lists_subagents()));
    mix(u64::from(show_subagents));
    mix(u64::from(show_archived));
    mix(sort as u64);
    for b in query.as_bytes() {
        mix(u64::from(*b));
    }
    mix(0xff);
    for b in provider_filter.as_bytes() {
        mix(u64::from(*b));
    }
    h
}

const SELECTED_KEY: &str = "timeline_tasks/board/selected";

/// Clears the selection of the board. Returns whether there was one.
pub fn deselect_task() -> bool {
    let selected = recall::<Option<String>>(SELECTED_KEY).flatten().is_some();
    if selected {
        remember(SELECTED_KEY, None::<String>);
    }
    selected
}

/// Multi-lane Kanban Tasks board.
pub fn show_kanban_tasks_board(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    let orig_filter = recall::<String>("timeline_tasks/board/filter").unwrap_or_default();
    let orig_provider = recall::<String>("timeline_tasks/board/provider").unwrap_or_default();
    let orig_subagents = recall::<bool>("timeline_tasks/board/subagents").unwrap_or(false);
    let orig_archived = recall::<bool>("timeline_tasks/board/archived").unwrap_or(false);
    let orig_sort = recall::<BoardSort>("timeline_tasks/board/sort").unwrap_or_default();
    let orig_show_details = recall::<bool>("timeline_tasks/board/show_details").unwrap_or(true);
    let orig_selected = recall::<Option<String>>(SELECTED_KEY).unwrap_or(None);
    let mut filter = orig_filter.clone();
    let mut provider_filter = orig_provider.clone();
    let mut show_subagents = orig_subagents;
    let mut show_archived = orig_archived;
    let mut sort = orig_sort;
    let mut show_details = orig_show_details;
    let mut selected_id = orig_selected.clone();
    let mut focus_search = false;
    let mut scroll_to_card = false;
    let mut scroll_to_lane = PENDING_JUMP_LANE.with(|cell| cell.take());
    if scroll_to_lane == Some(KanbanLane::Archived) {
        show_archived = true;
    }
    let archived_ready = if show_archived {
        state.ensure_archived_agents_listed(ui.ctx())
    } else {
        true
    };
    let mut action: Option<KanbanAction> = None;

    let query = filter.trim().to_ascii_lowercase();
    let fp = kanban_fingerprint(
        state,
        &query,
        &provider_filter,
        show_subagents,
        show_archived,
        sort,
    );

    let (ppp_bits, atlas_gen) = frame_render_metrics(ui.ctx());
    let layout_key = (
        state.config.ui_font_size.to_bits(),
        ppp_bits,
        atlas_gen,
        p.win2k,
        p.winxp,
        p.macos9,
        p.nextstep,
        p.high_contrast,
        p.eink,
    );
    let (lanes, all_providers, total_cost) = KANBAN_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.layout_key != layout_key {
            cache.layout_key = layout_key;
            cache.reset_all_heights();
        }
        if cache.fingerprint != fp {
            #[cfg(test)]
            {
                cache.misses += 1;
            }
            let mut lanes: [Vec<String>; 5] = Default::default();
            let mut all_providers: BTreeMap<String, String> = BTreeMap::new();
            let matches_query = |entry: &AgentEntry, prov_label: &str| {
                if query.is_empty() {
                    return true;
                }
                let ws_title = entry
                    .snapshot
                    .workspace_id
                    .as_deref()
                    .and_then(|wid| state.workspaces.get(wid))
                    .map(|w| w.title_across_projects().to_ascii_lowercase())
                    .unwrap_or_default();
                entry.title_lower.contains(&query)
                    || entry.project_label.to_ascii_lowercase().contains(&query)
                    || prov_label.to_ascii_lowercase().contains(&query)
                    || ws_title.contains(&query)
            };
            for (id, entry) in &state.agents {
                let snap = &entry.snapshot;
                if snap.archived_at.is_some() {
                    continue;
                }
                let is_sub = crate::subagents::parent_id(snap).is_some();
                if is_sub && !show_subagents {
                    continue;
                }
                let prov_label = provider_name(&state.providers, &snap.provider);
                all_providers.insert(snap.provider.clone(), prov_label.clone());
                if !provider_filter.is_empty() && snap.provider != provider_filter {
                    continue;
                }
                if !matches_query(entry, &prov_label) {
                    continue;
                }
                let lane = KanbanLane::from_status(state.agent_status(id));
                lanes[lane as usize].push(id.clone());
            }
            if show_archived {
                for (id, entry) in &state.graph.archived {
                    if state.agents.contains_key(id) {
                        continue;
                    }
                    let snap = &entry.snapshot;
                    let is_sub = crate::subagents::parent_id(snap).is_some();
                    if is_sub && !show_subagents {
                        continue;
                    }
                    let prov_label = provider_name(&state.providers, &snap.provider);
                    all_providers.insert(snap.provider.clone(), prov_label.clone());
                    if !provider_filter.is_empty() && snap.provider != provider_filter {
                        continue;
                    }
                    if !matches_query(entry, &prov_label) {
                        continue;
                    }
                    lanes[KanbanLane::Archived as usize].push(id.clone());
                }
            }

            for lane_ids in &mut lanes {
                lane_ids.sort_by(|a, b| {
                    let Some(ea) = state.graph.entry(&state.agents, a) else {
                        return std::cmp::Ordering::Equal;
                    };
                    let Some(eb) = state.graph.entry(&state.agents, b) else {
                        return std::cmp::Ordering::Equal;
                    };
                    match sort {
                        BoardSort::Updated => eb.updated_secs.cmp(&ea.updated_secs),
                        BoardSort::Created => eb.snapshot.created_at.cmp(&ea.snapshot.created_at),
                        BoardSort::Title => ea.title_lower.cmp(&eb.title_lower),
                        BoardSort::Project => ea
                            .project_label
                            .to_ascii_lowercase()
                            .cmp(&eb.project_label.to_ascii_lowercase())
                            .then_with(|| eb.updated_secs.cmp(&ea.updated_secs)),
                    }
                });
            }
            let lane_heights: [std::sync::Arc<Vec<f32>>; 5] = std::array::from_fn(|lane_idx| {
                let lane = KanbanLane::ALL[lane_idx];
                let expected_w = cache.lane_card_widths[lane_idx];
                std::sync::Arc::new(
                    lanes[lane_idx]
                        .iter()
                        .map(|id| {
                            let shape = card_shape_key(state, id, lane);
                            cache
                                .card_heights
                                .get(id)
                                .filter(|&&(w, s, _)| (expected_w == 0 || w == expected_w) && s == shape)
                                .map_or(0.0, |&(_, _, h)| h)
                        })
                        .collect(),
                )
            });
            let lane_tops: [std::sync::Arc<Vec<f32>>; 5] = std::array::from_fn(|lane_idx| {
                std::sync::Arc::new(build_lane_tops(&lane_heights[lane_idx]))
            });
            cache.fingerprint = fp;
            cache.lanes = std::sync::Arc::new(lanes);
            cache.active_cost = None;
            cache.all_providers = std::sync::Arc::new(all_providers);
            cache.lane_heights = lane_heights;
            cache.lane_tops = lane_tops;
            cache.bound_card_heights();
        } else {
            #[cfg(test)]
            {
                cache.hits += 1;
            }
        }
        (
            std::sync::Arc::clone(&cache.lanes),
            std::sync::Arc::clone(&cache.all_providers),
            cache.total_cost(state),
        )
    });
    let visible_lanes: &[KanbanLane] = if show_archived {
        &KanbanLane::ALL
    } else {
        &KanbanLane::ACTIVE
    };
    if let Some(jump_lane) = scroll_to_lane {
        remember(&jump_lane.fold_key(), false);
        if let Some(first_id) = lanes[jump_lane as usize].first() {
            selected_id = Some(first_id.clone());
            scroll_to_card = true;
        }
    }
    let now_secs = state.frame_now_secs;
    selected_id = selected_id.filter(|id| {
        visible_lanes
            .iter()
            .any(|&lane| lanes[lane as usize].iter().any(|other| other == id))
    });

    let stop_confirm_id = egui::Id::unique("timeline_tasks_stop_confirm");
    let mut pending_stop: Option<String> = ui
        .data(|d| d.get_temp::<Option<String>>(stop_confirm_id))
        .flatten()
        .filter(|id| state.agents.get(id).is_some_and(|a| a.snapshot.is_running()));

    let keys_free = !ui.ctx().egui_wants_keyboard_input()
        && !egui::Popup::is_any_open(ui.ctx())
        && pending_stop.is_none()
        && state.loss_question.is_none()
        && !state.command_center.open;
    if keys_free {
        focus_search = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Slash));
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space)) {
            if selected_id.is_some() {
                show_details = !show_details;
            } else if let Some((lane, first_id)) = visible_lanes
                .iter()
                .find_map(|&lane| lanes[lane as usize].first().cloned().map(|id| (lane, id)))
            {
                remember(&lane.fold_key(), false);
                show_details = true;
                selected_id = Some(first_id);
                scroll_to_card = true;
            } else {
                show_details = !show_details;
            }
        }
        if let Some((lane, id)) = board_step(ui, &lanes, visible_lanes, selected_id.as_deref()) {
            remember(&lane.fold_key(), false);
            selected_id = Some(id);
            scroll_to_card = true;
        }
        if selected_id.is_some()
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            selected_id = None;
        }
        if let Some(id) = &selected_id
            && let Some(entry) = state.agents.get(id)
        {
            let status = state.agent_status(id);
            let can_mark_read = matches!(
                status,
                AgentStatus::Unread | AgentStatus::Failed | AgentStatus::RateLimited
            );
            let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            action = if pressed(Key::Enter) {
                Some(KanbanAction::OpenAgent(id.clone()))
            } else if entry.snapshot.is_running() && pressed(Key::S) {
                Some(KanbanAction::StopAgent(id.clone()))
            } else if can_mark_read && pressed(Key::U) {
                Some(KanbanAction::MarkRead(id.clone()))
            } else if pressed(Key::A) {
                Some(KanbanAction::ArchiveAgent(id.clone()))
            } else {
                None
            };
        }
    }

    let has_room = ui.available_width() >= 760.0;
    if let Some(id) = selected_id.clone().filter(|_| show_details && has_room) {
        let panel_id = "timeline_tasks_board_details_panel";
        let panel = egui::Panel::right(panel_id)
            .default_size(320.0)
            .frame(egui::Frame::new().fill(p.surface1).inner_margin(Margin {
                bottom: frame_stats::strip(state) as i8,
                ..Margin::ZERO
            }))
            .show_separator_line(true);
        FitPanel { id: panel_id, panel, widths: Rangef::new(280.0, 460.0) }
            .show(ui, |ui| match show_task_details(ui, state, &p, &id) {
                Some(TaskEvent::Close) => selected_id = None,
                Some(TaskEvent::Act(picked)) => action = Some(picked),
                None => {}
            });
    }

    let margin = if ui.available_width() < 560.0 { 16 } else { 24 };
    let empty = visible_lanes.iter().all(|&lane| lanes[lane as usize].is_empty());
    // The lanes reach further down than other pages do, but their empty states line up.
    let bottom = if empty { 32 } else { 16 };
    let margin = Margin { left: margin, right: margin, top: 24, bottom };
    egui::Frame::new().inner_margin(margin).show(ui, |ui| {
        let subtitle = if provider_filter.is_empty() {
            "Agents grouped by status.".to_owned()
        } else {
            let name = all_providers
                .get(&provider_filter)
                .cloned()
                .unwrap_or_else(|| provider_name(&state.providers, &provider_filter));
            format!("{name} agents grouped by status.")
        };
        page_header(ui, &p, "Tasks", &subtitle, |ui| {
            let options = IconButton::new(Icon::ListFilter, "Sort and filter")
                .active(
                    !provider_filter.is_empty()
                        || show_archived
                        || show_subagents
                        || sort != BoardSort::Updated,
                )
                .show(ui, &p);
            egui::Popup::menu(&options).align(egui::RectAlign::BOTTOM_END).gap(4.0).show(|ui| {
                ui.set_width(ui_row(196.0));
                ui.spacing_mut().item_spacing.y = 0.0;
                let row = |ui: &mut Ui, label: &str, selected: bool| {
                    let row = MenuRow { label, selected, ..Default::default() };
                    menu_row(ui, &p, row).clicked()
                };
                menu_caption(ui, &p, "Sort by");
                for choice in BoardSort::ALL {
                    if row(ui, choice.label(), sort == choice) {
                        sort = choice;
                    }
                }
                menu_separator(ui, &p);
                menu_caption(ui, &p, "Provider");
                if row(ui, "All", provider_filter.is_empty()) {
                    provider_filter.clear();
                }
                if !provider_filter.is_empty() && !all_providers.contains_key(&provider_filter) {
                    let name = provider_name(&state.providers, &provider_filter);
                    let _ = row(ui, &name, true);
                }
                for (id, name) in &*all_providers {
                    if row(ui, name, *id == provider_filter) {
                        provider_filter.clone_from(id);
                    }
                }
                menu_separator(ui, &p);
                if row(ui, "Show subagents", show_subagents) {
                    show_subagents = !show_subagents;
                }
                if row(ui, "Show archived", show_archived) {
                    show_archived = !show_archived;
                }
                if row(ui, "Show details", show_details) {
                    show_details = !show_details;
                }
                let fold = &mut state.config.timeline_tasks.auto_collapse_empty_lanes;
                if row(ui, "Fold empty lanes", *fold) {
                    *fold = !*fold;
                    state.config.save();
                }
            });
            let width = ui.available_width().clamp(0.0, 220.0);
            let (hint, key) = ("Filter tasks", Some("/"));
            let search = search_field_with_key(ui, &p, "board_filter", &mut filter, hint, width, key);
            if focus_search {
                search.request_focus();
            }
        });

        if empty {
            let unfiltered = query.is_empty() && provider_filter.is_empty();
            if unfiltered && show_unconnected(ui, state, &p) {
                return;
            }
            let (title, detail, clear_btn) = if unfiltered {
                ("No tasks yet", "Agents you start show up here.", None)
            } else {
                (
                    "No matching tasks",
                    "Try a title, a project or a provider.",
                    Some(TextButton::new(ButtonKind::Secondary, "Clear filter")),
                )
            };
            if empty_state(ui, &p, Icon::SquareKanban, title, detail, clear_btn) {
                filter.clear();
                provider_filter.clear();
            }
            return;
        }

        if let Some(jump_lane) = show_board_telemetry(
            ui,
            total_cost,
            &p,
            &lanes,
            visible_lanes,
            &mut filter,
            &mut provider_filter,
        ) {
            remember(&jump_lane.fold_key(), false);
            scroll_to_lane = Some(jump_lane);
            if let Some(first_id) = lanes[jump_lane as usize].first() {
                selected_id = Some(first_id.clone());
                scroll_to_card = true;
            }
        }

        let fold_empty = state.config.timeline_tasks.auto_collapse_empty_lanes;
        let folded = KanbanLane::ALL.map(|lane| {
            let chosen = recall::<bool>(&lane.fold_key());
            chosen.unwrap_or(fold_empty && lanes[lane as usize].is_empty())
        });
        let area = ui.available_rect_before_wrap();
        let show_shortcuts = area.width() >= 640.0 && area.height() >= 360.0;
        let shortcuts_h = if show_shortcuts { ui_row(CONTROL_HEIGHT) } else { 0.0 };
        let lanes_height = (area.height() - shortcuts_h).max(120.0);
        let open = visible_lanes.iter().filter(|&&lane| !folded[lane as usize]).count();
        let folded_w = ui_row(FOLDED_LANE);
        let gaps = LANE_GAP * visible_lanes.len().saturating_sub(1) as f32;
        let taken = gaps + folded_w * (visible_lanes.len() - open) as f32;
        let share = (area.width() - taken) / open.max(1) as f32;
        let lane_w = share.clamp(LANE_WIDTH.0, LANE_WIDTH.1);
        let total = taken + lane_w * open as f32;
        egui::ScrollArea::horizontal()
            .id_salt("timeline_tasks_kanban_lanes_h")
            .max_height(lanes_height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // The scroll bar gets the space it needs below the lanes.
                let bar = if total > area.width() { win2k::scroll_bar_room().max(12.0) } else { 0.0 };
                let size = Vec2::new(total, (lanes_height - bar).max(80.0));
                let (row, _) = ui.allocate_exact_size(size, Sense::hover());
                let mut left = row.left();
                for &lane in visible_lanes {
                    let folded = folded[lane as usize];
                    let width = if folded { folded_w } else { lane_w };
                    let rect = Rect::from_x_y_ranges(left.round()..=(left + width).round(), row.y_range());
                    left += width + LANE_GAP;
                    let ids = &lanes[lane as usize];
                    if scroll_to_lane == Some(lane) {
                        ui.scroll_to_rect(rect, None);
                    }
                    if lane_header(ui, &p, lane, rect, ids.len(), folded) {
                        remember(&lane.fold_key(), !folded);
                    }
                    if folded {
                        continue;
                    }
                    if ids.is_empty() {
                        let text = if query.is_empty() && provider_filter.is_empty() {
                            if lane == KanbanLane::Archived
                                && !archived_ready
                                && matches!(state.connection, crate::state::ConnectionState::Connected(_))
                            {
                                "Loading archived tasks…"
                            } else {
                                lane.empty_text()
                            }
                        } else {
                            "No matches"
                        };
                        let cy = rect.top() + ui_row(LANE_HEADER + 20.0);
                        let font = ui_font(Weight::Regular, 12.0);
                        let color = p.status_text(p.foreground_extra_muted, p.surface1);
                        let room = (rect.width() - 24.0).max(0.0);
                        let galley = truncated_galley(ui.painter(), text, font, color, room);
                        let left = rect.center().x - galley.size().x * 0.5;
                        let top = row_galley_top(ui.painter(), cy, &galley);
                        ui.painter().galley(Pos2::new(left, top), galley, color);
                        continue;
                    }
                    let scroll_to = selected_id.clone().filter(|_| scroll_to_card);
                    // The scroll area of a lane keeps what it is told to show from the one of the board.
                    if scroll_to.as_ref().is_some_and(|id| ids.contains(id)) {
                        ui.scroll_to_rect(rect, None);
                    }
                    let selected = selected_id.as_deref();
                    match show_lane_cards(ui, state, &p, rect, lane, ids, selected, scroll_to, now_secs) {
                        Some(TaskEvent::Act(KanbanAction::Select(id))) if has_room && show_details => {
                            selected_id = Some(id);
                        }
                        Some(TaskEvent::Act(KanbanAction::Select(id))) => {
                            if state.agents.contains_key(&id) {
                                action = Some(KanbanAction::OpenAgent(id));
                            } else {
                                selected_id = Some(id);
                            }
                        }
                        Some(TaskEvent::Act(picked)) => action = Some(picked),
                        _ => {}
                    }
                }
            });
        if show_shortcuts {
            show_board_shortcuts(ui, &p);
        }
    });

    if filter != orig_filter {
        remember("timeline_tasks/board/filter", filter);
    }
    if provider_filter != orig_provider {
        remember("timeline_tasks/board/provider", provider_filter);
    }
    if show_subagents != orig_subagents {
        remember_flag("timeline_tasks/board/subagents", show_subagents);
    }
    if show_archived != orig_archived {
        remember_flag("timeline_tasks/board/archived", show_archived);
    }
    if sort != orig_sort {
        remember("timeline_tasks/board/sort", sort);
    }
    if show_details != orig_show_details {
        remember("timeline_tasks/board/show_details", show_details);
    }
    if selected_id != orig_selected {
        remember(SELECTED_KEY, selected_id);
    }

    match action {
        Some(KanbanAction::OpenAgent(id)) => state.select_agent(id),
        Some(KanbanAction::StopAgent(id)) => {
            if state.agents.get(&id).is_some_and(|a| a.snapshot.is_running()) {
                pending_stop = Some(id);
            }
        }
        Some(KanbanAction::MarkRead(id)) => {
            if !state.clear_agent_attention(&id) {
                state.send_cmd(UiCommand::ClearAttention { agent_id: id });
            }
        }
        Some(KanbanAction::ArchiveAgent(id)) => state.ask_to_archive_agent(id),
        Some(KanbanAction::RespondPermission { agent_id, request_id, answer }) => {
            state.respond_permission(&agent_id, &request_id, answer);
        }
        Some(KanbanAction::OpenTerminals(id)) => {
            state.select_agent(id);
            state.open_terminal_tabs();
        }
        Some(KanbanAction::Select(_)) | None => {}
    }

    if let Some(stop_id) = pending_stop.clone() {
        let name = state
            .agents
            .get(&stop_id)
            .map(|entry| single_line_summary(entry.snapshot.display_title(), 80))
            .unwrap_or_default();
        let title = if name.is_empty() {
            "Stop this agent?".to_owned()
        } else {
            format!("Stop “{name}”?")
        };
        let answer = confirm_dialog(
            ui.ctx(),
            &p,
            "kanban_stop_agent_confirm",
            400.0,
            &title,
            |ui| {
                ui.add(
                    egui::Label::new(muted(
                        &p,
                        "The running agent will be interrupted and its current turn will stop.",
                    ))
                    .wrap(),
                );
            },
            TextButton::new(ButtonKind::Danger, "Stop"),
        );
        if let Some(confirmed) = answer {
            pending_stop = None;
            if confirmed {
                state.stop_agent(stop_id);
            }
        }
    }
    ui.data_mut(|d| d.insert_temp(stop_confirm_id, pending_stop));
}

/// The card that an arrow, Home, End or H, J, K or L leads to from the selected one.
fn board_step(
    ui: &Ui,
    lanes: &[Vec<String>; 5],
    visible_lanes: &[KanbanLane],
    selected: Option<&str>,
) -> Option<(KanbanLane, String)> {
    let pressed = |a, b| {
        ui.input_mut(|i| i.consume_key(Modifiers::NONE, a) || i.consume_key(Modifiers::NONE, b))
    };
    let across = i32::from(pressed(Key::L, Key::ArrowRight)) - i32::from(pressed(Key::H, Key::ArrowLeft));
    let down = i32::from(pressed(Key::J, Key::ArrowDown)) - i32::from(pressed(Key::K, Key::ArrowUp));
    let end = i32::from(pressed(Key::End, Key::End)) - i32::from(pressed(Key::Home, Key::Home));
    if (across, down, end) == (0, 0, 0) {
        return None;
    }
    let at = selected.and_then(|id| {
        visible_lanes.iter().enumerate().find_map(|(pos, &lane)| {
            Some((pos, lanes[lane as usize].iter().position(|x| x == id)?))
        })
    });
    let Some((pos, card)) = at else {
        return visible_lanes
            .iter()
            .find_map(|&lane| lanes[lane as usize].first().cloned().map(|id| (lane, id)));
    };
    let current_lane = visible_lanes[pos];
    let current = &lanes[current_lane as usize];
    if end != 0 {
        let picked = if end > 0 { current.last() } else { current.first() }?.clone();
        return Some((current_lane, picked));
    }
    if down != 0 {
        let picked = current.get(card.checked_add_signed(down as isize)?)?.clone();
        return Some((current_lane, picked));
    }
    let mut next = pos;
    loop {
        next = next.checked_add_signed(across as isize)?;
        let &lane = visible_lanes.get(next)?;
        let ids = &lanes[lane as usize];
        if !ids.is_empty() {
            return Some((lane, ids[card.min(ids.len() - 1)].clone()));
        }
    }
}

const LANE_GAP: f32 = 12.0;
/// Between the buttons that answer an agent.
const BUTTON_GAP: f32 = 6.0;
const LANE_HEADER: f32 = 36.0;
const FOLDED_LANE: f32 = 36.0;
/// The narrowest and widest a lane gets.
const LANE_WIDTH: (f32, f32) = (200.0, 420.0);
const CARD_GAP: f32 = 8.0;

/// Paints a lane and its heading. Returns whether a click folds or opens it.
fn lane_header(ui: &Ui, p: &Palette, lane: KanbanLane, rect: Rect, count: usize, folded: bool) -> bool {
    let radius = CornerRadius::same(8);
    let stroke = Stroke::new(1.0, p.border);
    ui.painter().rect(rect, radius, p.surface1, stroke, StrokeKind::Inside);
    let header = if folded {
        rect
    } else {
        rect.with_max_y(rect.top() + ui_row(LANE_HEADER))
    };
    let resp = ui.interact(header, ui.scope_id().with(("timeline_tasks_lane", lane.key())), Sense::click());
    crate::render_cache::record_widget(&resp);
    let hot = resp.hovered() || resp.has_focus();
    let row_p = p.in_row_on(hot, p.surface1.blend(hover_fill(p)));
    let tint = if hot { row_p.foreground } else { row_p.foreground_muted };
    let count_font = ui_font(Weight::Regular, 12.0);
    if folded {
        paint_hover(ui, p, resp.id, rect.shrink(1.0), radius, hot);
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, p.border_focus),
                StrokeKind::Inside,
            );
        }
        let x = rect.center().x;
        let y = rect.top() + ui_row(LANE_HEADER) * 0.5;
        ui.painter().circle_filled(Pos2::new(x, y), 3.5, lane.accent(&row_p));
        let count_text = count.to_string();
        let count_room = (rect.width() - 6.0).max(0.0);
        let count_galley = truncated_galley(
            ui.painter(),
            &count_text,
            count_font,
            row_p.foreground_muted,
            count_room,
        );
        let count_left = x - count_galley.size().x * 0.5;
        let count_top = row_galley_top(ui.painter(), y + ui_row(22.0), &count_galley);
        ui.painter()
            .galley(Pos2::new(count_left, count_top), count_galley, row_p.foreground_muted);
        paint_icon(ui, Icon::ChevronRight, Pos2::new(x, y + ui_row(44.0)), 12.0, tint);
    } else {
        let header_radius = CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 };
        let header_inner = header.shrink(1.0);
        paint_hover(ui, p, resp.id, header_inner, header_radius, hot);
        if resp.has_focus() {
            ui.painter().rect_stroke(
                header,
                header_radius,
                Stroke::new(1.0, p.border_focus),
                StrokeKind::Inside,
            );
        }
        let cy = header.center().y;
        ui.painter().circle_filled(Pos2::new(rect.left() + 16.0, cy), 3.5, lane.accent(&row_p));
        let left = rect.left() + 28.0;
        let count_text = count.to_string();
        let count_galley =
            cached_no_wrap_galley(ui.painter(), &count_text, count_font, row_p.foreground_muted);
        let max_title_w = (rect.right() - left - count_galley.size().x - 32.0).max(0.0);
        let font = ui_font(Weight::SemiBold, 13.0);
        let title_w = paint_truncated_text(
            ui.painter(),
            left,
            cy,
            max_title_w,
            lane.title(),
            font,
            row_p.foreground,
        );
        let count_x = left + title_w + 6.0;
        let count_top = row_galley_top(ui.painter(), cy, &count_galley);
        let count_right = count_x + count_galley.size().x;
        ui.painter().galley(Pos2::new(count_x, count_top), count_galley, row_p.foreground_muted);
        paint_icon(ui, Icon::ChevronDown, Pos2::new(count_right + 12.0, cy), 12.0, tint);
    }
    let title = lane.title();
    let accessible = format!("{title}, {count}");
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::DisclosureTriangle, true, !folded, &accessible)
    });
    let tip = if folded { format!("Open {title}") } else { format!("Fold {title}") };
    tooltip(resp, p, &tip, None)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// Scrollable card list below an open lane's header.
#[allow(clippy::too_many_arguments)]
fn show_lane_cards(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    lane_rect: Rect,
    lane: KanbanLane,
    ids: &[String],
    selected: Option<&str>,
    scroll_to: Option<String>,
    now_secs: i64,
) -> Option<TaskEvent> {
    let list = Rect::from_min_max(
        lane_rect.min + Vec2::new(CARD_GAP, ui_row(LANE_HEADER)),
        // Keeps the fade off the lane's border and round corners.
        lane_rect.max - Vec2::new(1.0, 6.0),
    );
    let mut event = None;
    let builder = egui::UiBuilder::new()
        .id_salt(("timeline_tasks_lane", lane.key()))
        .max_rect(list)
        .ui_stack_info(painted_fill(p.surface1));
    ui.scope_builder(builder, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        // The bar of a lane that is partly out of view would float over the ones in view.
        let bar = if ui.clip_rect().x_range().contains(list.right() - 1.0) {
            egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded
        } else {
            egui::scroll_area::ScrollBarVisibility::AlwaysHidden
        };
        let area = egui::ScrollArea::vertical().scroll_bar_visibility(bar);
        area.auto_shrink([false, false]).show(ui, |ui| {
            // A bar that takes room stands beside the cards.
            let is_beside = ui.available_width() < list.width();
            let card_w = if is_beside { ui.available_width() - 4.0 } else { lane_rect.width() - 2.0 * CARD_GAP };
            let lane_idx = lane as usize;
            let clip = ui.clip_rect();
            let cull_top = clip.top() - 120.0;
            let cull_bottom = clip.bottom() + 120.0;
            // Read cached heights/tops once per lane instead of a TLS HashMap lookup per card,
            // invalidating cached heights for this lane if its card width changed.
            let width_key = card_w.round().max(0.0) as u32;
            let (heights, tops) = KANBAN_CACHE.with(|c| {
                let mut cache = c.borrow_mut();
                let prev_w = cache.lane_card_widths[lane_idx];
                if prev_w != width_key {
                    cache.lane_card_widths[lane_idx] = width_key;
                    let rebuilt: Vec<f32> = ids
                        .iter()
                        .map(|id| {
                            let shape = card_shape_key(state, id, lane);
                            cache
                                .card_heights
                                .get(id)
                                .filter(|&&(w, s, _)| w == width_key && s == shape)
                                .map_or(0.0, |&(_, _, h)| h)
                        })
                        .collect();
                    cache.lane_tops[lane_idx] = std::sync::Arc::new(build_lane_tops(&rebuilt));
                    cache.lane_heights[lane_idx] = std::sync::Arc::new(rebuilt);
                }
                (
                    std::sync::Arc::clone(&cache.lane_heights[lane_idx]),
                    std::sync::Arc::clone(&cache.lane_tops[lane_idx]),
                )
            });
            let mut updates: Vec<(usize, f32)> = Vec::new();
            if tops.len() == ids.len() + 1 && !ids.is_empty() {
                let origin_x = ui.cursor().min.x;
                let origin_y = ui.cursor().min.y;
                let rel_top = cull_top - origin_y;
                let rel_bottom = cull_bottom - origin_y;
                let first = tops[1..].partition_point(|&bottom| bottom - CARD_GAP < rel_top);
                let last = tops[..ids.len()]
                    .partition_point(|&top| top <= rel_bottom)
                    .max(first);
                let wanted_idx = scroll_to
                    .as_deref()
                    .and_then(|target| ids.iter().position(|id| id == target));
                if first > 0 {
                    ui.add_space(tops[first]);
                }
                let mut scrolled = false;
                for (offset, id) in ids[first..last].iter().enumerate() {
                    let idx = first + offset;
                    let known = heights[idx];
                    let is_selected = selected == Some(id.as_str());
                    let (rect, picked) =
                        task_card(ui, state, p, id, lane, card_w, is_selected, now_secs);
                    if wanted_idx == Some(idx) {
                        let top = (rect.top() - CARD_GAP).max(ui.min_rect().top());
                        ui.scroll_to_rect(clear_of_fades(ui, rect).with_min_y(top), None);
                        scrolled = true;
                    }
                    ui.add_space(CARD_GAP);
                    let h = rect.height();
                    if (h - known).abs() > 0.01 {
                        updates.push((idx, h));
                    }
                    event = event.take().or(picked.map(TaskEvent::Act));
                }
                if last < ids.len() {
                    ui.add_space(tops[ids.len()] - tops[last]);
                }
                if let Some(idx) = wanted_idx.filter(|_| !scrolled) {
                    let rect = Rect::from_min_size(
                        Pos2::new(origin_x, origin_y + tops[idx]),
                        Vec2::new(card_w, heights[idx]),
                    );
                    let top = (rect.top() - CARD_GAP).max(origin_y);
                    ui.scroll_to_rect(clear_of_fades(ui, rect).with_min_y(top), None);
                }
            } else {
                let mut pending_space = 0.0_f32;
                let mut cur_y = ui.cursor().min.y;
                // The place to scroll to depends on all cards before it.
                let mut unseen = if scroll_to.is_some() { usize::MAX } else { UNSEEN_CARDS };
                let mut measured = heights.iter().filter(|&&h| h > 0.0).fold((0.0, 0), |(sum, n), h| (sum + h, n + 1));
                let mut is_guessed = false;
                for (idx, id) in ids.iter().enumerate() {
                    let known = heights.get(idx).copied().unwrap_or(0.0);
                    let wanted = scroll_to.as_ref() == Some(id);
                    let is_known = known > 0.0;
                    let height = if is_known { known } else { measured.0 / measured.1.max(1) as f32 };
                    let is_out = cur_y + height < cull_top || cur_y > cull_bottom;
                    if is_out && !is_known && unseen > 0 {
                        unseen -= 1;
                    } else if is_out && !wanted {
                        is_guessed |= !is_known;
                        let step = height + CARD_GAP;
                        pending_space += step;
                        cur_y += step;
                        continue;
                    }
                    if pending_space > 0.0 {
                        ui.add_space(pending_space);
                        pending_space = 0.0;
                    }
                    let is_selected = selected == Some(id.as_str());
                    let (rect, picked) =
                        task_card(ui, state, p, id, lane, card_w, is_selected, now_secs);
                    if wanted {
                        // Not past the top, where the area would show a fade for a moment.
                        let top = (rect.top() - CARD_GAP).max(ui.min_rect().top());
                        ui.scroll_to_rect(clear_of_fades(ui, rect).with_min_y(top), None);
                    }
                    ui.add_space(CARD_GAP);
                    cur_y = ui.cursor().min.y;
                    let h = rect.height();
                    if !is_known {
                        measured = (measured.0 + h, measured.1 + 1);
                    }
                    if (h - known).abs() > 0.01 {
                        updates.push((idx, h));
                    }
                    event = event.take().or(picked.map(TaskEvent::Act));
                }
                if pending_space > 0.0 {
                    ui.add_space(pending_space);
                }
                if is_guessed {
                    ui.ctx().request_repaint();
                }
            }
            if !updates.is_empty() {
                // Release our read handle so make_mut can update the lane in place.
                drop(heights);
                KANBAN_CACHE.with(|c| {
                    let mut cache = c.borrow_mut();
                    let cache = &mut *cache;
                    #[cfg(test)]
                    assert_eq!(Arc::strong_count(&cache.lane_heights[lane_idx]), 1);
                    let lane_h = std::sync::Arc::make_mut(&mut cache.lane_heights[lane_idx]);
                    for (idx, h) in updates {
                        if let Some(slot) = lane_h.get_mut(idx) {
                            *slot = h;
                        }
                        if let Some(id) = ids.get(idx) {
                            let shape = card_shape_key(state, id, lane);
                            cache.card_heights.insert(id.clone(), (width_key, shape, h));
                        }
                    }
                    cache.lane_tops[lane_idx] = std::sync::Arc::new(build_lane_tops(lane_h));
                    cache.bound_card_heights();
                });
            }
        });
    });
    event
}

/// Agent's project (plus workspace if distinct from title).
fn task_place(state: &AppState, entry: &AgentEntry) -> String {
    let workspace = entry.snapshot.workspace_id.as_ref().and_then(|id| state.workspaces.get(id));
    let Some(ws) = workspace else {
        return entry.project_label.clone();
    };
    let project = ws.effective_project_name();
    if ws.is_main() || ws.display_name() == entry.snapshot.display_title() {
        project.to_owned()
    } else {
        format!("{project} · {}", ws.display_name())
    }
}

/// The space around the command on a task card.
const COMMAND_PAD: f32 = 6.0;

/// Text wrapped at `width` and cut after `lines` lines.
fn lines_galley(
    ui: &Ui,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
    lines: usize,
) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, width);
    job.wrap.max_rows = lines;
    elided_galley(ui.painter(), job)
}

#[allow(clippy::too_many_arguments)]
fn task_card(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    id: &str,
    lane: KanbanLane,
    width: f32,
    selected: bool,
    now_secs: i64,
) -> (Rect, Option<KanbanAction>) {
    const PAD: f32 = 12.0;
    let Some(entry) = state.graph.entry(&state.agents, id) else {
        return (Rect::NOTHING, None);
    };
    let snap = &entry.snapshot;
    let archived = lane == KanbanLane::Archived || !state.agents.contains_key(id);
    let status = if archived {
        AgentStatus::Idle
    } else {
        state.agent_status(id)
    };
    let text_x = PAD + 18.0;
    let text_w = (width - text_x - PAD).max(1.0);

    let fill = card_fill(p);
    let faint = card_faint(p);
    let title_font = ui_font(Weight::Medium, 13.0);
    let mut job = egui::text::LayoutJob::simple(
        snap.display_title().to_owned(),
        title_font.clone(),
        p.foreground,
        text_w,
    );
    job.wrap.max_rows = 2;
    let mut title = elided_galley(ui.painter(), job);
    // Long path/URL would leave first line mostly blank if unsplit.
    let too_long = |word: &str| {
        cached_no_wrap_galley(ui.painter(), word, title_font.clone(), p.foreground).size().x > text_w
    };
    if title.rows.len() > 1
        && title.rows[0].size.x < text_w * 0.5
        && snap.display_title().split_whitespace().any(too_long)
    {
        let mut job = (*title.job).clone();
        snap.display_title().clone_into(&mut job.text);
        job.sections[0].byte_range = egui::text::ByteIndex(0)..egui::text::ByteIndex(job.text.len());
        job.wrap.break_anywhere = true;
        title = elided_galley(ui.painter(), job);
    }
    let title_row = title.rows.first().map_or(16.0, |row| row.size.y);
    let request = snap.pending_permissions.as_deref().and_then(<[_]>::first);
    let request = request.filter(|_| lane == KanbanLane::Waiting);
    // The command that Allow and Deny decide about.
    let command = request.filter(|request| !matches!(request.kind.as_str(), "question" | "plan"));
    let command = command.and_then(subject);
    let note = match (request, &snap.last_error) {
        (Some(request), _) => {
            let asks = if command.is_some() { short_title(request) } else { asked(request) };
            Some((single_line_summary(&asks, 120), p.status_text(p.status_warning, fill)))
        }
        (None, Some(error)) if matches!(status, AgentStatus::Failed | AgentStatus::RateLimited) && !error.is_empty() => {
            Some((single_line_summary(error, 400), p.status_text(p.status_danger, fill)))
        }
        _ => None,
    };
    let note = note.map(|(text, color)| {
        let lines = if request.is_some() { 1 } else { 3 };
        lines_galley(ui, &text, ui_font(Weight::Regular, 12.0), color, text_w, lines)
    });
    let command = command.map(|command| {
        // A very long command is cut before it is laid out.
        let text = head(command, 400);
        lines_galley(
            ui,
            &text,
            ui_mono(11.5),
            p.foreground,
            (text_w - 2.0 * COMMAND_PAD).max(1.0),
            3,
        )
    });

    let context_fill = snap.last_usage.as_ref().and_then(context_window_ratio);

    let line = ui_row(18.0);
    let foot = ui_row(24.0);
    let mut height = 10.0 + title.size().y + 2.0 + line + foot + 6.0;
    // The first line of a note stands in a row like the place above it, the others follow it.
    let note_lead = |note: &egui::Galley| (line - note.rows.first().map_or(line, |row| row.size.y)) * 0.5;
    if let Some(note) = &note {
        height += note.size().y + 2.0 * note_lead(note);
    }
    if let Some(command) = &command {
        height += 4.0 + command.size().y + 2.0 * COMMAND_PAD;
    }
    let answers = request.map_or_else(Vec::new, card_answers);
    // Buttons too wide for the text column start at the edge of the card, or stand one below the other.
    let max_btn_w = (width - 2.0 * PAD).max(1.0);
    let widths = answers
        .iter()
        .map(|(kind, label, _)| TextButton::new(*kind, label).width(ui).min(max_btn_w) + BUTTON_GAP);
    let answers_w = if answers.is_empty() { 0.0 } else { widths.sum::<f32>() - BUTTON_GAP };
    let is_stacked = answers.len() > 1 && answers_w > max_btn_w;
    let button_rows = if is_stacked { answers.len() as f32 } else { 1.0 };
    if !answers.is_empty() {
        height += 6.0 + button_rows * (ui_row(CONTROL_HEIGHT) + BUTTON_GAP) - BUTTON_GAP + 4.0;
    }
    if context_fill.is_some() {
        height += 6.0;
    }
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height.ceil()), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return (rect, None);
    }
    let card_id = ui.scope_id().with(("timeline_tasks_card", id));
    let resp = ui
        .interact(rect, card_id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    crate::render_cache::record_widget(&resp);
    let focused = resp.has_focus();
    let hovered = focused || pointer_in(ui, rect) || has_open_menu(ui, &resp);
    let border = if focused {
        p.border_focus
    } else if selected {
        p.accent_bright
    } else if hovered {
        p.border_accent
    } else {
        p.border
    };
    let stroke = Stroke::new(if selected || focused { 1.5 } else { 1.0 }, border);
    ui.painter().rect(rect, CornerRadius::same(8), fill, stroke, StrokeKind::Inside);
    if !archived
        && let Some(accent) = card_accent_color(status, p, state.anim_time())
    {
        let bar = Rect::from_min_max(
            Pos2::new(rect.left() + 2.0, rect.top() + 7.0),
            Pos2::new(rect.left() + 4.5, rect.bottom() - 7.0),
        );
        ui.painter().rect_filled(bar, CornerRadius::same(2), accent);
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, snap.display_title()));
    let mut action = None;
    context_menu(&resp, |ui| {
        if archived {
            let show = MenuRow {
                icon: Some(Icon::Info),
                label: "Show details",
                ..Default::default()
            };
            if menu_row(ui, p, show).clicked() {
                action = Some(KanbanAction::Select(id.to_owned()));
            }
            return;
        }
        let open = MenuRow {
            icon: Some(Icon::MessageSquare),
            label: "Open conversation",
            shortcut: "Enter",
            ..Default::default()
        };
        if menu_row(ui, p, open).clicked() {
            action = Some(KanbanAction::OpenAgent(id.to_owned()));
        }
        let term = MenuRow {
            icon: Some(Icon::SquareTerminal),
            label: "Open terminals",
            ..Default::default()
        };
        if menu_row(ui, p, term).clicked() {
            action = Some(KanbanAction::OpenTerminals(id.to_owned()));
        }
        if matches!(status, AgentStatus::Unread | AgentStatus::Failed | AgentStatus::RateLimited) {
            let read = MenuRow {
                icon: Some(Icon::Check),
                label: "Mark as read",
                shortcut: "U",
                ..Default::default()
            };
            if menu_row(ui, p, read).clicked() {
                action = Some(KanbanAction::MarkRead(id.to_owned()));
            }
        }
        menu_separator(ui, p);
        if snap.is_running() {
            let stop = MenuRow {
                icon: Some(Icon::CircleStop),
                label: "Stop agent",
                shortcut: "S",
                danger: true,
                ..Default::default()
            };
            if menu_row(ui, p, stop).clicked() {
                action = Some(KanbanAction::StopAgent(id.to_owned()));
            }
        }
        let archive = MenuRow {
            icon: Some(Icon::Archive),
            label: "Archive",
            shortcut: "A",
            danger: true,
            ..Default::default()
        };
        if menu_row(ui, p, archive).clicked() {
            action = Some(KanbanAction::ArchiveAgent(id.to_owned()));
        }
    });
    if resp.double_clicked() && !archived {
        action = Some(KanbanAction::OpenAgent(id.to_owned()));
    } else if resp.clicked() {
        action = Some(KanbanAction::Select(id.to_owned()));
    }

    let left = rect.left() + text_x;
    let mut y = rect.top() + 10.0;
    let dot_at = Pos2::new(rect.left() + PAD + 5.0, y + title_row * 0.5);
    if archived {
        paint_icon(ui, Icon::Archive, dot_at, 12.0, p.foreground_extra_muted);
    } else {
        paint_status_indicator(ui.painter(), dot_at, status, p, state.anim_time());
    }
    let title_h = title.size().y;
    ui.painter().galley(Pos2::new(left, y), title, p.foreground);
    y += title_h + 2.0;
    let small = ui_font(Weight::Regular, 12.0);
    let place = task_place(state, entry);
    let cy = y + line * 0.5;
    let place_color = p.status_text(p.foreground_muted, fill);
    paint_truncated_text(ui.painter(), left, cy, text_w, &place, small.clone(), place_color);
    y += line;
    if let Some(note) = note {
        let lead = note_lead(&note);
        let height = note.size().y;
        ui.painter().galley(Pos2::new(left, y + lead), note, p.foreground);
        y += height + 2.0 * lead;
    }
    if let Some(command) = command {
        y += 4.0;
        let size = Vec2::new(text_w, command.size().y + 2.0 * COMMAND_PAD);
        let well = Rect::from_min_size(Pos2::new(left, y), size);
        let edge = Stroke::new(1.0, p.border);
        ui.painter().rect(well, CornerRadius::same(6), p.block_fill(), edge, StrokeKind::Inside);
        ui.painter().galley(well.min + Vec2::splat(COMMAND_PAD), command, p.foreground);
        y += size.y;
    }
    if let Some(request) = request
        && !answers.is_empty()
    {
        y += 6.0;
        let row_h = ui_row(CONTROL_HEIGHT);
        let mut at = Pos2::new(if answers_w > text_w { rect.left() + PAD } else { left }, y);
        for (kind, label, answer) in answers {
            let button = TextButton::new(kind, label);
            let size = Vec2::new(button.width(ui).min(max_btn_w), row_h);
            let mut place = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(at, size)));
            if button.show(&mut place, p).clicked() {
                action = Some(match answer {
                    Some(answer) => KanbanAction::RespondPermission {
                        agent_id: id.to_owned(),
                        request_id: request.id.clone(),
                        answer,
                    },
                    None => KanbanAction::OpenAgent(id.to_owned()),
                });
            }
            at += if is_stacked { Vec2::new(0.0, row_h + BUTTON_GAP) } else { Vec2::new(size.x + BUTTON_GAP, 0.0) };
        }
        y += button_rows * (row_h + BUTTON_GAP) - BUTTON_GAP + 4.0;
    }

    let cy = y + foot * 0.5;
    let mut right = rect.right() - PAD;
    if hovered && !archived {
        right += 5.0;
        for (i, (button, on_click)) in task_buttons(snap, status, id).into_iter().enumerate() {
            let at = Pos2::new(right - 12.0, cy);
            if button.small().show_at(ui, p, at, card_id.with(i)).clicked() {
                action = Some(on_click);
            }
            right -= 26.0;
        }
        right -= 4.0;
    } else {
        if let Some(secs) = entry.updated_secs {
            let at = Pos2::new(right, cy);
            let text = relative_time(secs, now_secs);
            let color = faint;
            let painted = paint_cached_text(
                ui.painter(),
                at,
                Align2::RIGHT_CENTER,
                text,
                small.clone(),
                color,
            );
            right = painted.left() - 10.0;
        }
        if let Some(cpu) = state.busy_agents.get(id) {
            right -= paint_cpu_use(ui, p, right, cy, *cpu, state.processes.snapshot.cores) + 10.0;
        }
    }
    if right > left + 16.0 {
        let icon_at = Pos2::new(left + 7.0, cy);
        paint_icon(ui, Icon::for_provider(&snap.provider), icon_at, 14.0, faint);
    }
    let provider = provider_name(&state.providers, &snap.provider);
    let model = snap.model.as_deref().map(|m| model_name(&state.providers, &snap.provider, m));
    let model = model.as_deref().unwrap_or(&provider);
    let color = faint;
    let from = left + 20.0;
    let room = (right - from).max(0.0);
    // What the bar at the bottom of the card shows.
    let filled = context_fill.map(|ratio| {
        let text = format!("{:.0}% context", ratio * 100.0);
        cached_no_wrap_galley(ui.painter(), &text, small.clone(), color)
    });
    let drawn = if room > 8.0 {
        paint_truncated_text(ui.painter(), from, cy, room, model, small, color)
    } else {
        0.0
    };
    let beside = filled.as_ref().filter(|filled| drawn > 0.0 && drawn + 10.0 + filled.size().x <= room);
    if let Some(filled) = beside {
        let at = Pos2::new(from + drawn + 10.0, row_galley_top(ui.painter(), cy, filled));
        ui.painter().galley(at, filled.clone(), color);
    }
    if let Some(ratio) = context_fill {
        let track = Rect::from_min_max(
            Pos2::new(rect.left() + PAD, rect.bottom() - 6.0),
            Pos2::new(rect.right() - PAD, rect.bottom() - 4.0),
        );
        ui.painter().rect_filled(track, 1.0, neutral_fill(p));
        if beside.is_none() && let Some(filled) = &filled {
            let hit = ui.interact(track.expand2(Vec2::new(0.0, 3.0)), card_id.with("context"), Sense::hover());
            let tip = snap
                .last_usage
                .as_ref()
                .and_then(|u| u.context_window_used_tokens.zip(u.context_window_max_tokens.filter(|&m| m > 0)))
                .map_or_else(
                    || filled.text().to_owned(),
                    |(used, max)| {
                        format!(
                            "Context window: {} of {} ({:.0}%)",
                            format_tokens(used),
                            format_tokens(max),
                            ratio * 100.0
                        )
                    },
                );
            tooltip(hit, p, &tip, None);
        }
        if ratio > 0.0 {
            let fill_w = (track.width() * ratio).clamp(2.0, track.width());
            let bar = Rect::from_min_size(track.min, Vec2::new(fill_w, track.height()));
            let full = compaction::fullness(snap).unwrap_or(ratio);
            ui.painter().rect_filled(bar, 1.0, context_bar_color(full, p));
        }
        if let Some(at) = compaction::mark(snap) {
            paint_meter_mark(ui.painter(), p, track, at);
        }
    }
    (rect, action)
}

/// Card actions laid out right-to-left.
/// The buttons of a card that waits for the user. One without an answer opens the conversation, which
/// has the form for a question and the text of a plan.
fn card_answers(request: &AgentPermissionRequest) -> Vec<(ButtonKind, &str, Option<PermissionAnswer>)> {
    match request.kind.as_str() {
        "question" => return vec![(ButtonKind::Primary, "Answer", None)],
        "plan" => return vec![(ButtonKind::Primary, "Review", None)],
        _ => {}
    }
    let allow = request.auto_approve_answer().map(|answer| (ButtonKind::Primary, request.allow_label(), Some(answer)));
    let deny = (ButtonKind::Danger, "Deny", Some(PermissionAnswer::Deny { action_id: None, message: None }));
    allow.into_iter().chain([deny]).collect()
}

fn task_buttons(
    snap: &AgentSnapshot,
    status: AgentStatus,
    id: &str,
) -> Vec<(IconButton<'static>, KanbanAction)> {
    let mut buttons = vec![
        (
            IconButton::new(Icon::Archive, "Archive").shortcut("A").danger(),
            KanbanAction::ArchiveAgent(id.to_owned()),
        ),
        (
            IconButton::new(Icon::SquareTerminal, "Open terminals"),
            KanbanAction::OpenTerminals(id.to_owned()),
        ),
    ];
    if matches!(status, AgentStatus::Unread | AgentStatus::Failed | AgentStatus::RateLimited) {
        let button = IconButton::new(Icon::Check, "Mark as read").shortcut("U");
        buttons.push((button, KanbanAction::MarkRead(id.to_owned())));
    }
    if snap.is_running() {
        let button = IconButton::new(Icon::CircleStop, "Stop agent").shortcut("S").danger();
        buttons.push((button, KanbanAction::StopAgent(id.to_owned())));
    }
    buttons
}

/// Everything about the selected task.
fn show_task_details(ui: &mut Ui, state: &AppState, p: &Palette, id: &str) -> Option<TaskEvent> {
    let entry = state.graph.entry(&state.agents, id)?;
    let snap = &entry.snapshot;
    let archived = !state.agents.contains_key(id) || snap.archived_at.is_some();
    let status = if archived {
        AgentStatus::Idle
    } else {
        state.agent_status(id)
    };
    let mut event = None;
    egui::ScrollArea::vertical()
        .id_salt(("timeline_tasks_task_details", id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::new().inner_margin(Margin::same(16)).show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let width = ui.available_width();
                let font = ui_font(Weight::SemiBold, 14.0);
                let title = wrapped_galley(ui, snap.display_title(), font, p.foreground, (width - 50.0).max(40.0));
                let row_h = title.rows.first().map_or(20.0, |row| row.size.y);
                let min_header_h = ui_row(24.0);
                let title_h = title.size().y;
                let header_h = title_h.max(min_header_h);
                let size = Vec2::new(width, header_h);
                let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                let title_y = if title.rows.len() <= 1 && title_h < header_h {
                    rect.top() + (header_h - title_h) * 0.5
                } else {
                    rect.top()
                };
                let cy = if title.rows.len() <= 1 {
                    rect.center().y
                } else {
                    rect.top() + row_h * 0.5
                };
                let dot_at = Pos2::new(rect.left() + 6.0, cy);
                if archived {
                    paint_icon(ui, Icon::Archive, dot_at, 13.0, p.foreground_extra_muted);
                } else {
                    paint_status_indicator(ui.painter(), dot_at, status, p, state.anim_time());
                }
                label_at(ui, Pos2::new(rect.left() + 20.0, title_y), title);
                let close = IconButton::new(Icon::X, "Close").shortcut("Esc").small();
                let close_id = ui.scope_id().with("close_details");
                if close.show_at(ui, p, Pos2::new(rect.right() - 12.0, cy), close_id).clicked() {
                    event = Some(TaskEvent::Close);
                }

                ui.add_space(12.0);
                if archived {
                    notice(ui, p, Icon::Archive, Tone::Neutral, "Archived task");
                } else {
                    let open = TextButton::new(ButtonKind::Primary, "Open conversation");
                    let buttons = task_buttons(snap, status, id);
                    let btn_size = ui_row(CONTROL_HEIGHT);
                    let btn_step = btn_size + 4.0;
                    let buttons_w = buttons.len() as f32 * btn_step;
                    let fits_inline = open.width(ui) + buttons_w + 8.0 <= width;
                    if fits_inline {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if open.show(ui, p).clicked() {
                                event = Some(TaskEvent::Act(KanbanAction::OpenAgent(id.to_owned())));
                            }
                            let mut at = Pos2::new(rect.right() - btn_size * 0.5, ui.min_rect().center().y);
                            for (i, (button, on_click)) in buttons.into_iter().enumerate() {
                                let button_id = ui.scope_id().with(("task_button", i));
                                if button.show_at(ui, p, at, button_id).clicked() {
                                    event = Some(TaskEvent::Act(on_click));
                                }
                                at.x -= btn_step;
                            }
                        });
                    } else {
                        if open.show(ui, p).clicked() {
                            event = Some(TaskEvent::Act(KanbanAction::OpenAgent(id.to_owned())));
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            for (button, on_click) in buttons.into_iter().rev() {
                                if button.show(ui, p).clicked() {
                                    event = Some(TaskEvent::Act(on_click));
                                }
                            }
                        });
                    }
                }
                if !archived
                    && let Some(request) = snap.pending_permissions.as_deref().and_then(<[_]>::first)
                {
                    let asks = single_line_summary(&asked(request), 200);
                    let waiting = if asks.is_empty() {
                        single_line_summary(&short_title(request), 200)
                    } else {
                        asks
                    };
                    if !waiting.is_empty() {
                        ui.add_space(12.0);
                        notice(ui, p, Icon::CircleAlert, Tone::Warning, &waiting);
                    }
                }
                if let Some(error) = snap.last_error.as_deref().filter(|error| !error.is_empty()) {
                    ui.add_space(12.0);
                    notice(ui, p, Icon::CircleAlert, Tone::Danger, error);
                }

                ui.add_space(14.0);
                let workspace = snap.workspace_id.as_ref().and_then(|id| state.workspaces.get(id));
                let model = snap.model.as_deref();
                let mode = snap.current_mode_id.as_deref().map(|id| {
                    let modes = snap.available_modes.as_deref().unwrap_or_default();
                    let mode = modes.iter().find(|mode| mode.id == id);
                    mode.map_or(id, |mode| mode.label.as_str()).to_owned()
                });
                let project = workspace.map_or(&*entry.project_label, |ws| ws.effective_project_name());
                let provider = provider_name(&state.providers, &snap.provider);
                let named = |id| model_name(&state.providers, &snap.provider, id).into_owned();
                let directory = (!snap.cwd.is_empty()).then(|| home_relative(Path::new(&snap.cwd)));
                let facts = [
                    ("Project", Some(project.to_owned())),
                    ("Workspace", workspace.map(|ws| ws.display_name().to_owned())),
                    ("Branch", workspace.and_then(|ws| ws.branch.clone())),
                    ("Directory", directory),
                    ("Provider", Some(provider)),
                    ("Model", model.map(named)),
                    ("Thinking", thinking_name(&state.providers, snap)),
                    ("Mode", mode),
                ];
                show_facts(ui, p, facts);

                if let Some(usage) = &snap.last_usage {
                    let used = usage.context_window_used_tokens;
                    let context = used.zip(usage.context_window_max_tokens).map(|(used, max)| {
                        let percent = 100.0 * used as f64 / max.max(1) as f64;
                        format!("{} of {} ({percent:.0}%)", format_tokens(used), format_tokens(max))
                    });
                    let facts = [
                        ("Context", context),
                        ("Input", usage.input_tokens.map(format_tokens)),
                        ("Cached", usage.cache_read_input_tokens.map(format_tokens)),
                        ("Output", usage.output_tokens.map(format_tokens)),
                        ("Cost", usage.total_cost_usd.filter(|cost| *cost > 0.0).map(format_cost)),
                    ];
                    if facts.iter().any(|(_, value)| value.is_some()) {
                        details_heading(ui, p, "Tokens", |_| {});
                        show_token_meters(ui, p, snap, usage);
                        show_facts(ui, p, facts);
                    }
                }

                let reply = state.timelines.get(id).and_then(|tl| {
                    tl.rows.iter().rev().find_map(|row| match &row.kind {
                        TimelineRowKind::Assistant { md, .. } if !md.source.trim().is_empty() => Some(md),
                        _ => None,
                    })
                });
                let excerpt = reply.map(|md| {
                    use std::hash::{Hash as _, Hasher as _};
                    let mut hasher = crate::ui::widgets::FxHasher::default();
                    md.source.hash(&mut hasher);
                    let hash = hasher.finish();
                    let key = egui::Id::unique("timeline_tasks_reply_excerpt");
                    let known = (id.to_owned(), md.source.len(), hash);
                    let cached = ui.data(|d| d.get_temp::<((String, usize, u64), Arc<str>)>(key));
                    cached.filter(|(of, _)| *of == known).map_or_else(
                        || {
                            let text: Arc<str> = md.excerpt(400).into();
                            ui.data_mut(|d| d.insert_temp(key, (known, Arc::clone(&text))));
                            text
                        },
                        |(_, text)| text,
                    )
                });
                if let Some((md, text)) = reply.zip(excerpt).filter(|(_, text)| !text.is_empty()) {
                    details_heading(ui, p, "Last reply", |ui| copy_button(ui, p, "Copy", &md.source));
                    let font = ui_font(Weight::Regular, 13.0);
                    let width = ui.available_width();
                    let galley = wrapped_galley(ui, &text, font, p.foreground_muted, width);
                    ui.add(egui::Label::new(galley).selectable(true));
                }
            });
        });
    event
}

fn details_heading(ui: &mut Ui, p: &Palette, title: &str, action: impl FnOnce(&mut Ui)) {
    ui.add_space(12.0);
    hairline(ui, p);
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.set_min_height(ui_row(24.0));
        ui.label(ui_text(title, 13.0, p.foreground).font(ui_font(Weight::Medium, 13.0)));
        ui.with_layout(Layout::right_to_left(Align::Center), action);
    });
    ui.add_space(2.0);
}

/// Two-column key-value table omitting empty entries.
fn show_facts<const N: usize>(ui: &mut Ui, p: &Palette, facts: [(&str, Option<String>); N]) {
    let column = ui_row(84.0).min(ui.available_width() * 0.42);
    for (name, value) in facts {
        let Some(value) = value.filter(|value| !value.is_empty()) else {
            continue;
        };
        let size = Vec2::new(ui.available_width(), ui_row(24.0));
        let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
        let cy = rect.center().y;
        let font = ui_font(Weight::Regular, 13.0);
        let color = p.foreground_muted;
        paint_truncated_text(ui.painter(), rect.left(), cy, (column - 8.0).max(0.0), name, font.clone(), color);
        let left = rect.left() + column;
        let room = (rect.right() - left).max(0.0);
        fit::lacks(ui.painter(), |width| width(&value, &font) - room);
        let cut_to_room = |text: &str| truncated_galley(ui.painter(), text, font.clone(), p.foreground, room);
        let mut galley = cut_to_room(&value);
        let cut = galley.elided;
        // The last folders of a path tell more than the first ones.
        if cut && value.starts_with(['~', '/']) {
            let ends = value.match_indices('/').skip(1).map(|(at, _)| cut_to_room(&format!("…{}", &value[at..])));
            galley = ends.into_iter().find(|end| !end.elided).unwrap_or(galley);
        }
        let at = Pos2::new(left, row_galley_top(ui.painter(), cy, &galley));
        ui.painter().galley(at, galley, p.foreground);
        if cut {
            tooltip(resp, p, &value, None);
        }
    }
}

/// Context window utilization ratio clamped to `0.0..=1.0`.
fn context_window_ratio(usage: &crate::protocol::AgentUsage) -> Option<f32> {
    let used = usage.context_window_used_tokens?;
    let max = usage.context_window_max_tokens.filter(|&m| m > 0)?;
    Some((used as f64 / max as f64).clamp(0.0, 1.0) as f32)
}

/// Escalating color as context nears compaction.
fn context_bar_color(ratio: f32, p: &Palette) -> Color32 {
    usage_tone(f64::from(ratio) * 100.0).map_or(p.meter(), |tone| tone.fill(p))
}

/// Left-edge status accent for cards that need attention or are actively running.
fn card_accent_color(status: AgentStatus, p: &Palette, anim_time: f64) -> Option<Color32> {
    match status {
        AgentStatus::NeedsInput => Some(p.dot_warning),
        AgentStatus::Running => {
            let anim_time = if crate::motion::is_calm() { 0.0 } else { anim_time };
            let pulse = 0.55 + 0.45 * ((anim_time * 2.6).sin() * 0.5 + 0.5) as f32;
            Some(p.dot_running.gamma_multiply(pulse))
        }
        AgentStatus::Failed => Some(p.dot_danger),
        AgentStatus::RateLimited => Some(p.dot_rate_limit),
        AgentStatus::Unread => Some(p.dot_success),
        AgentStatus::Idle => None,
    }
}

/// Paints a horizontal proportional segmented bar inside `track`.
fn paint_segmented_bar(painter: &egui::Painter, track: Rect, segments: &[(f64, Color32)], gap: f32) {
    let total: f64 = segments.iter().map(|(v, _)| v.max(0.0)).sum();
    if total <= 0.0 || track.width() < 4.0 {
        return;
    }
    let active = segments.iter().filter(|(v, _)| *v > 0.0).count();
    let total_gap = gap * active.saturating_sub(1) as f32;
    let usable = (track.width() - total_gap).max(0.0);
    let radius = track.height() * 0.5;
    let mut x = track.left();
    let mut drawn = 0usize;
    for &(value, color) in segments {
        if value <= 0.0 {
            continue;
        }
        drawn += 1;
        let w = if drawn == active {
            (track.right() - x).max(0.0)
        } else {
            let min_w = 3.0_f32.min(usable / active as f32);
            (usable * (value / total) as f32).max(min_w).min((track.right() - x).max(0.0))
        };
        if w > 0.0 {
            let seg = Rect::from_min_size(Pos2::new(x, track.top()), Vec2::new(w, track.height()));
            painter.rect_filled(seg, radius, color);
            x += w + gap;
        }
    }
}

/// Live summary strip above the Kanban lanes: clickable lane pills, active cost, and status bar.
fn show_board_telemetry(
    ui: &mut Ui,
    total_cost: f64,
    p: &Palette,
    lanes: &[Vec<String>; 5],
    visible_lanes: &[KanbanLane],
    filter: &mut String,
    provider_filter: &mut String,
) -> Option<KanbanLane> {
    let mut jump = None;
    let total_agents: usize = visible_lanes.iter().map(|&lane| lanes[lane as usize].len()).sum();
    if total_agents == 0 {
        return None;
    }
    let filtered = !filter.trim().is_empty() || !provider_filter.is_empty();

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(6.0);
        let font = ui_font(Weight::Medium, 11.5);
        for &lane in visible_lanes {
            let count = lanes[lane as usize].len();
            if count == 0 {
                continue;
            }
            let label = format!("{}  {count}", lane.title());
            let galley = cached_no_wrap_galley(ui.painter(), &label, font.clone(), Color32::PLACEHOLDER);
            let pill_w = (galley.size().x + 26.0).ceil();
            let size = Vec2::new(pill_w, ui_row(22.0));
            let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
            crate::render_cache::record_widget(&resp);
            let hot = resp.hovered() || resp.has_focus();
            let fill = if p.high_contrast {
                if hot { p.surface2 } else { p.surface1 }
            } else if lane == KanbanLane::Waiting {
                p.dot_warning.gamma_multiply(if hot { 0.22 } else { 0.13 })
            } else if hot {
                p.surface2
            } else {
                p.surface1
            };
            let stroke = Stroke::new(
                1.0,
                if resp.has_focus() {
                    p.border_focus
                } else if lane == KanbanLane::Waiting {
                    if p.high_contrast {
                        p.dot_warning
                    } else {
                        p.dot_warning.gamma_multiply(0.35)
                    }
                } else if hot {
                    p.border_accent
                } else {
                    p.border
                },
            );
            ui.painter().rect(rect, CornerRadius::same(11), fill, stroke, StrokeKind::Inside);
            let cy = rect.center().y;
            ui.painter().circle_filled(Pos2::new(rect.left() + 10.0, cy), 3.0, lane.accent(p));
            let color = if hot || lane == KanbanLane::Waiting {
                p.foreground
            } else {
                p.status_text(p.foreground_muted, fill)
            };
            let top = row_galley_top(ui.painter(), cy, &galley);
            ui.painter().galley(Pos2::new(rect.left() + 18.0, top), galley, color);
            let tip = format!("Jump to {}", lane.title());
            let accessible = format!("{}, {count}", lane.title());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &accessible));
            if tooltip(resp, p, &tip, None).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                jump = Some(lane);
            }
        }

        if filtered {
            let clear_font = ui_font(Weight::Regular, 11.5);
            let galley = cached_no_wrap_galley(ui.painter(), "Clear filter", clear_font, Color32::PLACEHOLDER);
            let size = Vec2::new((galley.size().x + 16.0).ceil(), ui_row(22.0));
            let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
            crate::render_cache::record_widget(&resp);
            let hot = resp.hovered() || resp.has_focus();
            paint_hover(ui, p, resp.id, rect, CornerRadius::same(11), hot);
            if resp.has_focus() {
                ui.painter().rect_stroke(
                    rect,
                    CornerRadius::same(11),
                    Stroke::new(1.0, p.border_focus),
                    StrokeKind::Inside,
                );
            }
            let clear_color = p.in_row_on(hot, p.surface0.blend(hover_fill(p))).accent_text();
            let top = row_galley_top(ui.painter(), rect.center().y, &galley);
            ui.painter().galley(Pos2::new(rect.left() + 8.0, top), galley, clear_color);
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Clear filter"));
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                filter.clear();
                provider_filter.clear();
            }
        }

        let room = ui.available_size_before_wrap().x;
        if total_cost > 0.0 {
            let text = format!("{} total", format_cost(total_cost));
            let font = ui_font(Weight::Regular, 11.5);
            let cost_color = p.status_text(p.foreground_extra_muted, p.surface0);
            let galley = cached_no_wrap_galley(ui.painter(), &text, font, cost_color);
            let fits_same_row = room >= galley.size().x + 8.0;
            let slot_w = if fits_same_row { room } else { galley.size().x };
            let (rect, _) = ui.allocate_exact_size(Vec2::new(slot_w, ui_row(22.0)), Sense::hover());
            let top = row_galley_top(ui.painter(), rect.center().y, &galley);
            let left = if fits_same_row {
                rect.right() - galley.size().x
            } else {
                rect.left()
            };
            ui.painter().galley(Pos2::new(left, top), galley, cost_color);
        }
    });

    ui.add_space(6.0);
    let width = ui.available_width();
    let (slot, resp) = ui.allocate_exact_size(Vec2::new(width, 6.0), Sense::hover());
    let track = Rect::from_center_size(slot.center(), Vec2::new(width, 4.0));
    ui.painter().rect_filled(track, 2.0, neutral_fill(p));
    let segments: Vec<(f64, Color32)> = visible_lanes
        .iter()
        .map(|&lane| (lanes[lane as usize].len() as f64, lane.accent(p)))
        .collect();
    paint_segmented_bar(ui.painter(), track, &segments, 2.0);
    let tip = visible_lanes
        .iter()
        .filter_map(|&lane| {
            let count = lanes[lane as usize].len();
            (count > 0).then(|| format!("{count} {}", lane.title().to_lowercase()))
        })
        .collect::<Vec<_>>()
        .join(" · ");
    tooltip(resp, p, &tip, None);
    ui.add_space(10.0);
    jump
}

/// The keys of the board, below it.
fn show_board_shortcuts(ui: &mut Ui, p: &Palette) {
    const HINTS: [(&str, &str); 8] = [
        ("↑↓←→", "move"),
        ("Enter", "open"),
        ("Space", "details"),
        ("/", "filter"),
        ("S", "stop"),
        ("U", "mark read"),
        ("A", "archive"),
        ("Esc", "deselect"),
    ];
    let size = Vec2::new(ui.available_width(), ui_row(CONTROL_HEIGHT));
    ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| key_hints(ui, p, &HINTS));
}

/// Visual context-window gauge and prompt-cache mix bar inside Task Details.
fn show_token_meters(
    ui: &mut Ui,
    p: &Palette,
    agent: &crate::protocol::AgentSnapshot,
    usage: &crate::protocol::AgentUsage,
) {
    let width = ui.available_width();
    if width < 80.0 {
        return;
    }
    let small = ui_font(Weight::Regular, 11.5);
    let label_h = ui_row(16.0);
    if let (Some(used), Some(max)) = (usage.context_window_used_tokens, usage.context_window_max_tokens.filter(|&m| m > 0)) {
        let ratio = (used as f64 / max as f64).clamp(0.0, 1.0) as f32;
        let pct = format!("{:.0}% context", ratio * 100.0);
        let right_text = format!("{} / {}", format_tokens(used), format_tokens(max));
        let bar_h = 5.0;
        let slot_h = label_h + 2.0 + bar_h + 1.0;
        let (slot, resp) = ui.allocate_exact_size(Vec2::new(width, slot_h), Sense::hover());
        let label_y = slot.top() + label_h * 0.5;
        let left_color = p.status_text(p.foreground_muted, p.surface1);
        let muted_color = p.status_text(p.foreground_extra_muted, p.surface1);
        let left_galley = cached_no_wrap_galley(ui.painter(), &pct, small.clone(), left_color);
        let right_galley =
            cached_no_wrap_galley(ui.painter(), &right_text, small.clone(), muted_color);
        let show_right = left_galley.size().x + right_galley.size().x + 8.0 <= width;
        if left_galley.size().x <= width {
            let left_top = row_galley_top(ui.painter(), label_y, &left_galley);
            ui.painter().galley(Pos2::new(slot.left(), left_top), left_galley, left_color);
        } else {
            paint_truncated_text(
                ui.painter(),
                slot.left(),
                label_y,
                width,
                &pct,
                small.clone(),
                left_color,
            );
        }
        if show_right {
            let right_top = row_galley_top(ui.painter(), label_y, &right_galley);
            let right_x = slot.right() - right_galley.size().x;
            ui.painter().galley(Pos2::new(right_x, right_top), right_galley, muted_color);
        }
        let track = Rect::from_min_max(
            Pos2::new(slot.left(), slot.top() + label_h + 2.0),
            Pos2::new(slot.right(), slot.top() + label_h + 2.0 + bar_h),
        );
        let full = compaction::fullness(agent).unwrap_or(ratio);
        paint_meter(ui, p, track, ratio, context_bar_color(full, p));
        let mut tip = format!("Context window: {} of {} tokens", format_tokens(used), format_tokens(max));
        if let Some(at) = compaction::mark(agent) {
            paint_meter_mark(ui.painter(), p, track, at);
        }
        if let Some(point) = compaction::point(agent) {
            tip += ". ";
            tip += &point.describe(used, format_tokens);
        }
        tooltip(resp, p, &tip, None);
        ui.add_space(6.0);
    }

    let cached = usage.cache_read_input_tokens.unwrap_or(0);
    let input = usage.input_tokens.unwrap_or(0);
    let output = usage.output_tokens.unwrap_or(0);
    let total = cached.saturating_add(input).saturating_add(output);
    if total > 0 && cached > 0 {
        let input_total = cached.saturating_add(input);
        let cache_pct = 100.0 * cached as f64 / input_total.max(1) as f64;
        let bar_h = 4.0;
        let slot_h = label_h + 2.0 + bar_h;
        let (slot, resp) = ui.allocate_exact_size(Vec2::new(width, slot_h), Sense::hover());
        let label_y = slot.top() + label_h * 0.5;
        let caption = format!("{cache_pct:.0}% prompt cache hit");
        let caption_color = p.status_text(p.foreground_extra_muted, p.surface1);
        paint_truncated_text(
            ui.painter(),
            slot.left(),
            label_y,
            width,
            &caption,
            small,
            caption_color,
        );
        let track = Rect::from_min_max(
            Pos2::new(slot.left(), slot.top() + label_h + 2.0),
            Pos2::new(slot.right(), slot.top() + label_h + 2.0 + bar_h),
        );
        ui.painter().rect_filled(track, 2.0, neutral_fill(p));
        paint_segmented_bar(
            ui.painter(),
            track,
            &[
                (cached as f64, p.status_success),
                (input as f64, p.dot_running),
                (output as f64, p.status_merged),
            ],
            2.0,
        );
        let tip = format!(
            "Cached {} · Input {} · Output {}",
            format_tokens(cached),
            format_tokens(input),
            format_tokens(output)
        );
        tooltip(resp, p, &tip, None);
        ui.add_space(6.0);
    }
}

pub fn format_tokens(n: u64) -> String {
    let mut out = String::with_capacity(16);
    let _ = crate::core_services::provider_account().format_tokens(Some(n), &mut out);
    out
}

/// Dollars with as many decimals as say something.
pub fn format_cost(dollars: f64) -> String {
    if dollars < 0.01 { "< $0.01".to_owned() } else { format!("${dollars:.2}") }
}

/// The name of an agent's thinking level in its model's list, or its id.
pub fn thinking_name(providers: &[ProviderSnapshotEntry], agent: &AgentSnapshot) -> Option<String> {
    let id = agent.effective_thinking_option_id.as_ref().or(agent.thinking_option_id.as_ref())?;
    let models = providers.iter().find(|e| e.provider == agent.provider).and_then(|e| e.models.as_ref());
    let option = models
        .into_iter()
        .flatten()
        .filter(|m| agent.model.as_ref() == Some(&m.id))
        .find_map(|m| m.thinking_options.as_ref()?.iter().find(|option| option.id == *id));
    Some(option.map_or_else(|| thinking_label(id), |option| option.label.clone()))
}

// ---------------------------------------------------------------------------
// 4. Sidebar Tasks Summary Card
// ---------------------------------------------------------------------------

enum CardMenuAction {
    OpenBoard,
    ToggleSubagents,
    HideCard,
}

fn attach_card_menu(
    resp: &egui::Response,
    p: &Palette,
    show_subagents: bool,
    menu_action: &mut Option<CardMenuAction>,
) {
    context_menu(resp, |ui| {
        let open = MenuRow {
            icon: Some(Icon::SquareKanban),
            label: "Open Tasks board",
            ..Default::default()
        };
        if menu_row(ui, p, open).clicked() {
            *menu_action = Some(CardMenuAction::OpenBoard);
        }
        let sub = MenuRow {
            icon: Some(Icon::Network),
            label: "Include subagents",
            selected: show_subagents,
            ..Default::default()
        };
        if menu_row(ui, p, sub).clicked() {
            *menu_action = Some(CardMenuAction::ToggleSubagents);
        }
        menu_separator(ui, p);
        let hide = MenuRow {
            icon: Some(Icon::X),
            label: "Hide Tasks card",
            ..Default::default()
        };
        if menu_row(ui, p, hide).clicked() {
            *menu_action = Some(CardMenuAction::HideCard);
        }
    });
}

/// The middle of the capitals of a line of text at `top`, to half a point.
fn capital_middle(top: f32, galley: &egui::Galley, size: f32) -> f32 {
    ((top + first_baseline(galley) - size * 0.3636) * 2.0).round() * 0.5
}

/// Compact Tasks summary card shown at the top of the left sidebar.
pub(crate) fn show_sidebar_tasks_card(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    state.ensure_archived_agents_listed(ui.ctx());
    let show_subagents = recall::<bool>("timeline_tasks/board/subagents").unwrap_or(false);
    let counts = cached_task_counts(state, show_subagents);
    let compact = state.config.density == crate::config::DensityPreset::Compact;

    let pad_x = if compact { 10.0 } else { 12.0 };
    let pad_y = if compact { 8.0 } else { 10.0 };
    let header_h = ui_row(if compact { 20.0 } else { 22.0 });
    let gap_1 = if compact { 6.0 } else { 8.0 };
    let cols_h = ui_row(if compact { 38.0 } else { 44.0 });
    let gap_2 = if compact { 6.0 } else { 8.0 };
    let pills_h = ui_row(if compact { 25.0 } else { 28.0 });
    let card_h = (pad_y * 2.0 + header_h + gap_1 + cols_h + gap_2 + pills_h).ceil();
    let card_w = ui.available_width();
    let (card_rect, card_resp) =
        ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::click());
    let card_resp = card_resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    crate::render_cache::record_widget(&card_resp);

    let on_tasks = state.active_view == crate::state::ActiveView::Tasks;
    let fill = if p.dark { p.surface1 } else { p.surface0 };
    let border = if card_resp.has_focus() {
        p.border_focus
    } else if on_tasks || card_resp.hovered() {
        p.border_accent
    } else {
        p.border
    };
    let card_title_text = plural(counts.total(), "task");
    card_resp.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            true,
            format!("{card_title_text}, open Tasks board"),
        )
    });
    ui.painter().rect(
        card_rect,
        CornerRadius::same(10),
        fill,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );

    let mut open_lane: Option<KanbanLane> = None;
    let mut open_board = false;
    let mut toggle_subagents = false;
    let mut menu_action: Option<CardMenuAction> = None;
    attach_card_menu(&card_resp, p, show_subagents, &mut menu_action);

    let inner = card_rect.shrink2(Vec2::new(pad_x, pad_y));
    let id = ui.scope_id().with("timeline_tasks_sidebar_tasks_card");

    // 1. Header row: "<N> tasks" on left, subagent-hierarchy toggle on right.
    let header_cy = inner.top() + header_h * 0.5;
    let sub_tip = if show_subagents {
        "Hide subagents from task counts"
    } else {
        "Include subagents in task counts"
    };
    let sub_btn = IconButton::new(Icon::Network, sub_tip)
        .small()
        .active(show_subagents)
        .show_at(ui, p, Pos2::new(inner.right() - 12.0, header_cy), id.with("subagents"));
    attach_card_menu(&sub_btn, p, show_subagents, &mut menu_action);
    if sub_btn.clicked() {
        toggle_subagents = true;
    }

    let title_rect = Rect::from_min_max(
        Pos2::new(inner.left(), inner.top()),
        Pos2::new((inner.right() - 28.0).max(inner.left()), inner.top() + header_h),
    );
    let title_resp = ui.interact(title_rect, id.with("title"), Sense::click());
    crate::render_cache::record_widget(&title_resp);
    attach_card_menu(&title_resp, p, show_subagents, &mut menu_action);
    let title_hot = title_resp.hovered() || title_resp.has_focus();
    paint_focus_ring(ui, p, title_rect.expand2(Vec2::new(3.0, 1.0)), &title_resp);
    let title_text = plural(counts.total(), "task");
    let title_font = ui_font(Weight::SemiBold, if compact { 13.5 } else { 14.5 });
    let title_color = if title_hot { p.accent_text() } else { p.foreground };
    paint_truncated_text(
        ui.painter(),
        title_rect.left(),
        header_cy,
        title_rect.width(),
        &title_text,
        title_font,
        title_color,
    );
    title_resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{title_text}, open Tasks board"))
    });
    let keys = state.config.keybindings.display_for(ShortcutAction::OpenTasks);
    if tooltip(title_resp, p, "Open Tasks board", Some(&keys))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
    {
        open_board = true;
    }

    // 2. Middle row: Waiting, Running, Review columns.
    let cols_top = inner.top() + header_h + gap_1;
    let col_gap = 4.0;
    let col_w = ((inner.width() - col_gap * 2.0) / 3.0).max(1.0);
    let mut label_font = ui_font(Weight::Regular, if compact { 11.0 } else { 11.5 });
    let num_font = ui_font(Weight::SemiBold, if compact { 14.5 } else { 16.0 });
    let statuses = [
        (KanbanLane::Waiting, "Waiting", counts.waiting),
        (KanbanLane::Running, "Running", counts.running),
        (KanbanLane::Review, "To review", counts.review),
    ];
    let glyph_w = 9.0;
    let gap = 5.0;
    let max_label_w = (col_w - glyph_w - gap - 4.0).max(0.0);
    // The largest size, up to the usual one, in which each label fits its column.
    let widest = statuses.iter().map(|(_, label, _)| {
        cached_no_wrap_galley(ui.painter(), label, label_font.clone(), p.foreground_muted).size().x
    });
    let widest = widest.fold(1.0, f32::max);
    label_font.size *= (max_label_w / widest).clamp(0.6, 1.0);
    for (idx, (lane, label, count)) in statuses.into_iter().enumerate() {
        let left = inner.left() + idx as f32 * (col_w + col_gap);
        let col_rect = Rect::from_min_size(Pos2::new(left, cols_top), Vec2::new(col_w, cols_h));
        let col_resp = ui.interact(col_rect, id.with(("col", lane.key())), Sense::click());
        crate::render_cache::record_widget(&col_resp);
        attach_card_menu(&col_resp, p, show_subagents, &mut menu_action);
        let hot = col_resp.hovered() || col_resp.has_focus();
        paint_hover(ui, p, col_resp.id, col_rect, CONTROL_RADIUS, hot);
        paint_focus_ring(ui, p, col_rect, &col_resp);
        let row_p = p.in_row_on(hot, fill.blend(hover_fill(p)));

        let y1 = col_rect.top() + col_rect.height() * 0.28;
        let y2 = col_rect.top() + col_rect.height() * 0.72;
        let label_color = if hot { row_p.foreground } else { row_p.foreground_muted };
        let galley = truncated_galley(ui.painter(), label, label_font.clone(), label_color, max_label_w + 1.0);
        let group_w = glyph_w + gap + galley.size().x;
        let start_x = col_rect.center().x - group_w * 0.5;
        let label_top = row_galley_top(ui.painter(), y1, &galley);
        let glyph_c = Pos2::new(start_x + glyph_w * 0.5, capital_middle(label_top, &galley, label_font.size));
        match lane {
            KanbanLane::Waiting => {
                ui.painter().circle_stroke(glyph_c, 3.8, Stroke::new(1.5, row_p.dot_warning));
            }
            KanbanLane::Running => {
                ui.painter().circle_stroke(
                    glyph_c,
                    4.3,
                    Stroke::new(1.2, row_p.dot_running.gamma_multiply(0.55)),
                );
                ui.painter().circle_filled(glyph_c, 2.2, row_p.dot_running);
            }
            KanbanLane::Review => {
                ui.painter().circle_filled(glyph_c, 3.2, row_p.dot_success);
            }
            KanbanLane::Done | KanbanLane::Archived => {}
        }
        ui.painter()
            .galley(Pos2::new(start_x + glyph_w + gap, label_top), galley, label_color);

        paint_cached_text(
            ui.painter(),
            Pos2::new(col_rect.center().x, y2),
            Align2::CENTER_CENTER,
            count.to_string(),
            num_font.clone(),
            row_p.foreground,
        );
        col_resp.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{label}, {count}"))
        });
        let tip = format!("{label}: {count}. Open on Tasks board");
        if tooltip(col_resp, p, &tip, None)
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            open_lane = Some(lane);
        }
    }

    // 3. Bottom row: Done and Archived pill buttons.
    let pills_top = cols_top + cols_h + gap_2;
    let pill_gap = 8.0;
    let pill_w = ((inner.width() - pill_gap) * 0.5).max(1.0);
    let pill_label_font = ui_font(Weight::Regular, if compact { 11.0 } else { 11.5 });
    let pill_num_font = ui_font(Weight::SemiBold, if compact { 12.0 } else { 12.5 });
    let pill_fill = if p.high_contrast { neutral_fill(p) } else if p.dark { p.surface2 } else { p.surface1 };
    let pills = [
        (KanbanLane::Done, Icon::CircleCheck, "Done", counts.done),
        (KanbanLane::Archived, Icon::Archive, "Archived", counts.archived),
    ];
    for (idx, (lane, icon, label, count)) in pills.into_iter().enumerate() {
        let left = inner.left() + idx as f32 * (pill_w + pill_gap);
        let pill_rect = Rect::from_min_size(Pos2::new(left, pills_top), Vec2::new(pill_w, pills_h));
        let pill_resp = ui.interact(pill_rect, id.with(("pill", lane.key())), Sense::click());
        crate::render_cache::record_widget(&pill_resp);
        attach_card_menu(&pill_resp, p, show_subagents, &mut menu_action);
        let hot = pill_resp.hovered() || pill_resp.has_focus();
        let pill_radius = CornerRadius::same(8);
        let pill_border = if pill_resp.has_focus() {
            p.border_focus
        } else if hot {
            p.border_accent
        } else {
            p.border
        };
        ui.painter().rect(
            pill_rect,
            pill_radius,
            pill_fill,
            Stroke::new(1.0, pill_border),
            StrokeKind::Inside,
        );
        paint_hover(ui, p, pill_resp.id, pill_rect.shrink(1.0), pill_radius, hot);
        let row_p = p.in_row_on(hot, pill_fill.blend(hover_fill(p)));
        let pill_icon_tint = if lane == KanbanLane::Done {
            row_p.dot_success
        } else {
            row_p.foreground_muted
        };

        let cy = pill_rect.center().y;
        let icon_size = if compact { 12.0 } else { 13.0 };
        let gap_a = 4.0;
        let gap_b = 5.0;
        let count_text = count.to_string();
        let count_galley =
            cached_no_wrap_galley(ui.painter(), &count_text, pill_num_font.clone(), row_p.foreground);
        let count_w = count_galley.size().x;
        let max_label_w = (pill_w - 10.0 - icon_size - gap_a - gap_b - count_w).max(0.0);
        let label_color = if hot { row_p.foreground } else { row_p.foreground_muted };
        let label_galley = (max_label_w >= 18.0).then(|| {
            truncated_galley(ui.painter(), label, pill_label_font.clone(), label_color, max_label_w)
        });
        let label_w = label_galley.as_ref().map_or(0.0, |g| g.size().x);
        let show_label = label_w > 0.0;
        let total_w = if show_label {
            icon_size + gap_a + label_w + gap_b + count_w
        } else {
            icon_size + gap_b + count_w
        };
        let mut x = (pill_rect.center().x - total_w * 0.5).max(pill_rect.left() + 4.0);
        let count_top = row_galley_top(ui.painter(), cy, &count_galley);
        let middle = capital_middle(count_top, &count_galley, pill_num_font.size);
        paint_icon(ui, icon, Pos2::new(x + icon_size * 0.5, middle), icon_size, pill_icon_tint);
        x += icon_size;
        if let Some(label_galley) = label_galley.filter(|_| show_label) {
            x += gap_a;
            let top = row_galley_top(ui.painter(), cy, &label_galley);
            ui.painter().galley(Pos2::new(x, top), label_galley, label_color);
            x += label_w + gap_b;
        } else {
            x += gap_b;
        }
        ui.painter().galley(Pos2::new(x, count_top), count_galley, row_p.foreground);

        pill_resp.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{label}, {count}"))
        });
        let tip = if lane == KanbanLane::Archived {
            format!("Archived: {count}. Open Archived lane on Tasks board")
        } else {
            format!("{label}: {count}. Open on Tasks board")
        };
        if tooltip(pill_resp, p, &tip, None)
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            open_lane = Some(lane);
        }
    }

    match menu_action {
        Some(CardMenuAction::OpenBoard) => open_board = true,
        Some(CardMenuAction::ToggleSubagents) => toggle_subagents = true,
        Some(CardMenuAction::HideCard) => {
            state.config.timeline_tasks.sidebar_tasks_card = false;
            state.config.save();
            state.changes.pane(crate::pane::Pane::Sidebar);
            ui.ctx().request_repaint();
            return;
        }
        None => {}
    }

    if toggle_subagents {
        remember_flag("timeline_tasks/board/subagents", !show_subagents);
        state.changes.pane(crate::pane::Pane::Sidebar);
        ui.ctx().request_repaint();
    } else if let Some(lane) = open_lane {
        open_board_lane(state, lane);
    } else if open_board || card_resp.clicked() {
        state.open_view(crate::state::ActiveView::Tasks);
    }
}

/// The surface of a task card.
fn card_fill(p: &Palette) -> Color32 {
    if p.dark { p.surface2 } else { p.surface0 }
}

/// Quiet text on a task card: time, provider, model and context.
fn card_faint(p: &Palette) -> Color32 {
    p.status_text(p.foreground_extra_muted, card_fill(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{ThemeKind, contrast};
    use crate::ui::tests::test_ctx_and_state;

    #[test]
    fn copy_payload_borrows_the_first_nonblank_result() {
        let detail = ToolCallDetail {
            unified_diff: Some(" \n".into()),
            output: Some("result\n".repeat(65_536)),
            command: Some("command".into()),
            ..Default::default()
        };
        let text = tool_copy_text(Some(&detail), Some("error"));
        assert!(std::ptr::eq(text, detail.output.as_deref().unwrap()));
        assert_eq!(tool_copy_text(None, Some("error")), "error");
        assert_eq!(tool_copy_text(None, None), "");
    }

    #[test]
    fn lane_pills_stay_inside_a_narrow_page() {
        let (ctx, state) = test_ctx_and_state();
        let lanes = std::array::from_fn(|_| vec!["agent".to_owned(); 12]);
        let mut taken = Rect::NOTHING;
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let column = Rect::from_min_size(ui.max_rect().min, Vec2::new(260.0, 400.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| {
                show_board_telemetry(
                    ui,
                    0.0,
                    &state.palette,
                    &lanes,
                    &KanbanLane::ACTIVE,
                    &mut String::new(),
                    &mut String::new(),
                );
                taken = ui.min_rect();
            });
        });
        out.textures_delta.clear();
        assert!(taken.width() <= 260.0, "{taken:?}");
    }

    #[test]
    fn extracts_shell_programs_through_wrappers_and_runners() {
        assert_eq!(
            extract_shell_program("cd /home/dev/app && cargo test --release").as_deref(),
            Some("cargo")
        );
        assert_eq!(
            extract_shell_program("FOO=1 sudo env -u BAR python3.12 script.py").as_deref(),
            Some("python")
        );
        assert_eq!(
            extract_shell_program("npx playwright test").as_deref(),
            Some("playwright")
        );
        assert_eq!(
            extract_shell_program("git status -s").as_deref(),
            Some("git")
        );
    }

    #[test]
    fn an_unlisted_thinking_level_reads_like_a_name() {
        let agent = AgentSnapshot { thinking_option_id: Some("high".into()), ..Default::default() };
        assert_eq!(thinking_name(&[], &agent).as_deref(), Some("High"));
        assert_eq!(thinking_name(&[], &AgentSnapshot::default()), None);
    }

    #[test]
    fn the_header_of_a_failed_call_shows_a_cross_like_its_row() {
        let (ctx, state) = test_ctx_and_state();
        egui_extras::install_image_loaders(&ctx);
        fastframe_icons::install::<Icon>(&ctx);
        let p = &state.palette;
        let marks = |error: Option<&str>| {
            let call = call_state("completed", error);
            let mut out = ctx.run_ui(Default::default(), |ui| {
                let header = DetailsHeader { icon: Some(Icon::Search), call, title: "Search", ..Default::default() };
                details_header(ui, p, header, 0.0);
            });
            out.textures_delta.clear();
            let danger = |shape: &&egui::epaint::ClippedShape| match &shape.shape {
                egui::Shape::Mesh(mesh) => mesh.vertices.iter().any(|v| v.color == p.status_danger),
                egui::Shape::Rect(rect) => rect.fill == p.status_danger,
                _ => false,
            };
            out.shapes.iter().filter(danger).count()
        };
        assert_eq!((marks(None), marks(Some("Exit code 1"))), (0, 1));
    }

    #[test]
    fn task_details_fit_the_width_they_get() {
        let (ctx, state) = test_ctx_and_state();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            ui.set_max_width(320.0);
            show_task_details(ui, &state, &state.palette, "agent-0");
            // A panel takes the width of its content, so it would grow with every frame.
            assert_eq!(ui.min_rect().width(), 320.0);
        });
        out.textures_delta.clear();
    }

    #[test]
    fn a_cost_below_a_cent_is_not_zero() {
        assert_eq!(format_cost(0.004), "< $0.01");
        assert_eq!(format_cost(1.284), "$1.28");
    }

    #[test]
    fn formats_token_counts_compactly() {
        assert_eq!(format_tokens(512), "512");
        assert_eq!(format_tokens(2_000), "2k");
        assert_eq!(format_tokens(12_400), "12.4k");
        assert_eq!(format_tokens(235_370), "235k");
        assert_eq!(format_tokens(999_700), "1M");
        assert_eq!(format_tokens(1_250_000), "1.2M");
    }

    #[test]
    fn context_bar_color_escalates_with_utilization() {
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        assert_eq!(context_bar_color(0.72, &p), p.meter());
        assert_eq!(context_bar_color(0.75, &p), p.dot_warning);
        assert_eq!(context_bar_color(0.95, &p), p.dot_danger);
        let claude = Palette::for_theme(crate::theme::ThemeKind::Claude);
        assert_ne!(context_bar_color(0.4, &claude), claude.accent_bright, "it would read as a warning");
    }

    #[test]
    fn board_cost_reuses_only_live_entries_in_the_same_lanes() {
        let (ctx, mut state) = test_ctx_and_state();
        let usage = |cost| Some(crate::protocol::AgentUsage { total_cost_usd: Some(cost), ..Default::default() });
        let entry = |id: &str, cost| AgentEntry::from_snapshot(AgentSnapshot {
            id: id.into(),
            provider: "codex".into(),
            last_usage: usage(cost),
            ..Default::default()
        }, None);
        for i in 0..256 {
            let id = format!("card-{i}");
            state.agents.insert(id.clone(), entry(&id, 0.25));
        }
        state.agents.insert("refund".into(), entry("refund", -1.0));
        state.graph.add_archived([entry("old", 1.0)]);
        let frame = |state: &mut AppState| {
            ctx.run_ui(Default::default(), |ui| show_kanban_tasks_board(ui, state)).textures_delta.clear();
            KANBAN_CACHE.with_borrow_mut(|cache| {
                let fresh: f64 = cache.lanes.iter().flatten()
                    .filter_map(|id| state.graph.entry(&state.agents, id)?.snapshot.last_usage.as_ref()?.total_cost_usd)
                    .filter(|&cost| cost > 0.0)
                    .sum();
                assert_eq!(cache.total_cost(state), fresh);
                (fresh, cache.cost_lookups)
            })
        };
        assert_eq!(frame(&mut state), (64.0, 258));
        assert_eq!(frame(&mut state), (64.0, 258));
        state.agents.get_mut("agent-0").unwrap().snapshot.last_usage = usage(4.0);
        assert_eq!(frame(&mut state), (68.0, 516));
        remember("timeline_tasks/board/provider", "codex");
        assert_eq!(frame(&mut state), (64.0, 773));
        remember("timeline_tasks/board/archived", true);
        assert_eq!(frame(&mut state).0, 65.0);
        state.graph.archived.get_mut("old").unwrap().snapshot.last_usage = usage(2.0);
        assert_eq!(frame(&mut state).0, 66.0);
    }

    #[test]
    fn a_first_look_at_a_long_board_lays_out_what_is_in_view_and_soon_knows_the_rest() {
        const AGENTS: usize = 240;
        let (ctx, mut state) = test_ctx_and_state();
        for i in 0..AGENTS {
            let mut entry = state.agents["agent-0"].clone();
            entry.snapshot.id = format!("card-{i}");
            entry.snapshot.title = Some(format!("Card {i} {}", "with a long title ".repeat(i % 5)));
            entry.snapshot.status = if i % 3 == 0 { "running" } else { "idle" }.into();
            state.agents.insert(entry.snapshot.id.clone(), entry);
        }
        state.rebuild_sorted_agents();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0))),
            ..Default::default()
        };
        let mut frame = || {
            ctx.run_ui(input.clone(), |ui| show_kanban_tasks_board(ui, &mut state)).textures_delta.clear();
            KANBAN_CACHE.with_borrow(|cache| {
                let is_known = |lane: usize| cache.lane_tops[lane].len() == cache.lane_heights[lane].len() + 1;
                let is_done = (0..4).all(|lane| cache.lane_heights[lane].is_empty() || is_known(lane));
                (cache.card_heights.len(), is_done)
            })
        };
        let (first, is_done) = frame();
        assert!(first > 0 && first < 60 && !is_done, "{first} cards laid out in the first frame");
        let mut before = first;
        for _ in 0..AGENTS {
            let (now, is_done) = frame();
            // Other lanes and passes of a frame count too.
            assert!(now - before <= 4 * UNSEEN_CARDS * 2, "{} cards laid out in one frame", now - before);
            before = now;
            if is_done {
                break;
            }
        }
        assert!(before >= AGENTS, "only {before} cards were measured");
    }

    #[test]
    fn cards_show_the_command_and_the_whole_error() {
        let (ctx, mut state) = test_ctx_and_state();
        let entry = state.agents.get_mut("agent-0").expect("agent");
        entry.snapshot.status = "idle".into();
        entry.snapshot.pending_permissions = Some(vec![serde_json::from_value(serde_json::json!({
            "id": "p", "name": "Bash", "kind": "tool", "title": "Run database migration",
            "detail": { "type": "shell", "command": "psql -f migrations/042.sql" },
        }))
        .expect("request")]);
        let error = format!("The provider closed the stream: {}the cause", "529 overloaded ".repeat(4));
        let mut failed = state.agents["agent-0"].clone();
        failed.snapshot.id = "agent-1".into();
        failed.snapshot.status = "error".into();
        failed.snapshot.pending_permissions = None;
        failed.snapshot.last_error = Some(error.clone());
        state.agents.insert("agent-1".into(), failed);
        state.rebuild_sorted_agents();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0))),
            ..Default::default()
        };
        let mut galleys = Vec::new();
        for _ in 0..3 {
            let mut out = ctx.run_ui(input.clone(), |ui| show_kanban_tasks_board(ui, &mut state));
            out.textures_delta.clear();
            galleys = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.clone()),
                    _ => None,
                })
                .collect();
        }
        let find = |text: &str| galleys.iter().find(|galley| galley.text() == text);
        assert!(find("psql -f migrations/042.sql").is_some(), "no command");
        let shown = find(&error).expect("no error");
        assert!(shown.rows.len() > 1 && shown.rows.len() <= 3 && !shown.elided, "{}", shown.rows.len());
    }

    #[test]
    fn answer_buttons_stay_inside_a_narrow_card() {
        let (ctx, mut state) = test_ctx_and_state();
        ctx.set_fonts(crate::theme::fonts_of(false));
        state.agents.get_mut("agent-0").expect("agent").snapshot.status = "idle".into();
        for theme in [ThemeKind::Light, ThemeKind::WinXp] {
            let p = Palette::for_theme(theme);
            for label in ["Allow once", "Allow for this session"] {
                let request = serde_json::json!({
                    "id": "p", "name": "Bash", "kind": "tool", "title": "Run database migration",
                    "detail": { "type": "shell", "command": "psql -f migrations/042.sql" },
                    "actions": [{ "id": "a", "label": label, "behavior": "allow" }],
                });
                let request = serde_json::from_value(request).expect("request");
                state.agents.get_mut("agent-0").expect("agent").snapshot.pending_permissions = Some(vec![request]);
                let mut card = Rect::NOTHING;
                let mut out = ctx.run_ui(Default::default(), |ui| {
                    card = task_card(ui, &state, &p, "agent-0", KanbanLane::Waiting, 182.0, false, 0).0;
                });
                out.textures_delta.clear();
                for wanted in [label, "Deny"] {
                    let text = out.shapes.iter().find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.text() == wanted => Some(text.visual_bounding_rect()),
                        _ => None,
                    });
                    let text = text.unwrap_or_else(|| panic!("no {wanted}"));
                    let is_inside = card.left() + 16.0 < text.left() && text.right() < card.right() - 16.0;
                    let is_above_foot = text.bottom() < card.bottom() - 24.0;
                    assert!(is_inside && is_above_foot, "{theme:?} {wanted}: {text:?} in {card:?}");
                }
            }
        }
    }

    #[test]
    fn token_meters_fit_inside_task_details_width() {
        let (ctx, mut state) = test_ctx_and_state();
        if let Some(entry) = state.agents.get_mut("agent-0") {
            entry.snapshot.last_usage = Some(crate::protocol::AgentUsage {
                input_tokens: Some(40_000),
                cache_read_input_tokens: Some(120_000),
                output_tokens: Some(12_000),
                context_window_used_tokens: Some(160_000),
                context_window_max_tokens: Some(200_000),
                total_cost_usd: Some(0.42),
                ..Default::default()
            });
        }
        let mut out = ctx.run_ui(Default::default(), |ui| {
            ui.set_max_width(320.0);
            show_task_details(ui, &state, &state.palette, "agent-0");
            assert_eq!(ui.min_rect().width(), 320.0);
        });
        out.textures_delta.clear();
        assert!(out.shapes.iter().any(|s| matches!(
            &s.shape,
            egui::Shape::Text(t) if t.galley.text() == "80% context"
        )));
        assert!(out.shapes.iter().any(|s| matches!(
            &s.shape,
            egui::Shape::Text(t) if t.galley.text() == "75% prompt cache hit"
        )));
    }

    #[test]
    fn task_counts_and_cache_follow_every_key_input() {
        let (_, mut state) = test_ctx_and_state();
        state.agents.clear();
        let make = |id: &str, status: &str, requires_attention: bool, parent: Option<&str>| {
            let mut snap = AgentSnapshot {
                id: id.into(),
                status: status.into(),
                requires_attention: Some(requires_attention),
                ..Default::default()
            };
            if let Some(p) = parent {
                snap.labels = Some(BTreeMap::from([(
                    crate::subagents::PARENT_LABEL.to_owned(),
                    p.to_owned(),
                )]));
            }
            if status == "waiting" {
                snap.status = "running".into();
                snap.pending_permissions = Some(vec![crate::protocol::AgentPermissionRequest {
                    id: "req-1".into(),
                    kind: "tool".into(),
                    ..Default::default()
                }]);
            }
            AgentEntry::from_snapshot(snap, None)
        };
        state.agents.insert("w".into(), make("w", "waiting", false, None));
        state.agents.insert("r".into(), make("r", "running", false, None));
        state.agents.insert("rev".into(), make("rev", "idle", true, None));
        state.agents.insert("d".into(), make("d", "idle", false, None));
        state.agents.insert("sub".into(), make("sub", "running", false, Some("r")));
        let mut arch_top = make("a1", "idle", false, None);
        arch_top.snapshot.archived_at = Some("2026-12-28T00:00:00Z".into());
        let mut arch_sub = make("a2", "idle", false, Some("r"));
        arch_sub.snapshot.archived_at = Some("2026-12-28T00:00:00Z".into());
        state.graph.add_archived([arch_top, arch_sub]);
        state.agents_version = state.agents_version.wrapping_add(1);

        let top_only = cached_task_counts(&state, false);
        assert_eq!(
            top_only,
            TaskCounts { waiting: 1, running: 1, review: 1, done: 1, archived: 1 }
        );
        assert_eq!(top_only.total(), 5);

        let hits_before = TASK_COUNTS_CACHE.with(|c| c.borrow().hits);
        assert_eq!(cached_task_counts(&state, false), top_only);
        assert_eq!(TASK_COUNTS_CACHE.with(|c| c.borrow().hits), hits_before + 1);

        let with_subs = cached_task_counts(&state, true);
        assert_eq!(with_subs, compute_task_counts(&state, true));
        assert_eq!(
            with_subs,
            TaskCounts { waiting: 1, running: 2, review: 1, done: 1, archived: 2 }
        );
        assert_eq!(with_subs.total(), 7);

        let mut arch_more = make("a3", "idle", false, None);
        arch_more.snapshot.archived_at = Some("2026-12-29T00:00:00Z".into());
        state.graph.add_archived([arch_more]);
        assert_eq!(cached_task_counts(&state, false), compute_task_counts(&state, false));
        assert_eq!(cached_task_counts(&state, false).archived, 2);

        if let Some(entry) = state.agents.get_mut("d") {
            entry.snapshot.status = "running".into();
        }
        state.agents_version = state.agents_version.wrapping_add(1);
        assert_eq!(cached_task_counts(&state, false), compute_task_counts(&state, false));
        assert_eq!(cached_task_counts(&state, false).running, 2);

        state.config.list_subagents = !state.config.list_subagents;
        assert_eq!(cached_task_counts(&state, false), compute_task_counts(&state, false));
    }

    #[test]
    fn sidebar_tasks_card_fits_narrow_and_default_widths() {
        let (ctx, mut state) = test_ctx_and_state();
        egui_extras::install_image_loaders(&ctx);
        fastframe_icons::install::<Icon>(&ctx);
        let mut arch = AgentEntry::from_snapshot(
            AgentSnapshot {
                id: "archived-1".into(),
                title: Some("Old job".into()),
                archived_at: Some("2026-12-28T00:00:00Z".into()),
                ..Default::default()
            },
            None,
        );
        arch.snapshot.status = "idle".into();
        state.graph.add_archived([arch]);

        for width in [204.0_f32, 264.0] {
            let mut taken = Rect::NOTHING;
            let mut out = ctx.run_ui(Default::default(), |ui| {
                let slot = Rect::from_min_size(ui.max_rect().min, Vec2::new(width, 300.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(slot), |ui| {
                    let p = state.palette;
                    show_sidebar_tasks_card(ui, &mut state, &p);
                    taken = ui.min_rect();
                });
            });
            out.textures_delta.clear();
            assert!(taken.width() <= width + 0.5, "width {width}: {taken:?}");
            assert!(out.shapes.iter().any(|s| matches!(
                &s.shape,
                egui::Shape::Text(t) if t.galley.text().contains("task")
            )));
            for label in ["Waiting", "Running", "To review"] {
                let is_whole = |s: &egui::epaint::ClippedShape| {
                    matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label && !t.galley.elided)
                };
                assert!(out.shapes.iter().any(is_whole), "{label} at {width}");
            }
        }
    }

    #[test]
    fn archived_task_card_and_details_render_without_live_agent() {
        let (ctx, mut state) = test_ctx_and_state();
        egui_extras::install_image_loaders(&ctx);
        fastframe_icons::install::<Icon>(&ctx);
        let entry = AgentEntry::from_snapshot(
            AgentSnapshot {
                id: "arch-only".into(),
                title: Some("Completed cleanup".into()),
                provider: "claude".into(),
                status: "idle".into(),
                archived_at: Some("2026-12-28T00:00:00Z".into()),
                ..Default::default()
            },
            None,
        );
        state.graph.add_archived([entry]);

        let mut out = ctx.run_ui(Default::default(), |ui| {
            let p = state.palette;
            let (rect, _) = task_card(ui, &state, &p, "arch-only", KanbanLane::Archived, 260.0, false, 0);
            assert!(rect.height() > 0.0);
            ui.set_max_width(320.0);
            show_task_details(ui, &state, &p, "arch-only");
        });
        out.textures_delta.clear();
        assert!(out.shapes.iter().any(|s| matches!(
            &s.shape,
            egui::Shape::Text(t) if t.galley.text() == "Archived task"
        )));
    }

    #[test]
    fn quiet_card_text_meets_aa_in_every_theme() {
        for theme in ThemeKind::ALL {
            let p = Palette::for_theme(theme);
            assert!(contrast(card_faint(&p), card_fill(&p)) >= 4.5, "{theme:?}");
        }
    }

    #[test]
    fn block_details_panel_shows_formatted_raw_toggle_and_renders_rich_tool_call() {
        let (ctx, mut state) = test_ctx_and_state();
        egui_extras::install_image_loaders(&ctx);
        fastframe_icons::install::<Icon>(&ctx);
        state.selected_agent_id = Some("agent-0".into());
        state.config.builtin_plugin_uis.enabled = true;
        state.config.timeline_tasks.enabled = true;
        state.config.timeline_tasks.block_details_panel = true;
        let row = TimelineRow {
            id: 42,
            time: "12:00".into(),
            ts_secs: Some(1_700_000_000),
            turn_id: None,
            turn_metrics: Vec::new(),
            last_height: 0.0,
            kind: TimelineRowKind::ToolCall {
                call_id: "call-42".into(),
                name: "Send message".into(),
                status: "completed".into(),
                summary: "Steer agent".into(),
                detail: Some(Box::new(ToolCallDetail {
                    kind: "mcp".into(),
                    input: Some(crate::protocol::ToolInput::from(serde_json::json!({
                        "agentId": "02bf6cbf-e334-49a8-b088-4bc77f818ab8",
                        "prompt": "Check **ANY** files in `maci0/paseo`"
                    }))),
                    output: Some(r#"{"success":true,"disposition":"steered"}"#.into()),
                    ..Default::default()
                })),
                error: None,
                timing: Default::default(),
                diff_stats: (0, 0),
                expanded: false,
            },
        };
        state
            .timelines
            .entry("agent-0".into())
            .or_insert_with(|| crate::state::AgentTimeline::new("agent-0"))
            .rows
            .push(row);
        state.block_details = Some(BlockDetailsTarget::Row {
            agent_id: "agent-0".into(),
            row_id: 42,
            from: None,
        });
        remember(DETAILS_RAW_KEY, false);

        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| show_block_details_panel(ui, &mut state));
        out.textures_delta.clear();
        let texts: Vec<&str> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"Formatted"), "{texts:?}");
        assert!(texts.contains(&"Raw"), "{texts:?}");
        assert!(texts.contains(&"Input"), "{texts:?}");
        assert!(texts.contains(&"Output"), "{texts:?}");
        assert!(texts.contains(&"JSON"), "{texts:?}");
    }

    #[test]
    fn hexu_and_paseo_tool_icons_resolve_for_shell_and_mcp() {
        let hexu_shell = ToolCallDetail {
            kind: "shell".into(),
            command: Some("hexu status".into()),
            ..Default::default()
        };
        let paseo_shell = ToolCallDetail {
            kind: "shell".into(),
            command: Some("paseo status".into()),
            ..Default::default()
        };
        assert_eq!(resolve_tool_icon("Bash", Some(&hexu_shell)), Some(Icon::Sparkles));
        assert_eq!(resolve_tool_icon("Bash", Some(&paseo_shell)), Some(Icon::Sparkles));
        assert_eq!(resolve_tool_icon("mcp__hexu__list_agents", None), Some(Icon::Sparkles));
        assert_eq!(resolve_tool_icon("mcp__paseo__list_agents", None), Some(Icon::Sparkles));
    }

    #[test]
    fn kanban_cache_hits_invalidates_all_keys_and_bounds_card_heights() {
        let (ctx, mut state) = test_ctx_and_state();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
            ..Default::default()
        };
        let run = |state: &mut AppState| {
            ctx.run_ui(input.clone(), |ui| show_kanban_tasks_board(ui, state))
                .textures_delta
                .clear();
            KANBAN_CACHE.with_borrow(|cache| (cache.hits, cache.misses, cache.card_heights.len()))
        };

        let (_, misses_1, _) = run(&mut state);
        let (hits_2, misses_2, _) = run(&mut state);
        assert!(hits_2 >= 1 && misses_2 == misses_1, "second frame should hit KanbanCache");

        // In-place snapshot mutation bumps agents.revision() and must invalidate KanbanCache.
        state.agents.get_mut("agent-0").unwrap().snapshot.status = "running".into();
        let (_, misses_3, _) = run(&mut state);
        assert!(misses_3 > misses_2, "agents.revision() must invalidate KanbanCache");

        // Provider subagent updates bump provider_subagents_version and must invalidate both caches.
        let counts_hits_before = TASK_COUNTS_CACHE.with_borrow(|c| c.misses);
        let _ = cached_task_counts(&state, false);
        state.provider_subagents_version = state.provider_subagents_version.wrapping_add(1);
        let _ = cached_task_counts(&state, false);
        assert!(
            TASK_COUNTS_CACHE.with_borrow(|c| c.misses) > counts_hits_before,
            "provider_subagents_version must invalidate TaskCountsCache"
        );
        let (_, misses_4, _) = run(&mut state);
        assert!(misses_4 > misses_3, "provider_subagents_version must invalidate KanbanCache");

        // Card height cache stays bounded even after many stale entries accumulate.
        KANBAN_CACHE.with_borrow_mut(|cache| {
            for i in 0..(MAX_CARD_HEIGHTS + 128) {
                cache.card_heights.insert(format!("stale-{i}"), (260, 0, 96.0));
            }
            cache.bound_card_heights();
            assert!(cache.card_heights.len() <= MAX_CARD_HEIGHTS);
        });
    }

    #[test]
    fn stop_agent_shortcut_asks_confirmation_before_cancelling() {
        let (ctx, mut state) = test_ctx_and_state();
        egui_extras::install_image_loaders(&ctx);
        fastframe_icons::install::<Icon>(&ctx);
        state.agents.get_mut("agent-0").unwrap().snapshot.status = "running".into();
        state.rebuild_sorted_agents();
        remember(SELECTED_KEY, Some("agent-0".to_owned()));

        let press_s = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
            events: vec![egui::Event::Key {
                key: Key::S,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        };
        let mut out = ctx.run_ui(press_s, |ui| show_kanban_tasks_board(ui, &mut state));
        out.textures_delta.clear();
        let texts: Vec<&str> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.starts_with("Stop “") && t.ends_with("”?")),
            "expected stop confirmation dialog, got {texts:?}"
        );
        assert!(texts.contains(&"Cancel"), "expected Cancel button in stop dialog");

        // Escape dismisses the stop confirmation dialog cleanly.
        let press_esc = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
            events: vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        };
        let mut out = ctx.run_ui(press_esc, |ui| show_kanban_tasks_board(ui, &mut state));
        out.textures_delta.clear();
        let still_open = out.shapes.iter().any(|s| matches!(
            &s.shape,
            egui::Shape::Text(t) if t.galley.text().starts_with("Stop “")
        ));
        assert!(!still_open, "Escape should dismiss stop confirmation dialog");
        remember(SELECTED_KEY, None::<String>);
    }

    #[test]
    fn narrow_task_details_stacks_actions_without_overflowing_width() {
        let (ctx, mut state) = test_ctx_and_state();
        egui_extras::install_image_loaders(&ctx);
        fastframe_icons::install::<Icon>(&ctx);
        let entry = state.agents.get_mut("agent-0").unwrap();
        entry.snapshot.status = "running".into();
        entry.snapshot.requires_attention = Some(true);
        let mut out = ctx.run_ui(Default::default(), |ui| {
            ui.set_max_width(280.0);
            show_task_details(ui, &state, &state.palette, "agent-0");
            assert_eq!(ui.min_rect().width(), 280.0);
        });
        out.textures_delta.clear();
        assert!(out.shapes.iter().any(|s| matches!(
            &s.shape,
            egui::Shape::Text(t) if t.galley.text() == "Open conversation"
        )));
    }

    #[test]
    fn work_card_details_virtualizes_long_list_and_shows_empty_filter_state() {
        let (ctx, mut state) = test_ctx_and_state();
        egui_extras::install_image_loaders(&ctx);
        fastframe_icons::install::<Icon>(&ctx);
        let mut row_ids = Vec::with_capacity(120);
        let tl = state
            .timelines
            .entry("agent-0".into())
            .or_insert_with(|| crate::state::AgentTimeline::new("agent-0"));
        for i in 1..=120u64 {
            row_ids.push(i);
            tl.rows.push(TimelineRow {
                id: i,
                time: "12:00".into(),
                ts_secs: Some(1_700_000_000 + i as i64),
                turn_id: None,
                turn_metrics: Vec::new(),
                last_height: 0.0,
                kind: TimelineRowKind::ToolCall {
                    call_id: format!("call-{i}"),
                    name: format!("Read #{i}"),
                    status: "completed".into(),
                    summary: format!("src/file_{i}.rs"),
                    detail: Some(Box::new(ToolCallDetail {
                        kind: "read".into(),
                        file_path: Some(format!("src/file_{i}.rs")),
                        ..Default::default()
                    })),
                    error: None,
                    timing: Default::default(),
                    diff_stats: (0, 0),
                    expanded: false,
                },
            });
        }
        let target = BlockDetailsTarget::WorkCard {
            agent_id: "agent-0".into(),
            row_ids: row_ids.clone(),
            filter: WorkFilter::All,
        };
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 320.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input.clone(), |ui| {
            let p = state.palette;
            show_card_details(ui, &state, &p, &target, &row_ids, WorkFilter::All);
        });
        out.textures_delta.clear();
        let rendered_rows = out
            .shapes
            .iter()
            .filter(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().starts_with("Read #")))
            .count();
        assert!(
            rendered_rows > 0 && rendered_rows < 30,
            "expected virtualized rows, got {rendered_rows}"
        );

        let empty_target = BlockDetailsTarget::WorkCard {
            agent_id: "agent-0".into(),
            row_ids: row_ids.clone(),
            filter: WorkFilter::Failed,
        };
        let mut out = ctx.run_ui(input, |ui| {
            let p = state.palette;
            show_card_details(ui, &state, &p, &empty_target, &row_ids, WorkFilter::Failed);
        });
        out.textures_delta.clear();
        assert!(out.shapes.iter().any(|s| matches!(
            &s.shape,
            egui::Shape::Text(t) if t.galley.text() == "No matching tool calls."
        )));
    }

    #[test]
    fn block_details_narrow_toolbar_stacks_and_gates_shortcuts() {
        let (ctx, mut state) = test_ctx_and_state();
        egui_extras::install_image_loaders(&ctx);
        fastframe_icons::install::<Icon>(&ctx);
        state.selected_agent_id = Some("agent-0".into());
        state.config.builtin_plugin_uis.enabled = true;
        state.config.timeline_tasks.enabled = true;
        state.config.timeline_tasks.block_details_panel = true;
        state.config.timeline_tasks.details_zoom_percent = 100;

        // Running tool call on an idle agent must not spin; on a live agent it does.
        assert_eq!(call_state_for_agent("in_progress", None, false), (false, false));
        assert_eq!(call_state_for_agent("in_progress", None, true), (true, false));
        let error_row = TimelineRow {
            id: 7,
            time: "12:00".into(),
            ts_secs: Some(1_700_000_000),
            turn_id: None,
            turn_metrics: Vec::new(),
            last_height: 0.0,
            kind: TimelineRowKind::ToolCall {
                call_id: "c7".into(),
                name: "Shell".into(),
                status: "error".into(),
                summary: "cargo check".into(),
                detail: Some(Box::new(ToolCallDetail {
                    kind: "shell".into(),
                    command: Some("cargo check".into()),
                    ..Default::default()
                })),
                error: None,
                timing: Default::default(),
                diff_stats: (0, 0),
                expanded: false,
            },
        };
        assert!(WorkFilter::Failed.matches(&error_row));

        // WorkCard must ignore zoom shortcuts (it has no zoom controls).
        state.block_details = Some(BlockDetailsTarget::WorkCard {
            agent_id: "agent-0".into(),
            row_ids: vec![7],
            filter: WorkFilter::All,
        });
        let shift_plus = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 500.0))),
            events: vec![egui::Event::Key {
                key: Key::Plus,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::SHIFT,
            }],
            ..Default::default()
        };
        ctx.run_ui(shift_plus.clone(), |ui| show_block_details_panel(ui, &mut state))
            .textures_delta
            .clear();
        assert_eq!(state.config.timeline_tasks.details_zoom_percent, 100);

        // Missing row closes the details panel cleanly instead of leaving a blank pane.
        state.block_details = Some(BlockDetailsTarget::Row {
            agent_id: "agent-0".into(),
            row_id: 9999,
            from: None,
        });
        ctx.run_ui(Default::default(), |ui| show_block_details_panel(ui, &mut state))
            .textures_delta
            .clear();
        assert!(state.block_details.is_none());

        // Shift+Plus zooms in on an open Row target, and narrow details_tools stacks cleanly.
        state
            .timelines
            .entry("agent-0".into())
            .or_insert_with(|| crate::state::AgentTimeline::new("agent-0"))
            .rows
            .push(error_row);
        state.block_details = Some(BlockDetailsTarget::Row {
            agent_id: "agent-0".into(),
            row_id: 7,
            from: None,
        });
        ctx.run_ui(shift_plus, |ui| show_block_details_panel(ui, &mut state))
            .textures_delta
            .clear();
        assert_eq!(state.config.timeline_tasks.details_zoom_percent, 110);

        let mut out = ctx.run_ui(Default::default(), |ui| {
            let slot = Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 200.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(slot), |ui| {
                let p = state.palette;
                details_tools(
                    ui,
                    &p,
                    Some(1.0),
                    Some(true),
                    true,
                    |ui| {
                        let _ = segmented_control(ui, &p, &[(false, "Formatted"), (true, "Raw")], false);
                    },
                    |_| None,
                );
            });
        });
        out.textures_delta.clear();
        let rect_of = |label: &str| {
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => Some(t.visual_bounding_rect()),
                _ => None,
            })
        };
        let raw_rect = rect_of("Raw").expect("Raw segment should render");
        let pct_rect = rect_of("100%").expect("zoom percent should render");
        assert!(raw_rect.right() <= 260.0, "Raw clipped: {raw_rect:?}");
        assert!(pct_rect.top() > raw_rect.bottom(), "expected stacked rows: {raw_rect:?} vs {pct_rect:?}");
    }

    #[test]
    fn kanban_filtered_empty_state_shows_clear_filter_and_narrow_telemetry_wraps_cost() {
        let (ctx, mut state) = test_ctx_and_state();
        egui_extras::install_image_loaders(&ctx);
        fastframe_icons::install::<Icon>(&ctx);
        remember("timeline_tasks/board/filter", "definitely-no-agent-matches-this");
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| show_kanban_tasks_board(ui, &mut state));
        out.textures_delta.clear();
        assert!(out.shapes.iter().any(|s| matches!(
            &s.shape,
            egui::Shape::Text(t) if t.galley.text() == "No matching tasks"
        )));
        assert!(out.shapes.iter().any(|s| matches!(
            &s.shape,
            egui::Shape::Text(t) if t.galley.text() == "Clear filter"
        )));
        remember("timeline_tasks/board/filter", "");

        // Narrow telemetry strip wraps cost onto the next row instead of dropping it.
        let lanes = std::array::from_fn(|_| vec!["agent".to_owned(); 3]);
        let mut taken = Rect::NOTHING;
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let column = Rect::from_min_size(ui.max_rect().min, Vec2::new(220.0, 400.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| {
                show_board_telemetry(
                    ui,
                    1.5,
                    &state.palette,
                    &lanes,
                    &KanbanLane::ACTIVE,
                    &mut String::new(),
                    &mut String::new(),
                );
                taken = ui.min_rect();
            });
        });
        out.textures_delta.clear();
        assert!(taken.width() <= 220.0, "{taken:?}");
        assert!(out.shapes.iter().any(|s| matches!(
            &s.shape,
            egui::Shape::Text(t) if t.galley.text() == "$1.50 total"
        )));

        // Space with nothing selected selects the first visible card and opens details.
        remember(SELECTED_KEY, None::<String>);
        remember("timeline_tasks/board/show_details", false);
        let press_space = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0))),
            events: vec![egui::Event::Key {
                key: Key::Space,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        };
        ctx.run_ui(press_space, |ui| show_kanban_tasks_board(ui, &mut state))
            .textures_delta
            .clear();
        assert!(recall::<Option<String>>(SELECTED_KEY).flatten().is_some());
        assert_eq!(recall::<bool>("timeline_tasks/board/show_details"), Some(true));
        remember(SELECTED_KEY, None::<String>);
    }

    #[test]
    fn sidebar_tasks_card_narrow_pills_avoid_lone_ellipsis() {
        let (ctx, mut state) = test_ctx_and_state();
        egui_extras::install_image_loaders(&ctx);
        fastframe_icons::install::<Icon>(&ctx);
        let archived: Vec<AgentEntry> = (0..1200)
            .map(|i| {
                AgentEntry::from_snapshot(
                    AgentSnapshot {
                        id: format!("arch-{i}"),
                        title: Some(format!("Archived {i}")),
                        status: "idle".into(),
                        archived_at: Some("2026-12-28T00:00:00Z".into()),
                        ..Default::default()
                    },
                    None,
                )
            })
            .collect();
        state.graph.add_archived(archived);

        let mut taken = Rect::NOTHING;
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let slot = Rect::from_min_size(ui.max_rect().min, Vec2::new(172.0, 300.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(slot), |ui| {
                let p = state.palette;
                show_sidebar_tasks_card(ui, &mut state, &p);
                taken = ui.min_rect();
            });
        });
        out.textures_delta.clear();
        assert!(taken.width() <= 172.5, "{taken:?}");
        assert!(
            !out.shapes.iter().any(|s| matches!(
                &s.shape,
                egui::Shape::Text(t) if t.galley.text().trim() == "…"
            )),
            "narrow pills should hide label instead of showing a lone ellipsis"
        );
    }

    #[test]
    fn todo_row_details_omits_zoom_controls_and_shows_empty_list_state() {
        let (ctx, mut state) = test_ctx_and_state();
        egui_extras::install_image_loaders(&ctx);
        fastframe_icons::install::<Icon>(&ctx);
        state.selected_agent_id = Some("agent-0".into());
        state.config.builtin_plugin_uis.enabled = true;
        state.config.timeline_tasks.enabled = true;
        state.config.timeline_tasks.block_details_panel = true;
        state.config.timeline_tasks.details_zoom_percent = 100;
        state
            .timelines
            .entry("agent-0".into())
            .or_insert_with(|| crate::state::AgentTimeline::new("agent-0"))
            .rows
            .push(TimelineRow {
                id: 99,
                time: "12:00".into(),
                ts_secs: Some(1_700_000_000),
                turn_id: None,
                turn_metrics: Vec::new(),
                last_height: 0.0,
                kind: TimelineRowKind::Todo { items: Vec::new() },
            });
        state.block_details = Some(BlockDetailsTarget::Row {
            agent_id: "agent-0".into(),
            row_id: 99,
            from: None,
        });

        let press_plus = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
            events: vec![egui::Event::Key {
                key: Key::Plus,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::SHIFT,
            }],
            ..Default::default()
        };
        let mut out = ctx.run_ui(press_plus, |ui| show_block_details_panel(ui, &mut state));
        out.textures_delta.clear();
        assert_eq!(
            state.config.timeline_tasks.details_zoom_percent, 100,
            "Todo row should not respond to zoom shortcuts"
        );
        let texts: Vec<&str> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"No tasks in this list."), "{texts:?}");
        assert!(!texts.contains(&"100%"), "Todo row should not show zoom controls: {texts:?}");
    }

    #[test]
    fn kanban_card_shape_key_invalidates_cached_height_when_permission_arrives() {
        let (ctx, mut state) = test_ctx_and_state();
        egui_extras::install_image_loaders(&ctx);
        fastframe_icons::install::<Icon>(&ctx);
        state.agents.get_mut("agent-0").unwrap().snapshot.status = "running".into();
        state.rebuild_sorted_agents();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
            ..Default::default()
        };
        ctx.run_ui(input.clone(), |ui| show_kanban_tasks_board(ui, &mut state))
            .textures_delta
            .clear();
        let initial_h = KANBAN_CACHE.with_borrow(|c| c.card_heights.get("agent-0").map(|&(_, _, h)| h));
        assert!(initial_h.is_some_and(|h| h > 0.0), "initial height should be cached");

        // Adding a pending permission moves the card to Waiting and changes its geometry;
        // lane_heights must invalidate the stale height instead of reusing the shorter one.
        state.agents.get_mut("agent-0").unwrap().snapshot.pending_permissions = Some(vec![
            serde_json::from_value(serde_json::json!({
                "id": "perm-1",
                "name": "Bash",
                "kind": "tool",
                "title": "Run migration",
                "detail": { "type": "shell", "command": "cargo test --locked" },
                "actions": [{ "id": "allow", "label": "Allow once", "behavior": "allow" }],
            }))
            .expect("permission"),
        ]);
        ctx.run_ui(input, |ui| show_kanban_tasks_board(ui, &mut state))
            .textures_delta
            .clear();
        let waiting_h = KANBAN_CACHE.with_borrow(|c| c.card_heights.get("agent-0").map(|&(_, _, h)| h));
        assert!(
            waiting_h.unwrap_or(0.0) > initial_h.unwrap_or(0.0) + 20.0,
            "expected taller Waiting card height after permission arrived: {initial_h:?} -> {waiting_h:?}"
        );
    }

    #[test]
    fn task_details_shows_pending_permission_notice_and_escape_deselects_board_card() {
        let (ctx, mut state) = test_ctx_and_state();
        egui_extras::install_image_loaders(&ctx);
        fastframe_icons::install::<Icon>(&ctx);
        state.agents.get_mut("agent-0").unwrap().snapshot.pending_permissions = Some(vec![
            serde_json::from_value(serde_json::json!({
                "id": "perm-2",
                "name": "Bash",
                "kind": "tool",
                "title": "Approve deployment script",
                "detail": { "type": "shell", "command": "./deploy.sh" },
            }))
            .expect("permission"),
        ]);
        state.rebuild_sorted_agents();

        let mut out = ctx.run_ui(Default::default(), |ui| {
            ui.set_max_width(320.0);
            show_task_details(ui, &state, &state.palette, "agent-0");
            assert_eq!(ui.min_rect().width(), 320.0);
        });
        out.textures_delta.clear();
        assert!(
            out.shapes.iter().any(|s| matches!(
                &s.shape,
                egui::Shape::Text(t) if t.galley.text().contains("Approve deployment script")
            )),
            "expected pending permission notice in task details"
        );

        // Escape deselects the currently selected card on the Kanban board.
        remember(SELECTED_KEY, Some("agent-0".to_owned()));
        let press_esc = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
            events: vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        };
        ctx.run_ui(press_esc, |ui| show_kanban_tasks_board(ui, &mut state))
            .textures_delta
            .clear();
        assert!(
            recall::<Option<String>>(SELECTED_KEY).flatten().is_none(),
            "Escape should deselect the selected board card"
        );
    }
}
