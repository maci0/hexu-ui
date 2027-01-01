//! Timeline and task enhancements: semantic program/MCP tool icons, Block Details side panel,
//! and Kanban Tasks board with details sidebar and keyboard navigation.

use crate::client::UiCommand;
use crate::compaction;
use crate::connection::bounded_context_usage;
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
    ButtonKind, CONTROL_HEIGHT, IconButton, MenuRow, TextButton, Tone, cached_no_wrap_galley,
    clear_of_fades, context_menu, copy_button, elided_galley, first_baseline,
    empty_state, hairline, hover_fill, key_hints, neutral_fill, label_at, menu_row, menu_separator, notice, page_header, paint_cached_text,
    paint_file_icon, paint_hover, paint_icon, paint_meter_mark, paint_status_indicator, paint_truncated_text, painted_fill,
    pointer_in, row_galley_top, search_field_with_key, segmented_control, show_with_end_fades,
    name_button, tooltip, truncated_galley, ui_text, wrapped_galley, menu_caption,
};
use crate::win2k;
use hexu_provider_api::account::ContextReading;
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
        "paseo" => Icon::Sparkles,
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
    } else if norm.contains("paseo") {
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
            Self::Failed => status == "failed" || error.is_some(),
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
    if !ui.ctx().egui_wants_keyboard_input() {
        ui.ctx().input_mut(|i| {
            let mut pressed = |key| i.consume_key(Modifiers::NONE, key);
            if pressed(Key::Escape) {
                event = Some(DetailsEvent::Close);
            } else if pressed(Key::Plus) || pressed(Key::Equals) {
                event = Some(DetailsEvent::Zoom(10));
            } else if pressed(Key::Minus) {
                event = Some(DetailsEvent::Zoom(-10));
            } else if pressed(Key::Num0) {
                event = Some(DetailsEvent::ResetZoom);
            } else if pressed(Key::W) {
                wrap = !wrap;
                remember(DETAILS_WRAP_KEY, wrap);
            }
        });
    }

    let avail = ui.available_width();
    let usual = (avail * 0.4).clamp(340.0, 520.0);
    let id = "timeline_tasks_block_details";
    let panel = egui::Panel::right(id)
        .default_size(usual)
        .frame(egui::Frame::new().fill(p.surface1).inner_margin(Margin {
            bottom: frame_stats::strip(state) as i8,
            ..Margin::ZERO
        }))
        .show_separator_line(true);
    FitPanel { id, panel, widths: Rangef::new(320.0, (avail * 0.55).max(320.0)) }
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
    let anim_time = state.anim_time();
    let provider_subagents = state
        .provider_subagents
        .get(agent_id)
        .map_or(&[][..], Vec::as_slice);
    let rows = state.timelines.get_mut(agent_id).map(|tl| &mut tl.rows)?;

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
    let row = rows.iter_mut().find(|row| row.id == row_id)?;
    let mut call = (false, false);
    let (icon, title, copied) = match &row.kind {
        TimelineRowKind::ToolCall { call_id, name, status, detail, error, .. } => {
            call = call_state(status, error.as_deref());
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
    let mut raw = recall::<bool>(DETAILS_RAW_KEY).unwrap_or(false);
    let header = DetailsHeader { icon: Some(icon), call, title: &title, note: "", back: from, step };
    let mut event = details_header(ui, p, header, anim_time);
    let tools = details_tools(
        ui,
        p,
        zoom,
        Some(wrap),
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
            copy_button(ui, p, "Copy", &copied);
            let quote = IconButton::new(Icon::Quote, "Quote in the message box").small();
            (quotes && !copied.trim().is_empty() && quote.show(ui, p).clicked())
                .then(|| DetailsEvent::Quote(copied.into_owned()))
        },
    );
    event = event.or(tools);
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
            egui::Frame::new()
                .inner_margin(Margin::symmetric(12, 7))
                .show(ui, |ui| show_todo_items(ui, p, items, 16.0));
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

/// `(running, failed)` call state.
fn call_state(status: &str, error: Option<&str>) -> (bool, bool) {
    (status == "running", status == "failed" || error.is_some())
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
    let by_program = state.config.timeline_tasks.use_tool_icons();
    let code_size = state.config.code_font_size;
    let rows = &state.timelines.get(agent_id)?.rows;
    let calls: Vec<&TimelineRow> = rows.iter().filter(|row| row_ids.contains(&row.id)).collect();

    let mut title = plural(calls.len(), "tool call");
    let shown = calls.iter().filter(|row| filter.matches(row)).count();
    if shown < calls.len() {
        title = format!("{shown} of {title}");
    }
    let header = DetailsHeader { icon: Some(Icon::Summary), title: &title, ..Default::default() };
    let mut event = details_header(ui, p, header, 0.0);

    // Kinds that would show nothing, or the same as all of them, are left out.
    let choices: Vec<_> = WorkFilter::ALL
        .into_iter()
        .filter(|kind| {
            let count = calls.iter().filter(|row| kind.matches(row)).count();
            *kind == WorkFilter::All || *kind == filter || (count > 0 && count < calls.len())
        })
        .map(|kind| (kind, kind.label()))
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

    let id = ("timeline_tasks_details_card", row_ids.first().copied().unwrap_or(0));
    egui::ScrollArea::vertical().id_salt(id).auto_shrink([false, false]).show(ui, |ui| {
        ui.add_space(4.0);
        for row in calls.iter().filter(|row| filter.matches(row)) {
            let TimelineRowKind::ToolCall { name, status, summary, detail, error, diff_stats, .. } =
                &row.kind
            else {
                continue;
            };
            let size = Vec2::new(ui.available_width(), ui_row(28.0));
            let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
            if !ui.is_rect_visible(rect) {
                continue;
            }
            let hot = resp.hovered() || resp.has_focus();
            paint_hover(ui, p, resp.id, rect.shrink2(Vec2::new(4.0, 0.0)), CornerRadius::same(6), hot);
            let p = &p.in_row_on(hot, ui.stack().bg_color().blend(super::widgets::hover_fill(p)));
            let cy = rect.center().y;
            let slot = Pos2::new(rect.left() + 20.0, cy);
            let icon = tool_row_icon(name, detail.as_deref(), by_program);
            let state_of_call = call_state(status, error.as_deref());
            paint_call_icon(ui, p, slot, icon, state_of_call, state.anim_time());
            let mut right = rect.right() - 12.0;
            right -= paint_diff_stats(ui, p, right, cy, *diff_stats);
            let left = rect.left() + 36.0;
            let font = ui_font(Weight::Medium, 13.0);
            let color = if hot { p.foreground } else { p.foreground_muted };
            let (text, is_path) = tool_target(summary, detail.as_deref(), cwd);
            let mono = FontId::monospace(code_size);
            fit::lacks(ui.painter(), |width| width(name, &font) + 10.0 + width(&text, &mono) - (right - left));
            let after = left + paint_truncated_text(ui.painter(), left, cy, right - left, name, font, color) + 10.0;
            let font = mono;
            let column = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
            let text = if is_path {
                shorten_path(&text, ((right - after) / column).max(0.0) as usize)
            } else {
                text
            };
            let color = p.foreground_extra_muted;
            paint_truncated_text(ui.painter(), after, cy, right - after, &text, font, color);
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                event = Some(DetailsEvent::Open(BlockDetailsTarget::Row {
                    agent_id: agent_id.to_owned(),
                    row_id: row.id,
                    from: Some(Box::new(target.clone())),
                }));
            }
        }
        ui.add_space(4.0);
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

    let rows_for_stats = state.timelines.get(agent_id).map(|tl| &tl.rows);
    let file_stats = rows_for_stats.map_or((0, 0), |rows| {
        rows.iter()
            .filter(|row| row_ids.contains(&row.id))
            .fold((0, 0), |acc, row| match &row.kind {
                TimelineRowKind::ToolCall { diff_stats, .. } => {
                    (acc.0 + diff_stats.0, acc.1 + diff_stats.1)
                }
                _ => acc,
            })
    });

    let mut picked = None;
    let tools = details_tools(
        ui,
        p,
        zoom,
        (!full).then_some(wrap),
        |ui| {
            picked = segmented_control(ui, p, &[(false, "Changes"), (true, "Whole file")], full);
            if file_stats != (0, 0) && ui.available_width() >= 72.0 {
                ui.add_space(10.0);
                let rect = ui.available_rect_before_wrap();
                let cy = rect.center().y;
                let mut x = rect.left();
                let font = ui_font(Weight::Medium, 11.5);
                for (count, prefix, color) in [
                    (file_stats.0, "+", p.diff_add_text),
                    (file_stats.1, "−", p.diff_del_text),
                ] {
                    if count == 0 {
                        continue;
                    }
                    let text = format!("{prefix}{count}");
                    let painted = paint_cached_text(
                        ui.painter(),
                        Pos2::new(x, cy),
                        Align2::LEFT_CENTER,
                        text,
                        font.clone(),
                        color,
                    );
                    x = painted.right() + 6.0;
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
    let rows = &state.timelines.get(agent_id)?.rows;
    let edits = rows.iter().filter(|row| row_ids.contains(&row.id));
    details_body(ui, ("timeline_tasks_details_edits", path), wrap, |ui| {
        let style = DetailStyle { images: None, p, cwd, font_size: prose_size, code_font_size: code_size, wrap, raw: false };
        for (i, row) in edits.enumerate() {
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
        for (icon, tip, keys, key, to) in [
            (Icon::ChevronRight, "Next", "Right", Key::ArrowRight, after),
            (Icon::ChevronLeft, "Previous", "Left", Key::ArrowLeft, before),
        ] {
            let usable = to.is_some();
            let button = IconButton::new(icon, tip).shortcut(keys).small();
            let clicked = buttons.add_enabled_ui(usable, |ui| button.show(ui, p).clicked()).inner;
            let free = buttons.memory(|m| m.focused().is_none());
            let pressed = free && buttons.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            if clicked || pressed {
                event = to.map(DetailsEvent::Open);
            }
        }
        buttons.add_space(4.0);
        let text = format!("{at} of {count}");
        buttons.label(ui_text(text, 12.0, p.foreground_extra_muted));
    }
    let right = buttons.min_rect().left() - 10.0;

    let mut left = bar.left() + 12.0;
    if let Some(back) = header.back {
        let button = IconButton::new(Icon::ArrowLeft, "Back to the list").small();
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
    let font = ui_font(Weight::Medium, 13.0);
    fit::lacks(ui.painter(), |width| {
        let note = ui_font(Weight::Regular, 12.0);
        width(header.title, &font) + 8.0 + width(header.note, &note) - (right - left)
    });
    let title_w = paint_truncated_text(ui.painter(), left, cy, right - left, header.title, font, p.foreground);
    left += title_w + 8.0;
    let font = ui_font(Weight::Regular, 12.0);
    let color = p.foreground_extra_muted;
    paint_truncated_text(ui.painter(), left, cy, right - left, header.note, font, color);
    hairline(ui, p);
    event
}

/// The bar below the header: `left` at the left edge, and at the right the text size, line wrapping
/// where it applies, and `right`.
fn details_tools(
    ui: &mut Ui,
    p: &Palette,
    zoom: f32,
    wrap: Option<bool>,
    left: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui) -> Option<DetailsEvent>,
) -> Option<DetailsEvent> {
    let size = Vec2::new(ui.available_width(), ui_row(40.0));
    let (bar, _) = ui.allocate_exact_size(size, Sense::hover());
    let bar = bar.shrink2(Vec2::new(8.0, 0.0));

    let builder = egui::UiBuilder::new()
        .max_rect(bar)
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
    ui_right.add_space(6.0);
    let larger = IconButton::new(Icon::Plus, "Larger text").shortcut("+").small();
    if larger.show(&mut ui_right, p).clicked() {
        event = Some(DetailsEvent::Zoom(10));
    }
    let percent = format!("{:.0}%", zoom * 100.0);
    let size = Vec2::new(36.0, ui_row(24.0));
    let (rect, resp) = ui_right.allocate_exact_size(size, Sense::click());
    let color = if resp.hovered() { p.foreground } else { p.foreground_muted };
    let font = ui_font(Weight::Regular, 12.0);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &percent));
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, percent, font, color);
    if tooltip(resp, p, "Reset the text size", Some("0")).clicked() {
        event = Some(DetailsEvent::ResetZoom);
    }
    let smaller = IconButton::new(Icon::Minus, "Smaller text").shortcut("-").small();
    if smaller.show(&mut ui_right, p).clicked() {
        event = Some(DetailsEvent::Zoom(-10));
    }

    let left_min = bar.left() + 4.0;
    let left_max = (ui_right.min_rect().left() - 8.0).max(left_min);
    let builder = egui::UiBuilder::new()
        .max_rect(bar.with_min_x(left_min).with_max_x(left_max))
        .layout(Layout::left_to_right(Align::Center));
    left(&mut ui.new_child(builder));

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

/// File contents cached until file changes.
fn read_file(ui: &Ui, path: &Path) -> Result<Arc<str>, String> {
    type Read = (std::path::PathBuf, Option<std::time::SystemTime>, Result<Arc<str>, String>);
    let changed = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let id = egui::Id::unique("timeline_tasks_details_file_text");
    let kept = ui.data(|d| d.get_temp::<Read>(id));
    if let Some((_, _, text)) = kept.filter(|(at, when, _)| at == path && *when == changed) {
        return text;
    }
    let text = read_text_preview(path).map(Arc::from);
    let read: Read = (path.to_path_buf(), changed, text.clone());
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

#[derive(Default)]
struct KanbanCache {
    fingerprint: u64,
    lanes: std::sync::Arc<[Vec<String>; 5]>,
    /// Live agent revision and subtotal in lane order. Replaced with the lanes.
    active_cost: Option<(u64, f64)>,
    #[cfg(test)]
    cost_lookups: usize,
    all_providers: std::sync::Arc<BTreeMap<String, String>>,
    card_heights: std::collections::HashMap<String, f32, crate::ui::widgets::FxBuildHasher>,
    /// Parallel height array per lane (`0.0` = unmeasured) to avoid per-card HashMap lookups.
    lane_heights: [std::sync::Arc<Vec<f32>>; 5],
    /// Cumulative prefix sums (`len == lane_heights[l].len() + 1`) when all card heights in the
    /// lane are known (> 0), enabling O(log N) viewport culling.
    lane_tops: [std::sync::Arc<Vec<f32>>; 5],
}

impl KanbanCache {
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
    agents_len: usize,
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
        agents_len: state.agents.len(),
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
    mix(state.workspaces_version);
    mix(state.agents.len() as u64);
    mix(state.workspaces.len() as u64);
    mix(state.providers.len() as u64);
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
    if show_archived {
        state.ensure_archived_agents_listed(ui.ctx());
    }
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

    let (lanes, all_providers, total_cost) = KANBAN_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.fingerprint != fp {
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
                std::sync::Arc::new(
                    lanes[lane_idx]
                        .iter()
                        .map(|id| cache.card_heights.get(id).copied().unwrap_or(0.0))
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

    if !ui.ctx().egui_wants_keyboard_input() {
        focus_search = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Slash));
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space)) {
            show_details = !show_details;
        }
        if let Some(id) = board_step(ui, &lanes, visible_lanes, selected_id.as_deref()) {
            selected_id = Some(id);
            scroll_to_card = true;
        }
        if let Some(id) = &selected_id
            && let Some(entry) = state.agents.get(id)
        {
            let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            action = if pressed(Key::Enter) {
                Some(KanbanAction::OpenAgent(id.clone()))
            } else if pressed(Key::S) && entry.snapshot.is_running() {
                Some(KanbanAction::StopAgent(id.clone()))
            } else if pressed(Key::U) {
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
            .frame(egui::Frame::new().fill(p.surface1))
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
        let subtitle = match all_providers.get(&provider_filter) {
            Some(name) => format!("{name} agents grouped by status."),
            None => "Agents grouped by status.".to_owned(),
        };
        page_header(ui, &p, "Tasks", &subtitle, |ui| {
            let options = IconButton::new(Icon::ListFilter, "Sort and filter")
                .active(!provider_filter.is_empty() || show_archived)
                .show(ui, &p);
            egui::Popup::menu(&options).align(egui::RectAlign::BOTTOM_END).gap(4.0).show(|ui| {
                ui.set_width(180.0);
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
            let width = ui.available_width().min(220.0);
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
            let (title, detail) = if unfiltered {
                ("No tasks yet", "Agents you start show up here.")
            } else {
                ("No matching tasks", "Try a title, a project or a provider.")
            };
            empty_state(ui, &p, Icon::SquareKanban, title, detail, None);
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
        let gaps = LANE_GAP * visible_lanes.len().saturating_sub(1) as f32;
        let taken = gaps + FOLDED_LANE * (visible_lanes.len() - open) as f32;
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
                    let width = if folded { FOLDED_LANE } else { lane_w };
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
                        let text = if filter.is_empty() && provider_filter.is_empty() { lane.empty_text() } else { "No matches" };
                        let at = Pos2::new(rect.center().x, rect.top() + ui_row(LANE_HEADER + 20.0));
                        let font = ui_font(Weight::Regular, 12.0);
                        paint_cached_text(ui.painter(), at, Align2::CENTER_CENTER, text, font, p.foreground_extra_muted);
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
        Some(KanbanAction::StopAgent(id)) => state.stop_agent(id),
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
}

/// The card that an arrow, Home, End or H, J, K or L leads to from the selected one.
fn board_step(
    ui: &Ui,
    lanes: &[Vec<String>; 5],
    visible_lanes: &[KanbanLane],
    selected: Option<&str>,
) -> Option<String> {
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
            .find_map(|&lane| lanes[lane as usize].first().cloned());
    };
    let current = &lanes[visible_lanes[pos] as usize];
    if end != 0 {
        return if end > 0 { current.last() } else { current.first() }.cloned();
    }
    if down != 0 {
        return current.get(card.checked_add_signed(down as isize)?).cloned();
    }
    let mut next = pos;
    loop {
        next = next.checked_add_signed(across as isize)?;
        let &lane = visible_lanes.get(next)?;
        let ids = &lanes[lane as usize];
        if !ids.is_empty() {
            return Some(ids[card.min(ids.len() - 1)].clone());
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
    let tint = if hot { p.foreground } else { p.foreground_muted };
    let count_font = ui_font(Weight::Regular, 12.0);
    if folded {
        paint_hover(ui, p, resp.id, rect, radius, hot);
        let x = rect.center().x;
        let y = rect.top() + ui_row(LANE_HEADER) * 0.5;
        ui.painter().circle_filled(Pos2::new(x, y), 3.5, lane.accent(p));
        let at = Pos2::new(x, y + 22.0);
        let count = count.to_string();
        ui.painter().text(at, Align2::CENTER_CENTER, count, count_font, p.foreground_muted);
        paint_icon(ui, Icon::ChevronRight, Pos2::new(x, y + 44.0), 12.0, tint);
    } else {
        let cy = header.center().y;
        ui.painter().circle_filled(Pos2::new(rect.left() + 16.0, cy), 3.5, lane.accent(p));
        let left = rect.left() + 28.0;
        let font = ui_font(Weight::SemiBold, 13.0);
        let title_w = paint_truncated_text(ui.painter(), left, cy, 120.0, lane.title(), font, p.foreground);
        let at = Pos2::new(left + title_w + 6.0, cy);
        let count = count.to_string();
        let count = paint_cached_text(
            ui.painter(),
            at,
            Align2::LEFT_CENTER,
            count,
            count_font,
            p.foreground_muted,
        );
        paint_icon(ui, Icon::ChevronDown, Pos2::new(count.right() + 12.0, cy), 12.0, tint);
    }
    let title = lane.title();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::DisclosureTriangle, true, title));
    let tip = if folded { format!("Open {title}") } else { format!("Fold {title}") };
    tooltip(resp, p, &tip, None).clicked()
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
            // and binary-search visible range when all card heights in the lane are known.
            let (heights, tops) = KANBAN_CACHE.with(|c| {
                let cache = c.borrow();
                (
                    std::sync::Arc::clone(&cache.lane_heights[lane_idx]),
                    std::sync::Arc::clone(&cache.lane_tops[lane_idx]),
                )
            });
            let mut updates: Vec<(usize, f32)> = Vec::new();
            if scroll_to.is_none() && tops.len() == ids.len() + 1 && !ids.is_empty() {
                let origin_y = ui.cursor().min.y;
                let rel_top = cull_top - origin_y;
                let rel_bottom = cull_bottom - origin_y;
                let first = tops[1..].partition_point(|&bottom| bottom - CARD_GAP < rel_top);
                let last = tops[..ids.len()]
                    .partition_point(|&top| top <= rel_bottom)
                    .max(first);
                if first > 0 {
                    ui.add_space(tops[first]);
                }
                for (offset, id) in ids[first..last].iter().enumerate() {
                    let idx = first + offset;
                    let known = heights[idx];
                    let is_selected = selected == Some(id.as_str());
                    let (rect, picked) =
                        task_card(ui, state, p, id, lane, card_w, is_selected, now_secs);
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
                            cache.card_heights.insert(id.clone(), h);
                        }
                    }
                    cache.lane_tops[lane_idx] = std::sync::Arc::new(build_lane_tops(lane_h));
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
    let text_w = width - text_x - PAD;

    let mut job = egui::text::LayoutJob::simple(
        snap.display_title().to_owned(),
        ui_font(Weight::Medium, 13.0),
        p.foreground,
        text_w,
    );
    job.wrap.max_rows = 2;
    let mut title = elided_galley(ui.painter(), job);
    // Long path/URL would leave first line mostly blank if unsplit.
    let too_long = |word: &str| {
        let galley = ui.painter().layout_no_wrap(word.to_owned(), ui_font(Weight::Medium, 13.0), p.foreground);
        galley.size().x > text_w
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
            Some((single_line_summary(&asks, 120), p.status_warning))
        }
        (None, Some(error)) if matches!(status, AgentStatus::Failed | AgentStatus::RateLimited) && !error.is_empty() => {
            Some((single_line_summary(error, 400), p.status_danger))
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
        lines_galley(ui, &text, ui_mono(11.5), p.foreground, text_w - 2.0 * COMMAND_PAD, 3)
    });

    let context = snap.last_usage.as_ref().and_then(bounded_context_usage);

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
    let widths = answers.iter().map(|(kind, label, _)| TextButton::new(*kind, label).width(ui) + BUTTON_GAP);
    let answers_w = widths.sum::<f32>() - BUTTON_GAP;
    let is_stacked = answers_w > width - 2.0 * PAD;
    let button_rows = if is_stacked { answers.len() as f32 } else { 1.0 };
    if request.is_some() {
        height += 6.0 + button_rows * (ui_row(CONTROL_HEIGHT) + BUTTON_GAP) - BUTTON_GAP + 4.0;
    }
    if context.is_some() {
        height += 6.0;
    }
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height.ceil()), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return (rect, None);
    }
    let card_id = ui.scope_id().with(("timeline_tasks_card", id));
    let resp = ui.interact(rect, card_id, Sense::click());
    crate::render_cache::record_widget(&resp);
    let hovered = resp.has_focus() || pointer_in(ui, rect);
    let border = match (selected, hovered) {
        (true, _) => p.accent_bright,
        (false, true) => p.border_accent,
        (false, false) => p.border,
    };
    let fill = card_fill(p);
    let faint = card_faint(p);
    let stroke = Stroke::new(1.0, border);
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
    paint_truncated_text(ui.painter(), left, cy, text_w, &place, small.clone(), p.foreground_muted);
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
    if let Some(request) = request {
        y += 6.0;
        let row_h = ui_row(CONTROL_HEIGHT);
        let mut at = Pos2::new(if answers_w > text_w { rect.left() + PAD } else { left }, y);
        for (kind, label, answer) in answers {
            let button = TextButton::new(kind, label);
            let size = Vec2::new(button.width(ui), row_h);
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
    let icon_at = Pos2::new(left + 7.0, cy);
    paint_icon(ui, Icon::for_provider(&snap.provider), icon_at, 14.0, faint);
    let provider = provider_name(&state.providers, &snap.provider);
    let model = snap.model.as_deref().map(|m| model_name(&state.providers, &snap.provider, m));
    let model = model.as_deref().unwrap_or(&provider);
    let color = faint;
    let from = left + 20.0;
    let room = right - from;
    // What the bar at the bottom of the card shows.
    let filled = context.map(|reading| {
        let text = format!("{:.0}% context", reading.percent());
        cached_no_wrap_galley(ui.painter(), &text, small.clone(), color)
    });
    let drawn = paint_truncated_text(ui.painter(), from, cy, room, model, small, color);
    let beside = filled.as_ref().filter(|filled| drawn + 10.0 + filled.size().x <= room);
    if let Some(filled) = beside {
        let at = Pos2::new(from + drawn + 10.0, row_galley_top(ui.painter(), cy, filled));
        ui.painter().galley(at, filled.clone(), color);
    }
    if let Some(reading) = context {
        let ratio = reading.fraction();
        let track = Rect::from_min_max(
            Pos2::new(rect.left() + PAD, rect.bottom() - 6.0),
            Pos2::new(rect.right() - PAD, rect.bottom() - 4.0),
        );
        ui.painter().rect_filled(track, 1.0, p.foreground.gamma_multiply(0.07));
        if beside.is_none() && let Some(filled) = &filled {
            let hit = ui.interact(track.expand2(Vec2::new(0.0, 3.0)), card_id.with("context"), Sense::hover());
            tooltip(hit, p, filled.text(), None);
        }
        let fill_w = (track.width() * ratio).clamp(2.0, track.width());
        let bar = Rect::from_min_size(track.min, Vec2::new(fill_w, track.height()));
        let full = compaction::fullness(snap).unwrap_or(ratio);
        ui.painter().rect_filled(bar, 1.0, context_bar_color(full, p));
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
        let button = IconButton::new(Icon::CircleStop, "Stop the agent").shortcut("S");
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
                let title = wrapped_galley(ui, snap.display_title(), font, p.foreground, width - 50.0);
                let row_h = title.rows.first().map_or(20.0, |row| row.size.y);
                let size = Vec2::new(width, title.size().y);
                let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                let cy = rect.top() + row_h * 0.5;
                let dot_at = Pos2::new(rect.left() + 6.0, cy);
                if archived {
                    paint_icon(ui, Icon::Archive, dot_at, 13.0, p.foreground_extra_muted);
                } else {
                    paint_status_indicator(ui.painter(), dot_at, status, p, state.anim_time());
                }
                label_at(ui, rect.min + Vec2::new(20.0, 0.0), title);
                let close = IconButton::new(Icon::X, "Close").shortcut("Esc").small();
                let close_id = ui.scope_id().with("close_details");
                if close.show_at(ui, p, Pos2::new(rect.right() - 12.0, cy), close_id).clicked() {
                    event = Some(TaskEvent::Close);
                }

                ui.add_space(12.0);
                if archived {
                    notice(ui, p, Icon::Archive, Tone::Neutral, "Archived task");
                } else {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let open = TextButton::new(ButtonKind::Primary, "Open conversation");
                        if open.show(ui, p).clicked() {
                            event = Some(TaskEvent::Act(KanbanAction::OpenAgent(id.to_owned())));
                        }
                        // In line with the Close and Copy buttons.
                        let mut at = Pos2::new(rect.right() - 12.0, ui.min_rect().center().y);
                        for (i, (button, on_click)) in task_buttons(snap, status, id).into_iter().enumerate() {
                            let button_id = ui.scope_id().with(("task_button", i));
                            if button.show_at(ui, p, at, button_id).clicked() {
                                event = Some(TaskEvent::Act(on_click));
                            }
                            at.x -= 30.0;
                        }
                    });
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
                    let context = bounded_context_usage(usage);
                    let context_fact = usage.context_window_used_tokens.map(|used| {
                        let used = format_tokens(used);
                        match (context, usage.context_window_max_tokens) {
                            (Some(reading), _) => format!(
                                "{used} of {} ({:.0}%)",
                                format_tokens(reading.capacity),
                                reading.percent(),
                            ),
                            (None, Some(capacity)) => format!("{used} of {}", format_tokens(capacity)),
                            (None, None) => format!("{used} tokens"),
                        }
                    });
                    let facts = [
                        ("Context", context_fact),
                        ("Input", usage.input_tokens.map(format_tokens)),
                        ("Cached", usage.cache_read_input_tokens.map(format_tokens)),
                        ("Output", usage.output_tokens.map(format_tokens)),
                        ("Cost", usage.total_cost_usd.filter(|cost| *cost > 0.0).map(format_cost)),
                    ];
                    if facts.iter().any(|(_, value)| value.is_some()) {
                        details_heading(ui, p, "Tokens", |_| {});
                        show_token_meters(ui, p, snap, usage, context);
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
                    let key = egui::Id::unique("timeline_tasks_reply_excerpt");
                    let known = (id.to_owned(), md.source.len());
                    let cached = ui.data(|d| d.get_temp::<((String, usize), Arc<str>)>(key));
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
        ui.set_min_height(24.0);
        ui.label(ui_text(title, 13.0, p.foreground).font(ui_font(Weight::Medium, 13.0)));
        ui.with_layout(Layout::right_to_left(Align::Center), action);
    });
    ui.add_space(2.0);
}

/// Two-column key-value table omitting empty entries.
fn show_facts<const N: usize>(ui: &mut Ui, p: &Palette, facts: [(&str, Option<String>); N]) {
    let column = ui_row(84.0);
    for (name, value) in facts {
        let Some(value) = value.filter(|value| !value.is_empty()) else {
            continue;
        };
        let size = Vec2::new(ui.available_width(), ui_row(24.0));
        let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
        let cy = rect.center().y;
        let font = ui_font(Weight::Regular, 13.0);
        let color = p.foreground_muted;
        paint_truncated_text(ui.painter(), rect.left(), cy, column - 8.0, name, font.clone(), color);
        let left = rect.left() + column;
        let room = rect.right() - left;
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
            let hot = resp.hovered() || resp.has_focus();
            let fill = if lane == KanbanLane::Waiting {
                p.dot_warning.gamma_multiply(if hot { 0.22 } else { 0.13 })
            } else if hot {
                p.surface2
            } else {
                p.surface1
            };
            let stroke = Stroke::new(
                1.0,
                if lane == KanbanLane::Waiting {
                    p.dot_warning.gamma_multiply(0.35)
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
                p.foreground_muted
            };
            let top = row_galley_top(ui.painter(), cy, &galley);
            ui.painter().galley(Pos2::new(rect.left() + 18.0, top), galley, color);
            let tip = format!("Jump to {}", lane.title());
            name_button(ui, p, &resp, &format!("{}, {count}", lane.title()));
            if tooltip(resp, p, &tip, None).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                jump = Some(lane);
            }
        }

        if filtered {
            let clear_font = ui_font(Weight::Regular, 11.5);
            let galley = cached_no_wrap_galley(ui.painter(), "Clear filter", clear_font, p.accent_text());
            let size = Vec2::new((galley.size().x + 16.0).ceil(), ui_row(22.0));
            let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(rect, CornerRadius::same(11), p.surface2);
            }
            let top = row_galley_top(ui.painter(), rect.center().y, &galley);
            ui.painter().galley(Pos2::new(rect.left() + 8.0, top), galley, p.accent_text());
            name_button(ui, p, &resp, "Clear filter");
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                filter.clear();
                provider_filter.clear();
            }
        }

        let room = ui.available_size_before_wrap().x;
        if total_cost > 0.0 && room >= 90.0 {
            let text = format!("{} total", format_cost(total_cost));
            let font = ui_font(Weight::Regular, 11.5);
            let galley = cached_no_wrap_galley(ui.painter(), &text, font, p.foreground_extra_muted);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(room, ui_row(22.0)), Sense::hover());
            let top = row_galley_top(ui.painter(), rect.center().y, &galley);
            let left = rect.right() - galley.size().x;
            ui.painter().galley(Pos2::new(left, top), galley, p.foreground_extra_muted);
        }
    });

    ui.add_space(6.0);
    let width = ui.available_width();
    let (slot, resp) = ui.allocate_exact_size(Vec2::new(width, 6.0), Sense::hover());
    let track = Rect::from_center_size(slot.center(), Vec2::new(width, 4.0));
    ui.painter().rect_filled(track, 2.0, p.foreground.gamma_multiply(0.06));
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
    const HINTS: [(&str, &str); 7] = [
        ("↑↓←→", "move"),
        ("Enter", "open"),
        ("Space", "details"),
        ("/", "filter"),
        ("S", "stop"),
        ("U", "mark read"),
        ("A", "archive"),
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
    context: Option<ContextReading>,
) {
    let width = ui.available_width();
    if width < 80.0 {
        return;
    }
    let small = ui_font(Weight::Regular, 11.5);
    if let (Some(reading), Some(used)) = (context, usage.context_window_used_tokens) {
        let max = reading.capacity;
        let ratio = reading.fraction();
        let pct = format!("{:.0}% context", reading.percent());
        let (slot, resp) = ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::hover());
        let label_y = slot.top() + 7.0;
        paint_cached_text(ui.painter(), Pos2::new(slot.left(), label_y), Align2::LEFT_CENTER, pct, small.clone(), p.foreground_muted);
        let right_text = format!("{} / {}", format_tokens(used), format_tokens(max));
        paint_cached_text(ui.painter(), Pos2::new(slot.right(), label_y), Align2::RIGHT_CENTER, right_text, small.clone(), p.foreground_extra_muted);
        let track = Rect::from_min_max(Pos2::new(slot.left(), slot.top() + 16.0), Pos2::new(slot.right(), slot.top() + 21.0));
        ui.painter().rect_filled(track, 2.5, p.foreground.gamma_multiply(0.08));
        if ratio > 0.0 {
            let fill_w = (track.width() * ratio).clamp(3.0, track.width());
            let bar = Rect::from_min_size(track.min, Vec2::new(fill_w, track.height()));
            let full = compaction::fullness(agent).unwrap_or(ratio);
            ui.painter().rect_filled(bar, 2.5, context_bar_color(full, p));
        }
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
        let (slot, resp) = ui.allocate_exact_size(Vec2::new(width, 22.0), Sense::hover());
        let label_y = slot.top() + 6.0;
        let caption = format!("{cache_pct:.0}% prompt cache hit");
        paint_cached_text(ui.painter(), Pos2::new(slot.left(), label_y), Align2::LEFT_CENTER, caption, small, p.foreground_extra_muted);
        let track = Rect::from_min_max(Pos2::new(slot.left(), slot.top() + 15.0), Pos2::new(slot.right(), slot.top() + 19.0));
        ui.painter().rect_filled(track, 2.0, p.foreground.gamma_multiply(0.08));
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
    let scaled = |by: f64, unit: &str| {
        let value = n as f64 / by;
        let text = if value < 100.0 { format!("{value:.1}") } else { format!("{value:.0}") };
        format!("{}{unit}", text.trim_end_matches(".0"))
    };
    match n {
        // Rounds to a thousand thousands.
        999_500.. => scaled(1e6, "M"),
        1_000.. => scaled(1e3, "k"),
        _ => n.to_string(),
    }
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
    crate::render_cache::record_widget(&card_resp);

    let on_tasks = state.active_view == crate::state::ActiveView::Tasks;
    let fill = if p.dark { p.surface1 } else { p.surface0 };
    let border = if on_tasks { p.border_accent } else { p.border };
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
        .show_at(ui, p, Pos2::new(inner.right() - 10.0, header_cy), id.with("subagents"));
    attach_card_menu(&sub_btn, p, show_subagents, &mut menu_action);
    if sub_btn.clicked() {
        toggle_subagents = true;
    }

    let title_rect = Rect::from_min_max(
        Pos2::new(inner.left(), inner.top()),
        Pos2::new((inner.right() - 26.0).max(inner.left()), inner.top() + header_h),
    );
    let title_resp = ui.interact(title_rect, id.with("title"), Sense::click());
    crate::render_cache::record_widget(&title_resp);
    attach_card_menu(&title_resp, p, show_subagents, &mut menu_action);
    let title_hot = title_resp.hovered() || title_resp.has_focus();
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
        paint_hover(ui, p, col_resp.id, col_rect, CornerRadius::same(6), hot);
        if col_resp.has_focus() {
            ui.painter().rect_stroke(
                col_rect,
                CornerRadius::same(6),
                Stroke::new(1.0, p.border_focus),
                StrokeKind::Inside,
            );
        }

        let y1 = col_rect.top() + col_rect.height() * 0.28;
        let y2 = col_rect.top() + col_rect.height() * 0.72;
        let label_color = if hot { p.foreground } else { p.foreground_muted };
        let galley = truncated_galley(ui.painter(), label, label_font.clone(), label_color, max_label_w + 1.0);
        let group_w = glyph_w + gap + galley.size().x;
        let start_x = col_rect.center().x - group_w * 0.5;
        let label_top = row_galley_top(ui.painter(), y1, &galley);
        let glyph_c = Pos2::new(start_x + glyph_w * 0.5, capital_middle(label_top, &galley, label_font.size));
        match lane {
            KanbanLane::Waiting => {
                ui.painter().circle_stroke(glyph_c, 3.8, Stroke::new(1.5, p.dot_warning));
            }
            KanbanLane::Running => {
                ui.painter().circle_stroke(
                    glyph_c,
                    4.3,
                    Stroke::new(1.2, p.dot_running.gamma_multiply(0.55)),
                );
                ui.painter().circle_filled(glyph_c, 2.2, p.dot_running);
            }
            KanbanLane::Review => {
                ui.painter().circle_filled(glyph_c, 3.2, p.dot_success);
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
            p.foreground,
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
        (KanbanLane::Done, Icon::CircleCheck, p.dot_success, "Done", counts.done),
        (KanbanLane::Archived, Icon::Archive, p.foreground_muted, "Archived", counts.archived),
    ];
    for (idx, (lane, icon, icon_tint, label, count)) in pills.into_iter().enumerate() {
        let left = inner.left() + idx as f32 * (pill_w + pill_gap);
        let pill_rect = Rect::from_min_size(Pos2::new(left, pills_top), Vec2::new(pill_w, pills_h));
        let pill_resp = ui.interact(pill_rect, id.with(("pill", lane.key())), Sense::click());
        crate::render_cache::record_widget(&pill_resp);
        attach_card_menu(&pill_resp, p, show_subagents, &mut menu_action);
        let hot = pill_resp.hovered() || pill_resp.has_focus();
        let pill_radius = CornerRadius::same(8);
        ui.painter().rect_filled(pill_rect, pill_radius, pill_fill);
        if hot {
            ui.painter().rect_filled(pill_rect, pill_radius, hover_fill(p));
        }
        if pill_resp.has_focus() {
            ui.painter().rect_stroke(
                pill_rect,
                pill_radius,
                Stroke::new(1.0, p.border_focus),
                StrokeKind::Inside,
            );
        }

        let cy = pill_rect.center().y;
        let icon_size = if compact { 12.0 } else { 13.0 };
        let gap_a = 4.0;
        let gap_b = 5.0;
        let count_text = count.to_string();
        let count_galley =
            cached_no_wrap_galley(ui.painter(), &count_text, pill_num_font.clone(), p.foreground);
        let count_w = count_galley.size().x;
        let max_label_w = (pill_w - 10.0 - icon_size - gap_a - gap_b - count_w).max(0.0);
        let label_color = if hot { p.foreground } else { p.foreground_muted };
        let label_galley =
            truncated_galley(ui.painter(), label, pill_label_font.clone(), label_color, max_label_w);
        let label_w = label_galley.size().x;
        let show_label = label_w > 0.0;
        let total_w = if show_label {
            icon_size + gap_a + label_w + gap_b + count_w
        } else {
            icon_size + gap_b + count_w
        };
        let mut x = pill_rect.center().x - total_w * 0.5;
        let count_top = row_galley_top(ui.painter(), cy, &count_galley);
        let middle = capital_middle(count_top, &count_galley, pill_num_font.size);
        paint_icon(ui, icon, Pos2::new(x + icon_size * 0.5, middle), icon_size, icon_tint);
        x += icon_size;
        if show_label {
            x += gap_a;
            let top = row_galley_top(ui.painter(), cy, &label_galley);
            ui.painter().galley(Pos2::new(x, top), label_galley, label_color);
            x += label_w + gap_b;
        } else {
            x += gap_b;
        }
        ui.painter().galley(Pos2::new(x, count_top), count_galley, p.foreground);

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
    fn task_details_show_canonical_context_percent_and_raw_counts() {
        for (used, capacity, fact, meter) in [
            (1, Some(8), "1 of 8 (12%)", Some("12% context")),
            (18, Some(8), "18 of 8 (100%)", Some("100% context")),
            (18, Some(0), "18 of 0", None),
            (18, None, "18 tokens", None),
        ] {
            let (ctx, mut state) = test_ctx_and_state();
            state.agents.get_mut("agent-0").unwrap().snapshot.last_usage = Some(
                crate::protocol::AgentUsage {
                    context_window_used_tokens: Some(used),
                    context_window_max_tokens: capacity,
                    ..Default::default()
                },
            );
            let mut out = ctx.run_ui(Default::default(), |ui| {
                ui.set_max_width(320.0);
                show_task_details(ui, &state, &state.palette, "agent-0");
            });
            out.textures_delta.clear();
            let text: Vec<_> = out.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            }).collect();
            assert!(text.contains(&fact), "{text:?}");
            assert_eq!(
                text.iter().copied().find(|label| label.ends_with("% context")),
                meter,
            );
        }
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
}
