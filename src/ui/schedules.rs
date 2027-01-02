//! Schedules, which start an agent on a timer, and heartbeats, which prompt a running one.

#[cfg(test)]
use crate::client::UiCommand;
use crate::clipboard::write_clipboard_text;
use crate::cron::{self, Picked, Repeat};
use crate::display::{
    SUMMARY_LENGTH, capitalize, clock_time, head, home_relative, model_name, plural, provider_name,
    relative_time, single_line_summary,
};
use crate::flow;
use crate::icons::{BrandIcon, Icon};
use crate::protocol::{
    ScheduleCadence, ScheduleRun, ScheduleSummary, ScheduleTarget, WorkspaceDescriptor,
};
use crate::session::{recall, remember};
use crate::sidebar_tree::identity_initial;
use crate::state::{AppState, ConnectionState, ScheduleDerivedState, ScheduleDraft};
use crate::theme::{Palette, identity_color, ui_font, ui_mono, ui_row};
use crate::toast::Toast;
use crate::ui::plugins::{PAGE_WIDTH, list_card};
use crate::ui::timeline::show_unconnected;
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, FieldStyle, FxBuildHasher, IconButton, MenuRow, SelectStyle,
    TextButton, Tone, badge, badge_width, busy_button, cached_no_wrap_galley, confirm_removal,
    copy_icon, empty_state, growing_field, hairline, loading_row, mark_copied, menu_message,
    menu_row, menu_scroll, muted, name_button, notice, page, page_header, paint_cached_text,
    paint_focus_ring, paint_hover, paint_icon, paint_project_icon, paint_provider, paint_spinner,
    paint_truncated_text, pointer_in, row_galley_top, search_field, segmented_control, select,
    show_with_end_fades, text_field, tooltip, truncated_galley, wrapped_galley,
};
use egui::{
    Align, Align2, Color32, CornerRadius, Layout, Margin, Pos2, Rect, RichText, Role, Sense,
    Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;


#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum ScheduleBucket {
    #[default]
    Active,
    Ended,
}

enum RowAction {
    ToggleExpand(String),
    RefreshLogs(String),
    Pause(String),
    Resume(String),
    RunNow(String),
    Delete(String),
    OpenAgent(String),
    OpenWorkspace(String),
    Edit(String),
}

/// A schedule as the list shows it.
struct Row<'a> {
    schedule: &'a ScheduleSummary,
    derived: ScheduleDerivedState,
    target: TargetInfo,
    workspace: Option<WorkspaceInfo>,
    cadence: String,
    expanded: bool,
    confirming: bool,
}

struct TargetInfo {
    label: String,
    provider: Option<String>,
    agent_id: Option<String>,
}

struct WorkspaceInfo {
    /// Clickable workspace ID when present in `state.workspaces`.
    workspace_id: Option<String>,
    /// Short display label (e.g. `hexu` or `hexu/feat-x`).
    label: String,
    /// Project name for search and fallback mark identity.
    project_name: String,
    /// Raw workspace display name for search when distinct from `label`.
    workspace_name: String,
    /// Full directory path when known.
    directory: Option<String>,
    /// Project ID when known, for resolving the cached project icon.
    project_id: Option<String>,
}

fn workspace_info_from_descriptor(
    state: &AppState,
    ws: &WorkspaceDescriptor,
    fallback_cwd: Option<&str>,
) -> WorkspaceInfo {
    let mut label = String::new();
    super::write_workspace_short_label(state, ws, &mut label);
    if label.is_empty() {
        label = ws.display_name().to_owned();
    }
    let project_name = super::workspace_project_name(state, ws).to_owned();
    let workspace_name = ws.display_name().to_owned();
    let dir = ws.directory();
    let directory = (!dir.is_empty())
        .then(|| dir.to_owned())
        .or_else(|| fallback_cwd.filter(|s| !s.is_empty()).map(str::to_owned));
    WorkspaceInfo {
        workspace_id: Some(ws.id.clone()),
        label,
        project_name,
        workspace_name,
        directory,
        project_id: ws.project_id.clone(),
    }
}

fn find_workspace_by_cwd<'a>(state: &'a AppState, cwd: &str) -> Option<&'a WorkspaceDescriptor> {
    let norm = cwd.trim_end_matches(['/', '\\']);
    if norm.is_empty() {
        return None;
    }
    state
        .sorted_workspace_ids
        .iter()
        .filter_map(|id| state.workspaces.get(id))
        .find(|ws| ws.directory().trim_end_matches(['/', '\\']) == norm)
        .or_else(|| {
            state
                .workspaces
                .values()
                .filter(|ws| ws.directory().trim_end_matches(['/', '\\']) == norm)
                .min_by(|a, b| a.id.cmp(&b.id))
        })
}

fn workspace_info_from_cwd(
    state: &AppState,
    cwd: &str,
    fallback_id: Option<&str>,
) -> Option<WorkspaceInfo> {
    if let Some(ws) = find_workspace_by_cwd(state, cwd) {
        return Some(workspace_info_from_descriptor(state, ws, Some(cwd)));
    }
    let norm = cwd.trim_end_matches(['/', '\\']);
    if !norm.is_empty() {
        if let Some((pid, project)) = state
            .project_by_root
            .get(norm)
            .and_then(|pid| state.projects.get(pid).map(|p| (pid, p)))
        {
            let name = project.effective_name().to_owned();
            return Some(WorkspaceInfo {
                workspace_id: None,
                label: name.clone(),
                project_name: name,
                workspace_name: String::new(),
                directory: Some(cwd.to_owned()),
                project_id: Some(pid.clone()),
            });
        }
        return Some(WorkspaceInfo {
            workspace_id: None,
            label: home_relative(Path::new(cwd)),
            project_name: String::new(),
            workspace_name: String::new(),
            directory: Some(cwd.to_owned()),
            project_id: None,
        });
    }
    fallback_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(|id| WorkspaceInfo {
            workspace_id: None,
            label: id.to_owned(),
            project_name: String::new(),
            workspace_name: String::new(),
            directory: None,
            project_id: None,
        })
}

fn resolve_workspace_from_runs(state: &AppState, schedule_id: &str) -> Option<WorkspaceInfo> {
    let logs = state.schedules.logs.get(schedule_id)?;
    let ws_id = logs
        .runs
        .iter()
        .filter_map(|run| {
            let id = run.workspace_id.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
            Some((iso_secs(&run.started_at), id))
        })
        .max_by_key(|(ts, _)| *ts)
        .map(|(_, id)| id)?;
    state
        .workspaces
        .get(ws_id)
        .map(|ws| workspace_info_from_descriptor(state, ws, None))
}

fn resolve_workspace(state: &AppState, schedule: &ScheduleSummary) -> Option<WorkspaceInfo> {
    let direct_id = schedule
        .workspace_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match &schedule.target {
        ScheduleTarget::NewAgent { config } => {
            let ws_id = direct_id.or_else(|| {
                config
                    .workspace_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
            if let Some(ws) = ws_id.and_then(|id| state.workspaces.get(id)) {
                return Some(workspace_info_from_descriptor(state, ws, Some(&config.cwd)));
            }
            workspace_info_from_cwd(state, &config.cwd, ws_id)
                .or_else(|| resolve_workspace_from_runs(state, &schedule.id))
        }
        ScheduleTarget::Agent { agent_id } => {
            let agent_cwd = state
                .agents
                .get(agent_id)
                .map(|entry| entry.snapshot.cwd.as_str());
            if let Some(ws) = direct_id.and_then(|id| state.workspaces.get(id)) {
                return Some(workspace_info_from_descriptor(state, ws, agent_cwd));
            }
            if let Some(entry) = state.agents.get(agent_id) {
                let agent_ws_id = entry
                    .snapshot
                    .workspace_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(ws) = agent_ws_id.and_then(|id| state.workspaces.get(id)) {
                    return Some(workspace_info_from_descriptor(
                        state,
                        ws,
                        Some(&entry.snapshot.cwd),
                    ));
                }
                if let Some(info) =
                    workspace_info_from_cwd(state, &entry.snapshot.cwd, agent_ws_id.or(direct_id))
                {
                    return Some(info);
                }
                if !entry.project_label.is_empty() {
                    return Some(WorkspaceInfo {
                        workspace_id: None,
                        label: entry.project_label.clone(),
                        project_name: entry.project_label.clone(),
                        workspace_name: String::new(),
                        directory: None,
                        project_id: None,
                    });
                }
            }
            resolve_workspace_from_runs(state, &schedule.id)
                .or_else(|| workspace_info_from_cwd(state, "", direct_id))
        }
        ScheduleTarget::Other => {
            if let Some(ws) = direct_id.and_then(|id| state.workspaces.get(id)) {
                return Some(workspace_info_from_descriptor(state, ws, None));
            }
            resolve_workspace_from_runs(state, &schedule.id)
                .or_else(|| workspace_info_from_cwd(state, "", direct_id))
        }
    }
}

fn workspace_tooltip(ws: &WorkspaceInfo) -> Option<String> {
    if let Some(dir) = ws.directory.as_deref().filter(|d| !d.is_empty()) {
        if ws.label.is_empty() || ws.label == dir {
            Some(dir.to_owned())
        } else {
            Some(format!("{}\n{dir}", ws.label))
        }
    } else if !ws.label.is_empty() {
        Some(ws.label.clone())
    } else {
        None
    }
}

fn resolve_target(
    state: &AppState,
    schedule: &ScheduleSummary,
    has_workspace: bool,
) -> TargetInfo {
    match &schedule.target {
        ScheduleTarget::Agent { agent_id } => {
            if let Some(entry) = state.agents.get(agent_id) {
                TargetInfo {
                    label: entry.snapshot.display_title().to_owned(),
                    provider: Some(entry.snapshot.provider.clone()),
                    agent_id: Some(agent_id.clone()),
                }
            } else {
                TargetInfo {
                    label: String::new(),
                    provider: None,
                    agent_id: None,
                }
            }
        }
        ScheduleTarget::NewAgent { config } => TargetInfo {
            label: if has_workspace {
                String::new()
            } else {
                "New agent".to_owned()
            },
            provider: (!config.provider.is_empty()).then(|| config.provider.clone()),
            agent_id: None,
        },
        ScheduleTarget::Other => TargetInfo { label: String::new(), provider: None, agent_id: None },
    }
}

fn state_tone(state: ScheduleDerivedState) -> Tone {
    match state {
        ScheduleDerivedState::Active => Tone::Success,
        ScheduleDerivedState::TargetGone => Tone::Danger,
        ScheduleDerivedState::Paused
        | ScheduleDerivedState::Expired
        | ScheduleDerivedState::Finished => Tone::Neutral,
    }
}

/// How often a schedule runs, in words where the cron expression is a common one.
pub fn format_cadence(cadence: &ScheduleCadence) -> String {
    match cadence {
        ScheduleCadence::Every { every_ms } => format_every_ms(*every_ms),
        ScheduleCadence::Cron {
            expression,
            timezone,
        } => {
            let zone = timezone.as_deref().map(str::trim).filter(|s| !s.is_empty());
            cron::describe(expression, zone.unwrap_or("UTC")).unwrap_or_else(|| {
                zone.map_or_else(|| expression.clone(), |tz| format!("{expression} ({tz})"))
            })
        }
        ScheduleCadence::Other => "Needs a newer app".to_owned(),
    }
}

fn format_every_ms(ms: u64) -> String {
    const MS_PER_SEC: u64 = 1_000;
    const MS_PER_MIN: u64 = 60_000;
    const MS_PER_HOUR: u64 = 3_600_000;
    const MS_PER_DAY: u64 = 86_400_000;

    let every = |count: u64, unit: &str| {
        if count == 1 { format!("Every {unit}") } else { format!("Every {}", plural(count as usize, unit)) }
    };
    if ms == 0 {
        return every(1, "minute");
    }
    if ms.is_multiple_of(MS_PER_DAY) {
        return every(ms / MS_PER_DAY, "day");
    }
    if ms.is_multiple_of(MS_PER_HOUR) {
        return every(ms / MS_PER_HOUR, "hour");
    }
    if ms.is_multiple_of(MS_PER_MIN) {
        return every(ms / MS_PER_MIN, "minute");
    }
    if ms < MS_PER_MIN && ms.is_multiple_of(MS_PER_SEC) {
        return every(ms / MS_PER_SEC, "second");
    }
    every(((ms + MS_PER_MIN / 2) / MS_PER_MIN).max(1), "minute")
}

/// Forward-relative description of an upcoming timestamp, such as `"in 5m"` or `"soon"`.
pub fn format_next_run(iso: &str, now_secs: i64) -> Option<String> {
    let target = parse_iso_secs(iso)?;
    let diff = target - now_secs;
    if diff <= 60 {
        return Some("soon".to_owned());
    }
    if diff < 3600 {
        return Some(format!("in {}m", (diff + 30) / 60));
    }
    if diff < 86_400 {
        return Some(format!("in {}h", (diff + 1800) / 3600));
    }
    Some(format!("in {}d", (diff + 43_200) / 86_400))
}

/// Live countdown string for the upcoming timeline banner (`"now"`, `"42s"`, `"4m 12s"`, `"2h 15m"`).
pub fn format_live_countdown(iso: &str, now_secs: i64) -> Option<String> {
    let target = parse_iso_secs(iso)?;
    let diff = target - now_secs;
    if diff <= 0 {
        return Some("now".to_owned());
    }
    if diff < 60 {
        return Some(format!("{diff}s"));
    }
    if diff < 3600 {
        let mins = diff / 60;
        let secs = diff % 60;
        return Some(if secs == 0 {
            format!("{mins}m")
        } else {
            format!("{mins}m {secs:02}s")
        });
    }
    if diff < 86_400 {
        let hours = diff / 3600;
        let mins = (diff % 3600) / 60;
        return Some(if mins == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h {mins}m")
        });
    }
    let days = diff / 86_400;
    let hours = (diff % 86_400) / 3600;
    Some(if hours == 0 {
        format!("{days}d")
    } else {
        format!("{days}d {hours}h")
    })
}

/// Fraction (`0.0..=1.0`) of the current timer cycle elapsed toward `next_run_at`.
pub fn cycle_progress(schedule: &ScheduleSummary, now_secs: i64) -> Option<f32> {
    let next = parse_iso_secs(schedule.next_run_at.as_deref()?)?;
    let (start, span) = match &schedule.cadence {
        ScheduleCadence::Every { every_ms } if *every_ms >= 1_000 => {
            let span = (*every_ms / 1_000) as i64;
            (next - span, span)
        }
        _ => {
            let start = schedule
                .last_run_at
                .as_deref()
                .and_then(parse_iso_secs)
                .or_else(|| parse_iso_secs(&schedule.created_at))?;
            (start, next - start)
        }
    };
    if span <= 0 {
        return None;
    }
    Some(((now_secs - start) as f32 / span as f32).clamp(0.0, 1.0))
}

/// Chooses the tightest horizon window and labeled ticks that fit upcoming active runs.
fn timeline_window(max_offset_secs: i64) -> (i64, [&'static str; 5]) {
    if max_offset_secs <= 3_600 {
        (3_600, ["Now", "+15m", "+30m", "+45m", "+1h"])
    } else if max_offset_secs <= 28_800 {
        (28_800, ["Now", "+2h", "+4h", "+6h", "+8h"])
    } else if max_offset_secs <= 86_400 {
        (86_400, ["Now", "+6h", "+12h", "+18h", "+24h"])
    } else if max_offset_secs <= 691_200 {
        (691_200, ["Now", "+2d", "+4d", "+6d", "+8d"])
    } else {
        (2_592_000, ["Now", "+1w", "+2w", "+3w", "+30d"])
    }
}

fn run_duration_secs(started_at: &str, ended_at: Option<&str>) -> Option<i64> {
    let start = parse_iso_secs(started_at)?;
    let end = parse_iso_secs(ended_at?)?;
    Some((end - start).max(0))
}

fn format_ago(iso: &str, now_secs: i64) -> Option<String> {
    let ts = parse_iso_secs(iso)?;
    let rel = relative_time(ts, now_secs);
    if rel == "now" {
        Some("just now".to_owned())
    } else {
        Some(format!("{rel} ago"))
    }
}

fn format_run_duration(started_at: &str, ended_at: Option<&str>) -> Option<String> {
    let secs = run_duration_secs(started_at, ended_at)?;
    Some(match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m {}s", secs / 60, secs % 60),
        _ => format!("{}h {}m", secs / 3600, (secs % 3600) / 60),
    })
    .map(|took| took.trim_end_matches(" 0s").trim_end_matches(" 0m").to_owned())
}

const ISO_CACHE_CAP: usize = 4_096;

#[derive(Default)]
struct IsoTimestampCache {
    entries: std::collections::HashMap<String, Option<i64>, FxBuildHasher>,
    #[cfg(test)]
    hits: u64,
    #[cfg(test)]
    misses: u64,
}

thread_local! {
    static ISO_SECS_CACHE: std::cell::RefCell<IsoTimestampCache> =
        std::cell::RefCell::new(IsoTimestampCache::default());
}

/// Pure, bounded cross-frame cache for parsing ISO-8601 schedule timestamps into Unix seconds.
/// Keyed by the exact input string so every input read is part of the cache key.
fn parse_iso_secs(iso: &str) -> Option<i64> {
    if iso.is_empty() {
        return None;
    }
    ISO_SECS_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(&cached) = cache.entries.get(iso) {
            #[cfg(test)]
            {
                cache.hits += 1;
            }
            return cached;
        }
        #[cfg(test)]
        {
            cache.misses += 1;
        }
        let parsed = iso
            .parse::<jiff::Timestamp>()
            .ok()
            .map(jiff::Timestamp::as_second);
        if cache.entries.len() >= ISO_CACHE_CAP {
            cache.entries.clear();
        }
        cache.entries.insert(iso.to_owned(), parsed);
        parsed
    })
}

fn iso_secs(iso: &str) -> i64 {
    parse_iso_secs(iso).unwrap_or(0)
}

fn card_radius(p: &Palette, radius: u8) -> CornerRadius {
    if p.macos9 || p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(radius.min(4))
    } else {
        CornerRadius::same(radius)
    }
}

/// Zero-allocation ASCII case-insensitive substring check (`needle_lower` must already be lowercase).
fn contains_ascii_ci(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let hay = haystack.as_bytes();
    let needle = needle_lower.as_bytes();
    if needle.len() > hay.len() {
        return false;
    }
    hay.windows(needle.len())
        .any(|window| window.iter().zip(needle).all(|(&a, &b)| a.to_ascii_lowercase() == b))
}

fn matches_query(
    state: &AppState,
    schedule: &ScheduleSummary,
    query: &str,
) -> bool {
    if query.is_empty() {
        return true;
    }
    let kind = if schedule.is_heartbeat() {
        "heartbeat"
    } else {
        "schedule"
    };
    let title = schedule.display_title();
    if [
        title.as_str(),
        schedule.prompt.as_str(),
        kind,
        schedule.id.as_str(),
    ]
    .into_iter()
    .any(|text| contains_ascii_ci(text, query))
    {
        return true;
    }
    let workspace = resolve_workspace(state, schedule);
    let target = resolve_target(state, schedule, workspace.is_some());
    let cadence = format_cadence(&schedule.cadence);
    let ws_label = workspace.as_ref().map_or("", |ws| ws.label.as_str());
    let ws_project = workspace.as_ref().map_or("", |ws| ws.project_name.as_str());
    let ws_name = workspace.as_ref().map_or("", |ws| ws.workspace_name.as_str());
    let ws_dir = workspace
        .as_ref()
        .and_then(|ws| ws.directory.as_deref())
        .unwrap_or("");
    [
        target.label.as_str(),
        ws_label,
        ws_project,
        ws_name,
        ws_dir,
        cadence.as_str(),
    ]
    .into_iter()
    .any(|text| contains_ascii_ci(text, query))
}

/// Switches the Schedules view to current schedules filtered to `agent_id` and expands its first
/// runnable heartbeat when present.
pub fn focus_agent_heartbeats(state: &AppState, agent_id: &str) {
    let filter = state
        .agents
        .get(agent_id)
        .map(|entry| entry.snapshot.display_title().to_owned())
        .unwrap_or_default();
    let first = state
        .schedules
        .items
        .iter()
        .find(|s| {
            matches!(&s.target, ScheduleTarget::Agent { agent_id: id } if id == agent_id)
                && state.schedule_derived_state(s).is_runnable()
        })
        .map(|s| s.id.clone());
    remember("schedules/bucket", ScheduleBucket::Active);
    remember("schedules/filter", filter);
    remember("schedules/expanded", first);
    remember("schedules/confirm_delete", None::<String>);
}

/// The schedules and heartbeats of the daemon.
pub fn show_schedules_screen(ui: &mut Ui, state: &mut AppState) {
    // Keep relative countdowns and standing state fresh while the view is open.
    let connected = matches!(state.connection, ConnectionState::Connected(_));
    if connected {
        state.refresh_schedules_if_due();
    }

    let p = state.palette;
    let mut bucket = recall::<ScheduleBucket>("schedules/bucket").unwrap_or_default();
    let mut filter = recall::<String>("schedules/filter").unwrap_or_default();
    let mut expanded_id = recall::<Option<String>>("schedules/expanded").unwrap_or(None);
    let mut confirming_delete =
        recall::<Option<String>>("schedules/confirm_delete").unwrap_or(None);

    let mut refresh = false;
    let mut action: Option<RowAction> = None;

    page(ui, "hexu_schedules_screen", PAGE_WIDTH, |ui| {
        let subtitle = "Start or resume agents on a schedule.";
        page_header(ui, &p, "Schedules", subtitle, |ui| {
            let narrow = ui.available_width() < ui_row(250.0);
            ui.add_enabled_ui(connected, |ui| {
                refresh = if narrow {
                    IconButton::new(Icon::RefreshCw, "Refresh").show(ui, &p).clicked()
                } else {
                    let button = TextButton::new(ButtonKind::Secondary, "Refresh").icon(Icon::RefreshCw);
                    button.show(ui, &p).clicked()
                };
                let new = TextButton::new(ButtonKind::Primary, "New schedule").icon(Icon::Plus);
                if new.show(ui, &p).clicked() {
                    open_new_editor(state);
                }
            });
        });
        show_editor(ui, state, &p, connected);

        if !connected && !state.schedules.loaded {
            show_unconnected(ui, state, &p);
            return;
        }
        if !state.schedules.loaded && state.schedules.loading {
            ui.add_space(72.0);
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                paint_spinner(
                    ui.painter(),
                    rect.center(),
                    8.0,
                    p.accent_bright,
                    state.anim_time(),
                );
                ui.label(muted(&p, "Loading schedules…"));
            });
            return;
        }

        if let Some(error) = &state.schedules.error {
            notice(ui, &p, Icon::CircleAlert, Tone::Danger, error);
            if !state.schedules.loaded {
                ui.add_space(12.0);
                if TextButton::new(ButtonKind::Secondary, "Try again")
                    .icon(Icon::RefreshCw)
                    .show(ui, &p)
                    .clicked()
                {
                    refresh = true;
                }
                return;
            }
            ui.add_space(12.0);
        }

        if state.schedules.items.is_empty() {
            let detail = "Create one, or ask an agent to do something on a timer.";
            let create = (connected && state.schedules.editor.is_none())
                .then(|| TextButton::new(ButtonKind::Secondary, "New schedule").icon(Icon::Plus));
            if empty_state(ui, &p, Icon::Clock, "No schedules yet", detail, create) {
                open_new_editor(state);
                ui.ctx().request_repaint();
            }
            return;
        }

        let now = state.frame_now_secs;
        let mut active_count = 0usize;
        let mut paused_count = 0usize;
        let mut heartbeat_count = 0usize;
        let mut ended_count = 0usize;
        let mut imminent = false;
        let mut classified: Vec<(&ScheduleSummary, ScheduleDerivedState, Option<i64>)> =
            Vec::with_capacity(state.schedules.items.len());
        for schedule in &state.schedules.items {
            let derived = state.schedule_derived_state(schedule);
            let next_run_secs = if derived == ScheduleDerivedState::Active {
                schedule.next_run_at.as_deref().and_then(parse_iso_secs)
            } else {
                None
            };
            if derived == ScheduleDerivedState::Active {
                active_count += 1;
                if schedule.is_heartbeat() {
                    heartbeat_count += 1;
                }
                if next_run_secs.is_some_and(|ts| ts - now <= 120) {
                    imminent = true;
                }
            } else if derived == ScheduleDerivedState::Paused {
                paused_count += 1;
            } else {
                ended_count += 1;
            }
            classified.push((schedule, derived, next_run_secs));
        }
        ui.ctx()
            .request_repaint_after(Duration::from_secs(if imminent { 1 } else { 5 }));

        if let Some(picked_id) = show_upcoming_timeline(
            ui,
            state,
            &p,
            &classified,
            now,
            expanded_id.as_deref(),
            active_count,
            paused_count,
            heartbeat_count,
        ) {
            bucket = ScheduleBucket::Active;
            action = Some(RowAction::ToggleExpand(picked_id));
        }

        let runnable_count = active_count + paused_count;
        let active_label = format!("Current {runnable_count}");
        let ended_label = format!("Ended {ended_count}");
        let search_width = ui.available_width().min(220.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(10.0, 6.0);
            let choices = [
                (ScheduleBucket::Active, active_label.as_str()),
                (ScheduleBucket::Ended, ended_label.as_str()),
            ];
            if let Some(picked) = segmented_control(ui, &p, &choices, bucket) {
                bucket = picked;
                confirming_delete = None;
            }
            let gap = (ui.available_rect_before_wrap().width()
                - search_width
                - ui.spacing().item_spacing.x)
                .floor();
            if gap > 0.0 {
                ui.add_space(gap);
            }
            if search_field(ui, &p, "schedules_filter", &mut filter, "Filter schedules", search_width).changed() {
                confirming_delete = None;
            }
        });
        ui.add_space(12.0);

        let query = filter.trim().to_ascii_lowercase();
        let mut visible: Vec<_> = classified
            .into_iter()
            .filter(|(schedule, derived, _)| {
                let in_bucket = match bucket {
                    ScheduleBucket::Active => derived.is_runnable(),
                    ScheduleBucket::Ended => !derived.is_runnable(),
                };
                in_bucket && matches_query(state, schedule, &query)
            })
            .collect();

        visible.sort_by_cached_key(|(schedule, derived, next_run_secs)| {
            let schedule = *schedule;
            let rank = match derived {
                ScheduleDerivedState::Active => 0u8,
                ScheduleDerivedState::Paused => 1,
                ScheduleDerivedState::TargetGone => 2,
                ScheduleDerivedState::Expired => 3,
                ScheduleDerivedState::Finished => 4,
            };
            let next_run = next_run_secs.unwrap_or(i64::MAX);
            (rank, next_run, std::cmp::Reverse(iso_secs(&schedule.created_at)), schedule.id.as_str())
        });

        if visible.is_empty() {
            let (title, detail) = if !query.is_empty() {
                (
                    "No matching schedules",
                    "Try a name, prompt, workspace, or time.",
                )
            } else if bucket == ScheduleBucket::Active {
                (
                    "No active schedules",
                    "Schedules that ran out are under Ended.",
                )
            } else {
                (
                    "No ended schedules",
                    "Schedules that expired, finished, or lost their agent appear here.",
                )
            };
            let clear = (!query.is_empty())
                .then(|| TextButton::new(ButtonKind::Secondary, "Clear filter"));
            if empty_state(ui, &p, Icon::Clock, title, detail, clear) {
                filter.clear();
                ui.ctx().request_repaint();
            }
            return;
        }

        list_card(ui, &p, |ui| {
            let total = visible.len();
            let last = total - 1;
            let expanded_idx = expanded_id
                .as_deref()
                .and_then(|id| visible.iter().position(|(s, _, _)| s.id == id));
            let row_h = ui_row(52.0);
            let stride = row_h + 1.0;
            let clip = ui.clip_rect();
            let corner = if p.macos9 || p.win2k || p.nextstep {
                0
            } else if p.winxp {
                4
            } else {
                7
            };

            let mut render_row = |ui: &mut Ui, i: usize, expanded: bool| {
                let (schedule, derived, _) = visible[i];
                let confirming = confirming_delete.as_ref() == Some(&schedule.id);
                let workspace = resolve_workspace(state, schedule);
                let target = resolve_target(state, schedule, workspace.is_some());
                let cadence = format_cadence(&schedule.cadence);
                let (top, bottom) = (u8::from(i == 0) * corner, u8::from(i == last && !expanded) * corner);
                let corners = CornerRadius { nw: top, ne: top, sw: bottom, se: bottom };
                let row = Row { schedule, derived, target, workspace, cadence, expanded, confirming };
                let picked = show_schedule_row(ui, state, &p, &row, corners, connected, &mut confirming_delete);
                action = picked.or(action.take());
            };

            let render_collapsed_slice = |ui: &mut Ui,
                                          start_idx: usize,
                                          end_idx: usize,
                                          render: &mut dyn FnMut(&mut Ui, usize, bool)| {
                let count = end_idx - start_idx;
                if count == 0 {
                    return;
                }
                let leading_hairline = start_idx > 0;
                let block_top = ui.cursor().top();
                let total_h = if leading_hairline {
                    count as f32 * stride
                } else {
                    count as f32 * stride - 1.0
                };
                // Find the sub-range intersecting `clip` with 1-row overscan.
                let first_rel = ((clip.top() - block_top - stride) / stride).floor().max(0.0) as usize;
                let end_rel = (((clip.bottom() - block_top + stride) / stride).ceil().max(0.0) as usize).min(count);
                if first_rel >= end_rel {
                    ui.add_space(total_h);
                    return;
                }
                if first_rel > 0 {
                    let skip_h = if leading_hairline {
                        first_rel as f32 * stride
                    } else {
                        first_rel as f32 * stride - 1.0
                    };
                    ui.add_space(skip_h);
                }
                for rel in first_rel..end_rel {
                    let i = start_idx + rel;
                    if i > 0 {
                        hairline(ui, &p);
                    }
                    render(ui, i, false);
                }
                if end_rel < count {
                    ui.add_space((count - end_rel) as f32 * stride);
                }
            };

            if let Some(exp) = expanded_idx {
                render_collapsed_slice(ui, 0, exp, &mut render_row);
                if exp > 0 {
                    hairline(ui, &p);
                }
                render_row(ui, exp, true);
                render_collapsed_slice(ui, exp + 1, total, &mut render_row);
            } else {
                render_collapsed_slice(ui, 0, total, &mut render_row);
            }
        });
    });

    // Kept open across a restart, or since before the connection was there.
    if connected
        && let Some(id) = &expanded_id
        && !state.schedules.logs.contains_key(id)
        && state.schedules.items.iter().any(|schedule| schedule.id == *id)
    {
        state.fetch_schedule_logs(id.clone());
    }
    if refresh {
        state.show_toast(Toast::working("Refreshing schedules"));
        state.refresh_schedules();
        if let Some(ref id) = expanded_id {
            state.fetch_schedule_logs(id.clone());
        }
    }

    match action {
        Some(RowAction::ToggleExpand(id)) => {
            if expanded_id.as_deref() == Some(id.as_str()) {
                expanded_id = None;
            } else {
                expanded_id = Some(id.clone());
                state.fetch_schedule_logs(id);
            }
            confirming_delete = None;
        }
        Some(RowAction::RefreshLogs(id)) => {
            state.fetch_schedule_logs(id);
        }
        Some(RowAction::Pause(id)) => {
            confirming_delete = None;
            state.pause_schedule(id);
        }
        Some(RowAction::Resume(id)) => {
            confirming_delete = None;
            state.resume_schedule(id);
        }
        Some(RowAction::RunNow(id)) => {
            confirming_delete = None;
            state.run_schedule_once(id);
        }
        Some(RowAction::Delete(id)) => {
            confirming_delete = None;
            if expanded_id.as_deref() == Some(id.as_str()) {
                expanded_id = None;
            }
            state.delete_schedule(id);
        }
        Some(RowAction::OpenAgent(agent_id)) => {
            state.select_agent(agent_id);
        }
        Some(RowAction::OpenWorkspace(workspace_id)) => {
            state.select_workspace(workspace_id);
        }
        Some(RowAction::Edit(id)) => {
            confirming_delete = None;
            let schedule = state.schedules.items.iter().find(|s| s.id == id);
            state.schedules.editor = schedule.map(|s| ScheduleDraft {
                wants_focus: true,
                ..edit_draft(s)
            });
        }
        None => {}
    }

    remember("schedules/bucket", bucket);
    remember("schedules/filter", filter);
    remember("schedules/expanded", expanded_id);
    remember("schedules/confirm_delete", confirming_delete);
}

fn local_zone() -> String {
    jiff::tz::TimeZone::system().iana_name().unwrap_or("UTC").to_owned()
}

/// Opens the schedule creation editor with focus on its first field.
pub(super) fn open_new_editor(state: &mut AppState) {
    state.schedules.editor = Some(ScheduleDraft { wants_focus: true, ..new_draft(state) });
}

fn new_draft(state: &AppState) -> ScheduleDraft {
    ScheduleDraft {
        picked: Picked { repeat: Repeat::Weekly, ..Picked::default() },
        timezone: local_zone(),
        cwd: state
            .projects
            .values()
            .min_by_key(|p| p.effective_name())
            .map(|p| p.project_root_path.clone())
            .unwrap_or_default(),
        provider: usable_providers(state).next().unwrap_or_default().to_owned(),
        ..Default::default()
    }
}

fn edit_draft(schedule: &ScheduleSummary) -> ScheduleDraft {
    let (when, timezone) = match &schedule.cadence {
        ScheduleCadence::Cron { expression, timezone } => {
            (expression.clone(), timezone.clone().unwrap_or_else(|| "UTC".to_owned()))
        }
        ScheduleCadence::Every { .. } | ScheduleCadence::Other => (String::new(), local_zone()),
    };
    let picked = Picked::from_expression(&when);
    let when = if picked.is_none() && !when.is_empty() { cron::plain(&when) } else { when };
    ScheduleDraft {
        picked: picked.unwrap_or_default(),
        id: Some(schedule.id.clone()),
        name: schedule.name.clone().unwrap_or_default(),
        prompt: schedule.prompt.clone(),
        when,
        timezone,
        ..Default::default()
    }
}

fn usable_providers(state: &AppState) -> impl Iterator<Item = &str> {
    state
        .providers
        .iter()
        .filter(|entry| entry.enabled != Some(false) && entry.error.is_none())
        .map(|entry| entry.provider.as_str())
}

/// What to send for `draft`, or what is still wrong with it. `old` is the schedule being edited.
fn save_fields(draft: &ScheduleDraft, old: Option<&ScheduleSummary>) -> Result<Value, String> {
    let prompt = draft.prompt.trim();
    if prompt.is_empty() {
        return Err("Say what the agent should do".to_owned());
    }
    let name = draft.name.trim();
    let keeps_interval = draft.picked.repeat == Repeat::Custom
        && draft.when.trim().is_empty()
        && old.is_some_and(|s| !matches!(s.cadence, ScheduleCadence::Cron { .. }));
    let mut fields = json!({ "prompt": prompt });
    if !keeps_interval {
        let expression = chosen(draft)?;
        let zone = draft.timezone.trim();
        jiff::tz::TimeZone::get(zone).map_err(|_| format!("\"{zone}\" is not a time zone"))?;
        let cadence = json!({ "type": "cron", "expression": expression, "timezone": zone });
        // Omit unchanged cadence so saving doesn't move the next run.
        let same = old.is_some_and(|s| matches!(&s.cadence, ScheduleCadence::Cron { expression: e, timezone: z }
            if *e == expression && z.as_deref().unwrap_or("UTC") == zone));
        if !same {
            fields["cadence"] = cadence;
        }
    }
    if let Some(id) = &draft.id {
        fields["scheduleId"] = json!(id);
        fields["name"] = if name.is_empty() { Value::Null } else { json!(name) };
    } else {
        if draft.cwd.is_empty() || draft.provider.is_empty() {
            return Err("Pick a workspace and a provider".to_owned());
        }
        if !name.is_empty() {
            fields["name"] = json!(name);
        }
        fields["target"] = json!({
            "type": "new-agent",
            "config": { "provider": draft.provider, "cwd": draft.cwd },
        });
    }
    Ok(fields)
}

/// The cron expression that the draft stands for now.
fn chosen(draft: &ScheduleDraft) -> Result<String, String> {
    match draft.picked.repeat {
        Repeat::Custom => cron::read(&draft.when),
        _ => draft.picked.expression(),
    }
}

/// Width below which form inputs stack under labels.
const NARROW_FORM: f32 = 460.0;

/// A row of the form: what is asked at the left, and the answer beside it. In a narrow page the
/// answer goes below.
fn form_row(ui: &mut Ui, p: &Palette, label: &str, answer: impl FnOnce(&mut Ui)) {
    const LABEL: f32 = 92.0;
    let height = ui_row(CONTROL_HEIGHT);
    if ui.available_width() < NARROW_FORM {
        if !label.is_empty() {
            ui.label(muted(p, label));
        }
        answer(ui);
        return;
    }
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui_row(LABEL), height), Sense::hover());
        let font = ui_font(Weight::Regular, 13.0);
        paint_truncated_text(ui.painter(), rect.left(), rect.center().y, rect.width(), label, font, p.foreground_muted);
        ui.vertical(answer);
    });
}

/// A button that stays tinted while it is on.
fn chip(ui: &mut Ui, p: &Palette, label: &str, on: bool) -> bool {
    let font = ui_font(Weight::Medium, 13.0);
    let measure = cached_no_wrap_galley(ui.painter(), label, font.clone(), p.foreground);
    let size = Vec2::new((measure.size().x + 20.0).ceil(), ui_row(CONTROL_HEIGHT));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    crate::render_cache::record_widget(&resp);
    let hot = resp.hovered() || resp.has_focus();
    let enabled = ui.is_enabled();
    let on_fill = p.accent_tint(0.16);
    let color = if !enabled {
        p.foreground_extra_muted
    } else if on {
        p.status_text(p.foreground, p.block_fill().blend(on_fill))
    } else if hot {
        p.foreground
    } else {
        p.foreground_muted
    };
    let galley = if color == p.foreground {
        measure
    } else {
        cached_no_wrap_galley(ui.painter(), label, font, color)
    };
    let radius = card_radius(p, 6);
    if on {
        ui.painter().rect_filled(rect, radius, on_fill);
    }
    paint_hover(ui, p, resp.id, rect, radius, hot && enabled);
    let edge = if resp.has_focus() {
        p.border_focus
    } else if on {
        if p.high_contrast { p.accent } else { p.accent_tint(0.6) }
    } else {
        p.border
    };
    ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, edge), StrokeKind::Inside);
    let at = Pos2::new(rect.center().x - galley.size().x * 0.5, row_galley_top(ui.painter(), rect.center().y, &galley));
    ui.painter().galley(at, galley, color);
    resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, ui.is_enabled(), on, label));
    resp.clicked()
}

/// Chip row selecting `value`.
fn chips(ui: &mut Ui, p: &Palette, choices: &[(u32, &str)], value: &mut u32) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        for &(choice, label) in choices {
            if chip(ui, p, label, *value == choice) {
                *value = choice;
            }
        }
    });
}

const fn plain_field() -> FieldStyle {
    FieldStyle { mono: false, password: false, inset: 0.0 }
}

/// The buttons that pick when to run, and a sentence that says it back. `kept` says what stays if
/// nothing is picked.
fn show_when(ui: &mut Ui, p: &Palette, draft: &mut ScheduleDraft, kept: Option<&str>) {
    let repeats = [
        (Repeat::Minutes, "Minutes"),
        (Repeat::Hourly, "Hourly"),
        (Repeat::Daily, "Daily"),
        (Repeat::Weekly, "Weekly"),
        (Repeat::Monthly, "Monthly"),
        (Repeat::Custom, "Other"),
    ];
    form_row(ui, p, "Repeat", |ui| {
        if let Some(repeat) = segmented_control(ui, p, &repeats, draft.picked.repeat) {
            // What was picked so far is where typing starts.
            if repeat == Repeat::Custom
                && let Ok(expression) = draft.picked.expression()
            {
                draft.when = cron::plain(&expression);
            }
            draft.picked.repeat = repeat;
        }
    });
    let picked = &mut draft.picked;
    match picked.repeat {
        Repeat::Minutes => form_row(ui, p, "Every", |ui| {
            chips(ui, p, &[(5, "5 min"), (10, "10 min"), (15, "15 min"), (30, "30 min")], &mut picked.every);
        }),
        Repeat::Hourly => form_row(ui, p, "At minute", |ui| {
            chips(ui, p, &[(0, ":00"), (15, ":15"), (30, ":30"), (45, ":45")], &mut picked.past);
        }),
        Repeat::Weekly => form_row(ui, p, "On", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                // Monday first; bit 0 is Sunday.
                for (day, label) in [(1, "Mon"), (2, "Tue"), (3, "Wed"), (4, "Thu"), (5, "Fri"), (6, "Sat"), (0, "Sun")] {
                    if chip(ui, p, label, picked.days & (1 << day) != 0) {
                        picked.days ^= 1 << day;
                    }
                }
            });
        }),
        Repeat::Monthly => form_row(ui, p, "On day", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.set_min_height(ui_row(CONTROL_HEIGHT));
                let style = SelectStyle {
                    width: Some(80.0),
                    max_text_width: 60.0,
                    menu_width: 100.0,
                    ..Default::default()
                };
                select(ui, p, "schedule_date", &picked.date.to_string(), style, |ui| {
                    menu_scroll(ui, p, 240.0, |ui| {
                        for date in 1..=31 {
                            let label = date.to_string();
                            let row = MenuRow { label: &label, selected: picked.date == date, ..Default::default() };
                            if menu_row(ui, p, row).clicked() {
                                picked.date = date;
                            }
                        }
                    });
                });
                if picked.date > 28 {
                    ui.label(muted(p, "Months without that day are skipped."));
                }
            });
        }),
        Repeat::Daily => {}
        Repeat::Custom => form_row(ui, p, "When", |ui| {
            let hint = "weekdays at 9:30, every 2 hours, on the 1st at noon";
            let width = ui.available_width();
            text_field(ui, p, "schedule_when", &mut draft.when, hint, width, plain_field());
        }),
    }
    if matches!(draft.picked.repeat, Repeat::Daily | Repeat::Weekly | Repeat::Monthly) {
        form_row(ui, p, "At", |ui| {
            text_field(ui, p, "schedule_time", &mut draft.picked.time, "9:00 or 5 pm", 120.0, plain_field());
        });
    }

    let zone = draft.timezone.trim();
    let zone_valid = !zone.is_empty() && jiff::tz::TimeZone::get(zone).is_ok();
    let untold = draft.picked.repeat == Repeat::Custom && draft.when.trim().is_empty();
    let danger_text = p.status_text(p.status_danger, p.block_fill());
    let (said, color) = match (kept, chosen(draft)) {
        (Some(kept), _) if untold => {
            (format!("{kept}. Pick how often to change that."), p.foreground_muted)
        }
        (_, Ok(_)) if !zone_valid => {
            let msg = if zone.is_empty() {
                "Pick a time zone".to_owned()
            } else {
                format!("\"{zone}\" is not a time zone")
            };
            (msg, danger_text)
        }
        (_, Ok(expression)) => {
            let said = cron::describe(&expression, &format!("({zone} time)"))
                .unwrap_or_else(|| format!("{expression} ({zone})"));
            (format!("Runs: {said}"), p.foreground)
        }
        (_, Err(reason)) if untold => (reason, p.foreground_muted),
        (_, Err(reason)) => (reason, danger_text),
    };
    // On a line of its own the text of a borderless button looks indented.
    let toggle_kind = if ui.available_width() < NARROW_FORM { ButtonKind::Secondary } else { ButtonKind::Ghost };
    form_row(ui, p, "", |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.set_min_height(ui_row(CONTROL_HEIGHT));
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.add(egui::Label::new(muted(p, &said).color(color)).wrap());
            let toggle = if draft.details { "Hide details" } else { "Time zone and cron" };
            if TextButton::new(toggle_kind, toggle).show(ui, p).clicked() {
                draft.details = !draft.details;
            }
        });
        if draft.details {
            show_details(ui, p, draft);
        }
    });
}

/// Time zone and cron input with field legend.
fn show_details(ui: &mut Ui, p: &Palette, draft: &mut ScheduleDraft) {
    let small = ui_font(Weight::Regular, 12.0);
    let width = ui.available_width().min(260.0);
    ui.label(muted(p, "Time zone"));
    text_field(ui, p, "schedule_zone", &mut draft.timezone, "Such as UTC or Europe/Paris", width, plain_field());
    if let Ok(expression) = chosen(draft) {
        ui.label(egui::RichText::new(&expression).font(ui_mono(12.0)).color(p.accent_text()));
        egui::Grid::new("schedule_cron_fields").num_columns(3).spacing([14.0, 2.0]).show(ui, |ui| {
            for (name, value, meaning) in cron::explain(&expression).into_iter().flatten() {
                ui.label(muted(p, name).font(small.clone()));
                ui.label(egui::RichText::new(value).font(ui_mono(12.0)).color(p.foreground));
                ui.label(muted(p, &meaning).font(small.clone()));
                ui.end_row();
            }
        });
    }
    ui.add(egui::Label::new(muted(p, cron::SYNTAX).font(small)).wrap());
}

/// Create/edit schedule form above list.
fn show_editor(ui: &mut Ui, state: &mut AppState, p: &Palette, connected: bool) {
    let Some(mut draft) = state.schedules.editor.take() else {
        return;
    };
    let old = draft.id.as_ref().and_then(|id| state.schedules.items.iter().find(|s| s.id == *id));
    let fields = save_fields(&draft, old);
    let kept = old.and_then(|s| match s.cadence {
        ScheduleCadence::Cron { .. } => None,
        ScheduleCadence::Every { .. } => Some(format!("Runs {}", format_cadence(&s.cadence).to_lowercase())),
        ScheduleCadence::Other => Some("This app does not know when it runs".to_owned()),
    });
    let (mut save, mut cancel, mut compress) = (false, false, false);
    list_card(ui, p, |ui| {
        egui::Frame::new().inner_margin(Margin::same(14)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;
            let title = if draft.id.is_some() { "Edit schedule" } else { "New schedule" };
            ui.label(
                RichText::new(title)
                    .font(ui_font(Weight::SemiBold, 14.0))
                    .color(p.foreground),
            );
            ui.add_enabled_ui(!draft.saving, |ui| {
                form_row(ui, p, "Task", |ui| {
                    let example = "Such as: check for new bug reports and summarize them";
                    let width = ui.available_width();
                    let field = growing_field(ui, p, "schedule_prompt_edit", &mut draft.prompt, example, width);
                    if std::mem::take(&mut draft.wants_focus) {
                        field.request_focus();
                    }
                    if field.changed() && let Some(request) = &mut draft.compression {
                        request.edited = true;
                    }
                    let available = state.schedule_compression_available();
                    let response = show_compress_button(ui, p, &draft, available);
                    let tip = if available {
                        "Ask the Manager to shorten the task and keep its meaning"
                    } else {
                        "Needs a connected host that runs the Manager plugin"
                    };
                    compress = tooltip(response, p, tip, None).clicked();
                });
                form_row(ui, p, "Name", |ui| {
                    let width = ui.available_width();
                    text_field(ui, p, "schedule_name", &mut draft.name, "Optional", width, plain_field());
                });
                if draft.id.is_none() {
                    form_row(ui, p, "Runs in", |ui| show_target(ui, state, p, &mut draft));
                }
                show_when(ui, p, &mut draft, kept.as_deref());
            });
            if let Some(problem) = &draft.error {
                form_row(ui, p, "", |ui| {
                    let danger = p.status_text(p.status_danger, p.block_fill());
                    ui.add(egui::Label::new(muted(p, problem).color(danger)).wrap());
                });
            }
            ui.add_space(4.0);
            form_row(ui, p, "", |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.set_min_height(ui_row(CONTROL_HEIGHT));
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    let ready = connected && state.schedules.saving_seq.is_none() && fields.is_ok();
                    ui.add_enabled_ui(ready, |ui| {
                        let label = if draft.saving { "Saving" } else { "Save" };
                        let button = busy_button(TextButton::new(ButtonKind::Primary, label), draft.saving);
                        save = button.show(ui, p).clicked();
                    });
                    cancel = TextButton::new(ButtonKind::Secondary, "Cancel").show(ui, p).clicked();
                    // Schedule timing and time zone errors are already shown above.
                    if !connected {
                        ui.add(egui::Label::new(muted(p, "Connect to a host to save.")).wrap());
                    } else if let Err(missing) = &fields
                        && chosen(&draft).is_ok()
                        && jiff::tz::TimeZone::get(draft.timezone.trim()).is_ok()
                    {
                        ui.add(egui::Label::new(muted(p, missing)).wrap());
                    }
                });
            });
        });
    });
    ui.add_space(12.0);
    if cancel {
        return;
    }
    state.schedules.editor = Some(draft);
    if save && let Ok(fields) = fields {
        state.save_schedule(fields);
    }
    if compress && !save {
        state.compress_schedule_prompt();
    }
}

fn show_compress_button(ui: &mut Ui, p: &Palette, draft: &ScheduleDraft, available: bool) -> egui::Response {
    let button = if draft.compression.is_some() {
        busy_button(TextButton::new(ButtonKind::Secondary, "Compressing"), true)
    } else {
        TextButton::new(ButtonKind::Secondary, "Compress").icon(Icon::Sparkles)
    };
    button.enabled(available && draft.can_compress()).show(ui, p)
}

/// Workspace and provider pickers for a new schedule.
fn show_target(ui: &mut Ui, state: &AppState, p: &Palette, draft: &mut ScheduleDraft) {
    let width = ((ui.available_width() - 8.0) * 0.5).floor().clamp(80.0, 220.0);
    let style = |icon, brand| SelectStyle {
        icon: Some(icon),
        brand,
        width: Some(width),
        max_text_width: (width - 20.0).max(20.0),
        menu_width: 260.0,
        ..Default::default()
    };
    let provider_label = if draft.provider.is_empty() {
        "Provider".to_owned()
    } else {
        provider_name(&state.providers, &draft.provider)
    };
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
        super::workspace_picker::directory(ui, state, p, "schedule_project", width, &mut draft.cwd);
        let icon = Icon::for_provider(&draft.provider);
        let brand = BrandIcon::for_provider(&draft.provider);
        select(ui, p, "schedule_provider", &provider_label, style(icon, brand), |ui| {
            if usable_providers(state).next().is_none() {
                menu_message(ui, p, "No enabled providers");
                return;
            }
            crate::ui::new_workspace::show_cloud_separated(
                ui,
                p,
                usable_providers(state),
                |provider| crate::display::is_cloud_provider(provider),
                |ui, provider| {
                    let label = provider_name(&state.providers, provider);
                    let brand = BrandIcon::for_provider(provider);
                    let row = MenuRow {
                        icon: brand.is_none().then(|| Icon::for_provider(provider)),
                        brand,
                        label: &label,
                        selected: provider == draft.provider,
                        ..Default::default()
                    };
                    if menu_row(ui, p, row).clicked() {
                        provider.clone_into(&mut draft.provider);
                    }
                },
            );
        });
    });
}

/// Schedule list row with expandable details below.
fn show_schedule_row(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    row: &Row<'_>,
    corners: CornerRadius,
    connected: bool,
    confirm_slot: &mut Option<String>,
) -> Option<RowAction> {
    let schedule = row.schedule;
    let mut action = None;
    let size = Vec2::new(ui.available_width(), ui_row(52.0));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    crate::render_cache::record_widget(&resp);
    flow::opens(&resp);
    if resp.clicked() {
        action = Some(RowAction::ToggleExpand(schedule.id.clone()));
    }
    let title = schedule.display_title();
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, row.expanded, &title));
    let hot = pointer_in(ui, rect) || resp.has_focus();
    paint_hover(ui, p, resp.id, rect, corners, hot);
    if resp.has_focus() {
        let ring = Stroke::new(1.0, p.border_focus);
        ui.painter().rect_stroke(rect, corners, ring, StrokeKind::Inside);
    }

    let chevron = if row.expanded { Icon::ChevronDown } else { Icon::ChevronRight };
    let tint = if hot { p.foreground } else { p.foreground_muted };
    paint_icon(ui, chevron, Pos2::new(rect.right() - 20.0, rect.center().y), 12.0, tint);
    let mut right = rect.right() - 36.0;
    let buttons = UiBuilder::new()
        .id_salt(&schedule.id)
        .max_rect(rect.with_max_x(right))
        .layout(Layout::right_to_left(Align::Center));
    let mut buttons = ui.new_child(buttons);
    action = show_row_buttons(&mut buttons, state, p, row, connected, confirm_slot).or(action);
    right = buttons.min_rect().left() - 12.0;

    // Recent run health sparkline (up to 6 dots) when run history is already loaded.
    if rect.width() >= 480.0
        && let Some(logs) = state.schedules.logs.get(&schedule.id)
        && !logs.runs.is_empty()
    {
        right = paint_run_sparkline(ui, p, right, rect.center().y, &logs.runs, resp.id.with("spark")) - 12.0;
    }

    let line = ui_row(9.0);
    let cy = rect.center().y;
    let dial_center = Pos2::new(rect.left() + 24.0, cy);
    paint_schedule_dial(ui, p, dial_center, row.target.provider.as_deref(), schedule, row.derived, state.frame_now_secs);

    let kind = if schedule.is_heartbeat() { "Heartbeat" } else { "Schedule" };
    let mut badges = vec![(Tone::Neutral, kind)];
    if row.derived != ScheduleDerivedState::Active {
        badges.insert(0, (state_tone(row.derived), row.derived.label()));
    }
    let badge_w = |(_, text): &(Tone, &str)| badge_width(ui, text) + 6.0;
    let left = rect.left() + 44.0;
    let mut badges_w: f32 = badges.iter().map(badge_w).sum();
    // Narrow rows prioritize title over kind badge.
    if right - left - badges_w < 80.0 {
        badges_w -= badges.pop().as_ref().map_or(0.0, badge_w);
    }
    let font = ui_font(Weight::Medium, 13.0);
    let title_w = (right - left - badges_w - 2.0).max(24.0);
    let painter = ui.painter_at(rect.with_max_x(right.max(left)));
    let shown_w = paint_truncated_text(&painter, left, cy - line, title_w, &title, font, p.foreground);
    if shown_w >= title_w - 2.0 && title_w > 0.0 {
        let title_rect = Rect::from_x_y_ranges(left..=(left + shown_w).min(right), cy - line - 9.0..=cy - line + 9.0);
        let title_resp = ui.interact(title_rect, resp.id.with("title_tip"), Sense::hover());
        tooltip(title_resp, p, &title, None);
    }
    // A schedule without a name is titled by its prompt, which the details then need not repeat.
    let prompt = schedule.prompt.trim();
    let prompt_shown = title == prompt.strip_suffix('.').unwrap_or(prompt) && shown_w < title_w - 1.0;
    let badge_left = left + shown_w + 8.0;
    if badge_left < right {
        let badge_half = ui_row(14.0);
        let badge_row = Rect::from_x_y_ranges(badge_left..=right, cy - line - badge_half..=cy - line + badge_half);
        let badge_row = UiBuilder::new().max_rect(badge_row).layout(Layout::left_to_right(Align::Center));
        let mut badge_row = ui.new_child(badge_row);
        badge_row.set_clip_rect(painter.clip_rect());
        badge_row.spacing_mut().item_spacing.x = 6.0;
        for (tone, text) in badges {
            badge(&mut badge_row, p, tone, text);
        }
    }

    let now = state.frame_now_secs;
    let next = schedule.next_run_at.as_deref().filter(|_| row.derived == ScheduleDerivedState::Active);
    let mut about = Vec::new();
    if let Some(next) = next.and_then(|at| format_next_run(at, now)) {
        about.push(format!("Next run {next}"));
    }
    about.push(row.cadence.clone());
    let last = schedule.last_run_at.as_deref().and_then(|at| format_ago(at, now));
    about.push(last.map_or("Never run".to_owned(), |ago| format!("Last run {ago}")));
    // The names of places come last. They are the longest and the ones to be cut.
    let ws_label = row
        .workspace
        .as_ref()
        .map(|ws| ws.label.as_str())
        .filter(|s| !s.is_empty());
    if let Some(ws) = ws_label {
        about.push(ws.to_owned());
    }
    let is_named = |ws: &WorkspaceInfo| [&ws.label, &ws.workspace_name].contains(&&row.target.label);
    if !row.target.label.is_empty() && !row.workspace.as_ref().is_some_and(is_named) {
        about.push(row.target.label.clone());
    }
    let font = ui_font(Weight::Regular, 12.0);
    let about = about.join(" \u{b7} ");
    let about_max_w = (right - left).max(0.0);
    let about_w = paint_truncated_text(ui.painter(), left, cy + line, about_max_w, &about, font, p.foreground_muted);
    let about_truncated = about_w >= about_max_w - 2.0 && about_max_w > 0.0;
    if about_w > 0.0 && (about_truncated || row.workspace.is_some()) {
        let sub_rect = Rect::from_x_y_ranges(left..=left + about_w, cy + line - 8.0..=cy + line + 8.0);
        let sub_resp = ui.interact(sub_rect, resp.id.with("ws_sub"), Sense::hover());
        crate::render_cache::record_tooltip_rect(sub_resp.interact_rect);
        if sub_resp.contains_pointer() {
            let sub_tip = match (about_truncated, row.workspace.as_ref().and_then(workspace_tooltip)) {
                (true, Some(ws_tip)) => {
                    if let Some(dir) = row.workspace.as_ref().and_then(|ws| ws.directory.as_deref()).filter(|d| !d.is_empty()) {
                        Some(format!("{about}\n{dir}"))
                    } else {
                        Some(format!("{about}\n{ws_tip}"))
                    }
                }
                (false, Some(ws_tip)) => Some(ws_tip),
                (true, None) => Some(about.clone()),
                (false, None) => None,
            };
            if let Some(tip) = sub_tip {
                tooltip(sub_resp, p, &tip, None);
            }
        }
    }

    if row.expanded {
        action = show_schedule_details(ui, state, p, row, prompt_shown).or(action);
    }
    action
}

/// The buttons of a row, from the right.
fn show_row_buttons(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    row: &Row<'_>,
    connected: bool,
    confirm_slot: &mut Option<String>,
) -> Option<RowAction> {
    let id = &row.schedule.id;
    ui.spacing_mut().item_spacing.x = 2.0;
    if state.schedules.pending_actions.contains(id) {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
        paint_spinner(ui.painter(), rect.center(), 5.5, p.foreground_muted, state.anim_time());
        return None;
    }
    if row.confirming {
        if !connected {
            *confirm_slot = None;
        } else {
            let delete = confirm_removal(ui, p, "Delete")?;
            *confirm_slot = None;
            return delete.then(|| RowAction::Delete(id.clone()));
        }
    }
    let mut action = None;
    ui.add_enabled_ui(connected, |ui| {
        if IconButton::new(Icon::Trash, "Delete").small().danger().show(ui, p).clicked() {
            *confirm_slot = Some(id.clone());
        }
        if IconButton::new(Icon::Pencil, "Edit").small().show(ui, p).clicked() {
            action = Some(RowAction::Edit(id.clone()));
        }
        if row.derived.is_runnable() {
            let paused = row.derived == ScheduleDerivedState::Paused;
            let (icon, label) = if paused { (Icon::Play, "Resume") } else { (Icon::Pause, "Pause") };
            if IconButton::new(icon, label).small().show(ui, p).clicked() {
                action = Some(if paused { RowAction::Resume(id.clone()) } else { RowAction::Pause(id.clone()) });
            }
            if !row.schedule.is_heartbeat()
                && IconButton::new(Icon::Zap, "Run now").small().show(ui, p).clicked()
            {
                action = Some(RowAction::RunNow(id.clone()));
            }
        }
    });
    if let Some(agent_id) = &row.target.agent_id
        && IconButton::new(Icon::ExternalLink, "Open agent").small().show(ui, p).clicked()
    {
        action = Some(RowAction::OpenAgent(agent_id.clone()));
    }
    action
}

/// What the row has no room for, as labels and values.
fn facts(state: &AppState, row: &Row<'_>) -> Vec<(&'static str, String)> {
    let schedule = row.schedule;
    let mut facts = Vec::new();
    if let Some(dir) = row
        .workspace
        .as_ref()
        .and_then(|ws| ws.directory.as_deref())
        .filter(|d| !d.is_empty())
    {
        let display = home_relative(Path::new(dir));
        if row.workspace.as_ref().is_none_or(|ws| ws.label != display) {
            facts.push(("Directory", display));
        }
    }
    if let ScheduleCadence::Cron { expression, timezone } = &schedule.cadence {
        let zone = timezone.as_deref().filter(|zone| !zone.is_empty()).unwrap_or("UTC");
        facts.push(("Cron", format!("{expression} ({zone})")));
    }
    let next = schedule.next_run_at.as_deref().filter(|_| row.derived == ScheduleDerivedState::Active);
    facts.push(("Next run", next.map(clock_time).unwrap_or_default()));
    if let ScheduleTarget::NewAgent { config } = &schedule.target {
        let provider = (!config.provider.is_empty()).then(|| provider_name(&state.providers, &config.provider).to_owned());
        let model = config.model.as_deref().filter(|model| !model.is_empty());
        let model = model.map(|model| model_name(&state.providers, &config.provider, model).into_owned());
        let agent: Vec<_> = provider.into_iter().chain(model).collect();
        facts.push(("Agent", agent.join(", ")));
        let isolation = config.isolation.as_deref().filter(|kind| *kind != "none").unwrap_or_default();
        facts.push(("Isolation", capitalize(isolation)));
    }
    let runs = schedule.max_runs.map(|runs| format!("{} at most", plural(runs as usize, "run")));
    let until = schedule.expires_at.as_deref().map(clock_time).filter(|at| !at.is_empty());
    let limits: Vec<_> = runs.into_iter().chain(until.map(|at| format!("until {at}"))).collect();
    facts.push(("Limit", capitalize(&limits.join(", "))));
    facts.push(("Created", clock_time(&schedule.created_at)));
    facts.push(("ID", schedule.id.clone()));
    facts.retain(|(_, value)| !value.is_empty());
    facts
}

/// Renders the expanded `Workspace` metadata row with its project mark and clickable link.
fn show_workspace_fact(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    schedule_id: &str,
    ws: &WorkspaceInfo,
    label_w: f32,
    font: &egui::FontId,
) -> Option<RowAction> {
    let row_h = ui_row(22.0);
    let size = Vec2::new(ui.available_width(), row_h);
    let (line, line_resp) = ui.allocate_exact_size(size, Sense::hover());
    let left = line.left();
    let cy = line.center().y;
    paint_cached_text(
        ui.painter(),
        Pos2::new(left, cy),
        Align2::LEFT_CENTER,
        "Workspace",
        font.clone(),
        p.foreground_muted,
    );

    let val_left = left + label_w;
    let val_max_w = (line.right() - val_left).max(0.0);
    if val_max_w <= 0.0 {
        return None;
    }

    let image = ws
        .workspace_id
        .as_deref()
        .and_then(|id| state.workspaces.get(id))
        .and_then(|desc| super::workspace_project_icon(state, desc))
        .or_else(|| {
            ws.project_id
                .as_deref()
                .and_then(|pid| state.project_icon_for_project_id(pid))
        })
        .or_else(|| {
            ws.directory
                .as_deref()
                .and_then(|dir| state.project_icon_for_cwd(dir))
        });
    let has_project_mark =
        image.is_some() || ws.workspace_id.is_some() || !ws.project_name.is_empty();
    let mark_name = if !ws.project_name.is_empty() {
        ws.project_name.as_str()
    } else {
        ws.label.as_str()
    };
    let icon_size = 14.0;
    let icon_gap = 6.0;

    if let Some(ws_id) = ws.workspace_id.as_deref() {
        let pad_x = 5.0;
        let text_max_w = (val_max_w - pad_x * 2.0 - icon_size - icon_gap).max(16.0);
        let link_font = ui_font(Weight::Medium, 12.0);
        let link_color = p.accent_text();
        let galley = truncated_galley(ui.painter(), &ws.label, link_font, link_color, text_max_w);
        let btn_w = (pad_x * 2.0 + icon_size + icon_gap + galley.size().x)
            .ceil()
            .min(val_max_w);
        // Its fill reaches past the other values, not its content.
        let val_left = val_left - pad_x;
        let btn_rect = Rect::from_min_size(Pos2::new(val_left, line.top()), Vec2::new(btn_w, row_h));
        let resp = ui
            .interact(
                btn_rect,
                line_resp.id.with(("open_workspace", schedule_id)),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        crate::render_cache::record_widget(&resp);
        let hot = resp.hovered() || resp.has_focus();
        paint_hover(ui, p, resp.id, btn_rect, card_radius(p, 5), hot);
        paint_focus_ring(ui, p, btn_rect, &resp);
        let icon_center = Pos2::new(val_left + pad_x + icon_size * 0.5, cy);
        let fallback = (identity_color(mark_name), identity_initial(mark_name));
        paint_project_icon(ui, icon_center, icon_size, image, fallback);
        let text_pos = Pos2::new(
            val_left + pad_x + icon_size + icon_gap,
            row_galley_top(ui.painter(), cy, &galley),
        );
        ui.painter().galley(text_pos, galley, link_color);
        let accessible = format!("Open workspace {}", ws.label);
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), accessible.as_str()));
        let tip = match ws.directory.as_deref().filter(|d| !d.is_empty()) {
            Some(dir) => format!("Open workspace {}\n{dir}", ws.label),
            None => format!("Open workspace {}", ws.label),
        };
        let resp = tooltip(resp, p, &tip, None);
        if resp.clicked() {
            return Some(RowAction::OpenWorkspace(ws_id.to_owned()));
        }
        return None;
    }

    let icon_center = Pos2::new(val_left + icon_size * 0.5, cy);
    if has_project_mark {
        let fallback = (identity_color(mark_name), identity_initial(mark_name));
        paint_project_icon(ui, icon_center, icon_size, image, fallback);
    } else {
        paint_icon(ui, Icon::Folder, icon_center, 13.0, p.foreground_muted);
    }
    let text_left = val_left + icon_size + icon_gap;
    let text_max_w = (line.right() - text_left).max(16.0);
    let galley = truncated_galley(ui.painter(), &ws.label, font.clone(), p.foreground, text_max_w);
    let text_w = galley.size().x;
    let text_pos = Pos2::new(text_left, row_galley_top(ui.painter(), cy, &galley));
    ui.painter().galley(text_pos, galley, p.foreground);
    if let Some(tip) = workspace_tooltip(ws) {
        let hit = Rect::from_x_y_ranges(val_left..=(text_left + text_w).min(line.right()), line.y_range());
        let resp = ui.interact(hit, line_resp.id.with(("ws_info", schedule_id)), Sense::hover());
        tooltip(resp, p, &tip, None);
    }
    None
}

/// A part of the details that stands out from the card.
fn inset(ui: &mut Ui, p: &Palette, content: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(p.surface0)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(card_radius(p, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            content(ui);
        });
}

fn show_schedule_details(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    row: &Row<'_>,
    prompt_shown: bool,
) -> Option<RowAction> {
    let schedule = row.schedule;
    let mut action = None;
    let margin = Margin { left: 44, right: 16, top: 8, bottom: 16 };
    egui::Frame::new().inner_margin(margin).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        if !prompt_shown {
            inset(ui, p, |ui| {
                let prompt_text = schedule.prompt.trim();
                let copy_id = ui.scope_id().with(("copy_prompt", &schedule.id));
                let area = egui::ScrollArea::vertical()
                    .id_salt(("schedule_prompt", &schedule.id))
                    .max_height(220.0)
                    .auto_shrink([false, true]);
                let box_rect = show_with_end_fades(ui, area, |ui, _| {
                    egui::Frame::new()
                        .inner_margin(Margin {
                            left: 12,
                            right: 34,
                            top: 8,
                            bottom: 8,
                        })
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let width = ui.available_width();
                            let font = ui_font(Weight::Regular, 13.0);
                            let text = wrapped_galley(ui, prompt_text, font, p.foreground, width);
                            ui.add(egui::Label::new(text).selectable(true));
                        });
                })
                .inner_rect;
                let copy_at = Pos2::new(box_rect.right() - 16.0, box_rect.top() + 16.0);
                if copy_icon(ui, copy_id, "Copy prompt")
                    .small()
                    .show_at(ui, p, copy_at, copy_id)
                    .clicked()
                {
                    write_clipboard_text(ui.ctx(), prompt_text);
                    mark_copied(ui, copy_id);
                }
            });
            ui.add_space(12.0);
        }
        let font = ui_font(Weight::Regular, 12.0);
        let label_w = ui_row(78.0);
        if let Some(ws) = &row.workspace {
            action = show_workspace_fact(ui, state, p, &schedule.id, ws, label_w, &font)
                .or(action.take());
        }
        for (label, value) in facts(state, row) {
            let left = ui.cursor().left();
            let value_w = (ui.available_width() - label_w).max(24.0);
            let value = wrapped_galley(ui, &value, font.clone(), p.foreground, value_w);
            let row_h = ui_row(22.0);
            let height = row_h.max(value.size().y + 4.0);
            let size = Vec2::new(ui.available_width(), height);
            let (line, _) = ui.allocate_exact_size(size, Sense::hover());
            let cy = line.top() + row_h * 0.5;
            let at = Pos2::new(left, cy);
            paint_cached_text(ui.painter(), at, Align2::LEFT_CENTER, label, font.clone(), p.foreground_muted);
            let top = row_galley_top(ui.painter(), cy, &value);
            let area = Rect::from_min_size(Pos2::new(left + label_w, top), value.size());
            ui.put(area, egui::Label::new(value).selectable(true));
        }

        ui.add_space(12.0);
        let logs = state.schedules.logs.get(&schedule.id);
        let runs = logs.map_or(&[][..], |logs| &logs.runs);
        let title = if runs.is_empty() { "Runs" } else { "Latest runs" };
        ui.horizontal(|ui| {
            ui.set_min_height(ui_row(24.0));
            ui.label(
                RichText::new(title)
                    .font(ui_font(Weight::Medium, 13.0))
                    .color(p.foreground),
            );
            let loading = logs.is_some_and(|l| l.loading);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(!loading, |ui| {
                    if IconButton::new(Icon::RefreshCw, "Reload runs")
                        .small()
                        .show(ui, p)
                        .clicked()
                    {
                        action = Some(RowAction::RefreshLogs(schedule.id.clone()));
                    }
                });
            });
        });
        ui.add_space(6.0);
        if let Some(error) = logs.and_then(|logs| logs.error.as_ref()) {
            notice(ui, p, Icon::CircleAlert, Tone::Danger, error);
        } else if !runs.is_empty() {
            let mut runs: Vec<_> = runs.iter().collect();
            runs.sort_by_key(|run| std::cmp::Reverse(iso_secs(&run.started_at)));
            runs.truncate(10);
            // Size columns to widest entry using the painted color so the galley cache hits.
            let small = ui_font(Weight::Regular, 12.0);
            let width = |run: &&ScheduleRun| {
                let started = clock_time(&run.started_at);
                cached_no_wrap_galley(ui.painter(), &started, small.clone(), p.foreground).size().x
            };
            let started_w = runs.iter().map(width).fold(0.0, f32::max);
            let max_dur_secs = runs
                .iter()
                .filter_map(|run| run_duration_secs(&run.started_at, run.ended_at.as_deref()))
                .max()
                .unwrap_or(0);
            let opens = runs.iter().any(|run| agent_of_run(state, run).is_some());
            inset(ui, p, |ui| {
                for (i, run) in runs.into_iter().enumerate() {
                    if i > 0 {
                        hairline(ui, p);
                    }
                    action = show_run_row(ui, state, p, run, started_w, max_dur_secs, opens)
                        .or(action.take());
                }
            });
        } else if logs.is_some_and(|logs| logs.loaded) {
            let none = if schedule.last_run_at.is_some() { "Nothing recorded." } else { "It has not run yet." };
            ui.label(muted(p, none));
        } else {
            loading_row(ui, p, "Loading runs…");
        }
    });
    action
}

/// Agent started by a run, if still listed.
fn agent_of_run<'a>(state: &AppState, run: &'a ScheduleRun) -> Option<&'a String> {
    run.agent_id.as_ref().filter(|id| state.agents.contains_key(*id))
}

/// One run: how it went, when, what came out and how long it took. `opens` leaves room for the
/// button that opens its agent.
fn show_run_row(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    run: &ScheduleRun,
    started_w: f32,
    max_dur_secs: i64,
    opens: bool,
) -> Option<RowAction> {
    let mut action = None;
    let size = Vec2::new(ui.available_width(), ui_row(32.0));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let cy = rect.center().y;
    let mark = Pos2::new(rect.left() + 20.0, cy);
    match run.status.as_str() {
        "running" => {
            paint_spinner(ui.painter(), mark, 5.5, p.dot_running, state.anim_time());
        }
        "failed" => paint_icon(ui, Icon::CircleX, mark, 16.0, p.status_danger),
        "succeeded" => paint_icon(ui, Icon::CircleCheck, mark, 16.0, p.status_success),
        _ => paint_icon(ui, Icon::Circle, mark, 16.0, p.foreground_muted),
    }

    let mut right = rect.right() - if opens { 40.0 } else { 12.0 };
    if let Some(agent_id) = agent_of_run(state, run) {
        let open = IconButton::new(Icon::ExternalLink, "Open agent").small();
        let at = Pos2::new(rect.right() - 20.0, cy);
        if open.show_at(ui, p, at, resp.id.with("open")).clicked() {
            action = Some(RowAction::OpenAgent(agent_id.clone()));
        }
    }
    let small = ui_font(Weight::Regular, 12.0);
    let started_x = rect.left() + 36.0;
    let left = started_x + started_w + 12.0;
    if let Some(took) = format_run_duration(&run.started_at, run.ended_at.as_deref()) {
        let at = Pos2::new(right, cy);
        let color = p.foreground_extra_muted;
        let took_rect = paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, took, small.clone(), color);
        let bar_w = 42.0;
        let bar_right = took_rect.left() - 8.0;
        if max_dur_secs > 0
            && rect.width() >= 420.0
            && bar_right - bar_w > left + 12.0
            && let Some(secs) = run_duration_secs(&run.started_at, run.ended_at.as_deref())
        {
            let frac = (secs as f32 / max_dur_secs as f32).clamp(0.08, 1.0);
            let bar_rect = Rect::from_min_size(
                Pos2::new(bar_right - bar_w, (cy - 2.0).round()),
                Vec2::new(bar_w, 4.0),
            );
            ui.painter()
                .rect_filled(bar_rect, card_radius(p, 2), p.border.gamma_multiply(0.6));
            let fill_color = if run.status == "failed" {
                p.dot_danger.gamma_multiply(0.75)
            } else {
                p.dot_success.gamma_multiply(0.65)
            };
            let filled = Rect::from_min_size(
                Pos2::new(bar_right - bar_w * frac, bar_rect.top()),
                Vec2::new((bar_w * frac).max(3.0), 4.0),
            );
            ui.painter()
                .rect_filled(filled, card_radius(p, 2), fill_color);
            right = bar_rect.left() - 10.0;
        } else {
            right = took_rect.left() - 12.0;
        }
    }
    let at = Pos2::new(started_x, cy);
    let started = clock_time(&run.started_at);
    paint_cached_text(ui.painter(), at, Align2::LEFT_CENTER, started, small.clone(), p.foreground);

    let said = |text: &Option<String>| text.as_deref().map(str::trim).filter(|text| !text.is_empty()).map(ToOwned::to_owned);
    let error = said(&run.error);
    let color = if error.is_some() {
        p.status_text(p.status_danger, p.surface0)
    } else {
        p.foreground_muted
    };
    if let Some(text) = error.or_else(|| said(&run.output)) {
        let line = single_line_summary(&text, SUMMARY_LENGTH);
        let width = paint_truncated_text(ui.painter(), left, cy, (right - left).max(0.0), &line, small, color);
        if width > 0.0 && (width >= right - left - 2.0 || line != text) {
            let over = Rect::from_x_y_ranges(left..=left + width, rect.y_range());
            let over = ui.interact(over, resp.id.with("text"), Sense::hover());
            tooltip(over, p, &head(&text, 600), None);
        }
    } else if !run.status.is_empty() {
        let status_text = capitalize(&run.status);
        paint_truncated_text(
            ui.painter(),
            left,
            cy,
            (right - left).max(0.0),
            &status_text,
            small,
            p.foreground_extra_muted,
        );
    }
    action
}

/// Interactive "Next up" firing timeline card above the schedule list.
#[allow(clippy::too_many_arguments)]
fn show_upcoming_timeline(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    classified: &[(&ScheduleSummary, ScheduleDerivedState, Option<i64>)],
    now_secs: i64,
    expanded_id: Option<&str>,
    active_count: usize,
    paused_count: usize,
    heartbeat_count: usize,
) -> Option<String> {
    struct Upcoming<'a> {
        schedule: &'a ScheduleSummary,
        offset_secs: i64,
        next_iso: &'a str,
    }

    let mut soonest: Option<Upcoming<'_>> = None;
    let mut max_in_week: Option<i64> = None;
    for &(schedule, derived, next_run_secs) in classified {
        if derived != ScheduleDerivedState::Active {
            continue;
        }
        let Some(next_iso) = schedule.next_run_at.as_deref() else {
            continue;
        };
        let Some(ts) = next_run_secs else {
            continue;
        };
        let offset_secs = (ts - now_secs).max(0);
        if offset_secs <= 604_800 {
            max_in_week = Some(max_in_week.map_or(offset_secs, |cur| cur.max(offset_secs)));
        }
        let candidate = Upcoming { schedule, offset_secs, next_iso };
        let is_earlier = soonest.as_ref().is_none_or(|best| {
            (candidate.offset_secs, candidate.schedule.id.as_str())
                < (best.offset_secs, best.schedule.id.as_str())
        });
        if is_earlier {
            soonest = Some(candidate);
        }
    }
    let soonest = soonest?;
    let (window_secs, ticks) = timeline_window(max_in_week.unwrap_or(soonest.offset_secs));
    let mut upcoming: Vec<Upcoming<'_>> = if soonest.offset_secs <= window_secs {
        classified
            .iter()
            .filter(|(_, derived, _)| *derived == ScheduleDerivedState::Active)
            .filter_map(|(schedule, _, next_run_secs)| {
                let next_iso = schedule.next_run_at.as_deref()?;
                let offset_secs = ((*next_run_secs)? - now_secs).max(0);
                (offset_secs <= window_secs).then_some(Upcoming {
                    schedule,
                    offset_secs,
                    next_iso,
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    upcoming.sort_by_key(|u| (u.offset_secs, u.schedule.id.as_str()));
    let mut picked = None;

    list_card(ui, p, |ui| {
        egui::Frame::new()
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 8.0;

                // Top header row: live dot · "Next up" · soonest title · live countdown pill · summary
                let header_h = ui_row(22.0);
                let (header_rect, header_slot) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), header_h), Sense::hover());
                let cy = header_rect.center().y;
                let mut right = header_rect.right();

                if header_rect.width() >= 520.0 {
                    let mut stats = vec![format!("{active_count} active")];
                    if paused_count > 0 {
                        stats.push(format!("{paused_count} paused"));
                    }
                    if heartbeat_count > 0 {
                        stats.push(plural(heartbeat_count, "heartbeat"));
                    }
                    let summary = stats.join(" \u{b7} ");
                    let rect = paint_cached_text(
                        ui.painter(),
                        Pos2::new(right, cy),
                        Align2::RIGHT_CENTER,
                        summary,
                        ui_font(Weight::Regular, 12.0),
                        p.foreground_extra_muted,
                    );
                    right = rect.left() - 12.0;
                }

                // Live countdown pill on the right of the soonest title
                let countdown = format_live_countdown(soonest.next_iso, now_secs)
                    .map(|c| if c == "now" { "firing now".to_owned() } else { format!("in {c}") })
                    .unwrap_or_default();
                let pill_font = ui_mono(11.5);
                let pill_fill = p.accent_tint(0.14);
                let pill_color = p.status_text(p.accent_bright, p.block_fill().blend(pill_fill));
                let pill_galley = cached_no_wrap_galley(
                    ui.painter(),
                    &countdown,
                    pill_font,
                    pill_color,
                );
                let pill_w = (pill_galley.size().x + 12.0).ceil();

                // Left side: dot + "Next up" + clickable title
                let mut x = header_rect.left();
                let dot_at = Pos2::new(x + 4.0, cy);
                ui.painter()
                    .circle_filled(dot_at, 6.0, p.dot_success.gamma_multiply(0.18));
                ui.painter().circle_filled(dot_at, 3.0, p.dot_success);
                x += 14.0;
                let next_rect = paint_cached_text(
                    ui.painter(),
                    Pos2::new(x, cy),
                    Align2::LEFT_CENTER,
                    "Next up",
                    ui_font(Weight::Medium, 12.0),
                    p.foreground_muted,
                );
                x = next_rect.right() + 8.0;

                let title = soonest.schedule.display_title();
                let max_title_w = (right - x - pill_w - 10.0).max(0.0);
                let title_font = ui_font(Weight::Medium, 13.0);
                let title_galley =
                    truncated_galley(ui.painter(), &title, title_font, p.foreground, max_title_w);
                let title_w = title_galley.size().x;
                let title_hit = Rect::from_x_y_ranges(x..=(x + title_w).max(x), header_rect.y_range())
                    .expand2(Vec2::new(4.0, 0.0));
                let title_resp = ui
                    .interact(title_hit, header_slot.id.with("next_up"), Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                crate::render_cache::record_widget(&title_resp);
                let title_hot = title_resp.hovered() || title_resp.has_focus();
                if title_w > 0.0 {
                    paint_hover(
                        ui,
                        p,
                        title_resp.id,
                        title_hit,
                        card_radius(p, 4),
                        title_hot,
                    );
                    let title_top = row_galley_top(ui.painter(), cy, &title_galley);
                    ui.painter().galley(Pos2::new(x, title_top), title_galley, p.foreground);
                }
                name_button(ui, p, &title_resp, &format!("Next up: {title}"));
                let title_resp = if title_w >= max_title_w - 2.0 && max_title_w > 0.0 {
                    tooltip(title_resp, p, &title, None)
                } else {
                    title_resp
                };
                if title_resp.clicked() {
                    picked = Some(soonest.schedule.id.clone());
                }

                let pill_left = (x + title_w + 8.0).min(right - pill_w);
                if pill_left >= x + title_w + 4.0 && pill_left + pill_w <= right + 0.5 {
                    let pill_h = ui_row(18.0);
                    let pill_rect = Rect::from_min_size(
                        Pos2::new(pill_left, cy - pill_h * 0.5),
                        Vec2::new(pill_w, pill_h),
                    );
                    let pill_radius = card_radius(p, 5);
                    ui.painter().rect_filled(pill_rect, pill_radius, pill_fill);
                    if p.high_contrast || p.eink || p.win2k {
                        ui.painter().rect_stroke(
                            pill_rect,
                            pill_radius,
                            Stroke::new(1.0, p.border_accent),
                            StrokeKind::Inside,
                        );
                    }
                    let pos = Pos2::new(
                        pill_rect.center().x - pill_galley.size().x * 0.5,
                        row_galley_top(ui.painter(), pill_rect.center().y, &pill_galley),
                    );
                    ui.painter().galley(pos, pill_galley, pill_color);
                }

                // Horizon track + pips + axis labels (omitted when all runs are beyond the 30-day window)
                if upcoming.is_empty() {
                    return;
                }
                let track_h = ui_row(30.0);
                let (track_area, track_slot) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), track_h), Sense::hover());
                let pad_x = 6.0;
                let track_left = track_area.left() + pad_x;
                let track_right = (track_area.right() - pad_x).max(track_left + 1.0);
                let track_w = track_right - track_left;
                let bar_y = track_area.top() + ui_row(8.0);
                let bar_rect = Rect::from_min_max(
                    Pos2::new(track_left, bar_y - 1.5),
                    Pos2::new(track_right, bar_y + 1.5),
                );
                let track_radius = card_radius(p, 2);
                ui.painter()
                    .rect_filled(bar_rect, track_radius, p.border);

                // Subtle fill from Now to the soonest firing marker when it falls in the window.
                if soonest.offset_secs <= window_secs {
                    let soonest_frac = (soonest.offset_secs as f32 / window_secs as f32).clamp(0.0, 1.0);
                    if soonest_frac > 0.005 {
                        let lead = Rect::from_min_max(
                            bar_rect.min,
                            Pos2::new(track_left + track_w * soonest_frac, bar_rect.max.y),
                        );
                        ui.painter().rect_filled(
                            lead,
                            track_radius,
                            p.accent_tint(0.35),
                        );
                    }
                }

                // Axis ticks & labels
                let tick_font = ui_font(Weight::Regular, 10.5);
                let label_y = bar_y + ui_row(13.0);
                let last = ticks.len() - 1;
                for (i, label) in ticks.into_iter().enumerate() {
                    let tx = (track_left + track_w * i as f32 / last as f32).round();
                    ui.painter().line_segment(
                        [Pos2::new(tx, bar_y - 3.0), Pos2::new(tx, bar_y + 3.0)],
                        Stroke::new(1.0, p.border_accent),
                    );
                    let align = match i {
                        0 => Align2::LEFT_CENTER,
                        _ if i == last => Align2::RIGHT_CENTER,
                        _ => Align2::CENTER_CENTER,
                    };
                    paint_cached_text(
                        ui.painter(),
                        Pos2::new(tx, label_y),
                        align,
                        label,
                        tick_font.clone(),
                        p.foreground_extra_muted,
                    );
                }

                // Deduplicate colliding pips on large lists so paint cost stays bounded by track width.
                let mut shown_pips: Vec<(usize, &Upcoming<'_>, f32)> = Vec::new();
                let mut last_bucket: Option<i32> = None;
                for (idx, item) in upcoming.iter().enumerate() {
                    if item.offset_secs > window_secs {
                        break;
                    }
                    let frac = (item.offset_secs as f32 / window_secs as f32).clamp(0.0, 1.0);
                    let cx = track_left + track_w * frac;
                    let bucket = (cx / 3.0).round() as i32;
                    let priority = idx == 0 || expanded_id == Some(item.schedule.id.as_str());
                    if priority || last_bucket != Some(bucket) {
                        shown_pips.push((idx, item, cx));
                        last_bucket = Some(bucket);
                    }
                }

                // Firing pips (paint reverse order so soonest sits on top)
                let pip_ring = p.block_fill();
                for (idx, item, cx) in shown_pips.into_iter().rev() {
                    let center = Pos2::new(cx, bar_y);
                    let hit = Rect::from_center_size(center, Vec2::splat(16.0));
                    let resp = ui
                        .interact(
                            hit,
                            track_slot.id.with(("pip", &item.schedule.id)),
                            Sense::click(),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    crate::render_cache::record_widget(&resp);
                    let selected = expanded_id == Some(item.schedule.id.as_str());
                    let is_soonest = idx == 0;
                    let color = p.dot_success;
                    resp.widget_info(|| {
                        WidgetInfo::selected(Role::Button, true, selected, item.schedule.display_title())
                    });
                    let hot = resp.hovered() || resp.has_focus();
                    if is_soonest || selected || hot {
                        ui.painter()
                            .circle_filled(center, 7.5, color.gamma_multiply(0.22));
                    }
                    let radius = if hot || selected { 5.0 } else if is_soonest { 4.5 } else { 3.5 };
                    ui.painter().circle_filled(center, radius, color);
                    ui.painter()
                        .circle_stroke(center, radius, Stroke::new(1.0, pip_ring));
                    if resp.has_focus() {
                        ui.painter().circle_stroke(center, 8.0, Stroke::new(1.5, p.border_focus));
                    }
                    if resp.clicked() {
                        picked = Some(item.schedule.id.clone());
                    }
                    crate::render_cache::record_tooltip_rect(resp.interact_rect);
                    if resp.contains_pointer() {
                        let kind = if item.schedule.is_heartbeat() { "Heartbeat" } else { "Schedule" };
                        let left_str = format_live_countdown(item.next_iso, now_secs).unwrap_or_default();
                        let at_clock = clock_time(item.next_iso);
                        let cadence = format_cadence(&item.schedule.cadence);
                        let ws = resolve_workspace(state, item.schedule);
                        let ws_label = ws.as_ref().map(|w| w.label.as_str()).filter(|s| !s.is_empty());
                        let meta = match ws_label {
                            Some(ws) => format!("{kind} \u{b7} {cadence} \u{b7} {ws}"),
                            None => format!("{kind} \u{b7} {cadence}"),
                        };
                        let when = if left_str == "now" {
                            "Firing now".to_owned()
                        } else {
                            format!("Fires in {left_str}")
                        };
                        let tip = format!(
                            "{}\n{meta}\n{when} ({at_clock})",
                            item.schedule.display_title(),
                        );
                        tooltip(resp, p, &tip, None);
                    }
                }
            });
    });
    ui.add_space(12.0);
    picked
}

/// Leading provider/clock icon framed by a live radial cycle-progress ring for active schedules.
fn paint_schedule_dial(
    ui: &Ui,
    p: &Palette,
    center: Pos2,
    provider: Option<&str>,
    schedule: &ScheduleSummary,
    derived: ScheduleDerivedState,
    now_secs: i64,
) {
    let radius = 11.5;
    let icon = provider.map_or(Icon::Clock, Icon::for_provider);
    match derived {
        ScheduleDerivedState::Active => {
            ui.painter()
                .circle_stroke(center, radius, Stroke::new(1.5, p.border));
            if let Some(progress) = cycle_progress(schedule, now_secs)
                && progress > 0.01
            {
                paint_progress_arc(ui.painter(), center, radius, progress, p.dot_success);
            }
            match provider {
                Some(provider) => paint_provider(ui, p, provider, center, 14.0),
                None => paint_icon(ui, icon, center, 14.0, p.foreground_muted),
            }
        }
        ScheduleDerivedState::Paused => {
            ui.painter()
                .circle_stroke(center, radius, Stroke::new(1.0, p.border));
            paint_icon(ui, icon, center, 14.0, p.foreground_muted);
        }
        _ => {
            paint_icon(ui, icon, center, 16.0, p.foreground_extra_muted);
        }
    }
}

/// Paints a clockwise circular arc starting from 12 o'clock for `fraction` in `0.0..=1.0`.
fn paint_progress_arc(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    fraction: f32,
    color: Color32,
) {
    const SEGMENTS: usize = 24;
    let steps = ((fraction.clamp(0.0, 1.0) * SEGMENTS as f32).ceil() as usize).max(2);
    let start = -std::f32::consts::FRAC_PI_2;
    let sweep = fraction.clamp(0.0, 1.0) * std::f32::consts::TAU;
    let points: Vec<Pos2> = (0..=steps)
        .map(|i| {
            let angle = start + sweep * (i as f32 / steps as f32);
            center + Vec2::new(angle.cos(), angle.sin()) * radius
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(1.75, color)));
}

/// Paints up to 6 recent run-outcome dots (oldest to newest) right-aligned at `right`.
fn paint_run_sparkline(
    ui: &Ui,
    p: &Palette,
    right: f32,
    cy: f32,
    runs: &[ScheduleRun],
    id: egui::Id,
) -> f32 {
    // Select the 6 most recent runs without heap allocation.
    let mut top: [(i64, &ScheduleRun); 6] = [(i64::MIN, &runs[0]); 6];
    let mut len = 0usize;
    for run in runs {
        let ts = iso_secs(&run.started_at);
        if len < 6 {
            top[len] = (ts, run);
            len += 1;
        } else if let Some((min_idx, &(min_ts, _))) = top.iter().enumerate().min_by_key(|(_, (t, _))| *t)
            && ts > min_ts
        {
            top[min_idx] = (ts, run);
        }
    }
    let recent = &mut top[..len];
    recent.sort_by_key(|(ts, _)| *ts);

    let step = 8.0;
    let total_w = (recent.len().saturating_sub(1) as f32) * step + 6.0;
    let left = right - total_w;
    let mut ok = 0usize;
    let mut failed = 0usize;
    let mut running = 0usize;
    for (i, (_, run)) in recent.iter().enumerate() {
        let color = match run.status.as_str() {
            "succeeded" => {
                ok += 1;
                p.dot_success
            }
            "failed" => {
                failed += 1;
                p.dot_danger
            }
            "running" => {
                running += 1;
                p.dot_running
            }
            _ => p.dot_idle,
        };
        let dot_at = Pos2::new(left + 3.0 + i as f32 * step, cy);
        let status = if run.status == "failed" {
            crate::protocol::AgentStatus::Failed
        } else {
            crate::protocol::AgentStatus::Idle
        };
        crate::ui::widgets::paint_status_pip(ui.painter(), dot_at, status, p, color);
    }
    let hit = Rect::from_center_size(Pos2::new(left + total_w * 0.5, cy), Vec2::new(total_w + 6.0, 18.0));
    let resp = ui.interact(hit, id, Sense::hover());
    crate::render_cache::record_tooltip_rect(resp.interact_rect);
    if resp.contains_pointer() {
        let mut parts = Vec::new();
        if ok > 0 {
            parts.push(format!("{ok} succeeded"));
        }
        if failed > 0 {
            parts.push(format!("{failed} failed"));
        }
        if running > 0 {
            parts.push(format!("{running} running"));
        }
        let tip = if parts.is_empty() {
            format!("Last {}", plural(recent.len(), "run"))
        } else {
            format!("Last {}: {}", plural(recent.len(), "run"), parts.join(", "))
        };
        tooltip(resp, p, &tip, None);
    }
    left
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::test_ctx_and_state;
    use serde_json::json;

    /// The texts of the page and where they are.
    fn texts(state: &mut AppState, ctx: &egui::Context, width: f32) -> Vec<(String, Rect)> {
        let mut out = egui::FullOutput::default();
        for _ in 0..4 {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 1200.0)));
            let input = egui::RawInput { screen_rect, ..Default::default() };
            out = ctx.run_ui(input, |ui| show_schedules_screen(ui, state));
            out.textures_delta.clear();
        }
        let text = |shape: egui::epaint::ClippedShape| match shape.shape {
            egui::Shape::Text(text) if !matches!(text.galley.text(), "" | "⚠") => {
                Some((text.galley.text().to_owned(), text.visual_bounding_rect()))
            }
            _ => None,
        };
        out.shapes.into_iter().filter_map(text).collect()
    }

    fn state_with_schedules() -> (egui::Context, AppState) {
        let (ctx, mut state) = test_ctx_and_state();
        let schedule = |id: &str, name: &str, status: &str| {
            let created = "2026-12-28T10:00:00Z";
            serde_json::from_value(json!({
                "id": id, "name": name, "prompt": "Look for what changed.", "status": status,
                "cadence": { "type": "every", "everyMs": 900_000 },
                "target": { "type": "new-agent", "config": { "provider": "claude", "cwd": "/tmp/repo" } },
                "createdAt": created, "updatedAt": created,
            }))
            .unwrap()
        };
        let long = "Watch the deployment of the checkout service and report every error that is new";
        state.schedules.items = vec![schedule("a", "Nightly", "active"), schedule("b", long, "paused")];
        state.schedules.loaded = true;
        state.schedules.last_fetched = Some(crate::time::Instant::now());
        (ctx, state)
    }

    fn compression_editor() -> (
        egui::Context,
        AppState,
        tokio::sync::mpsc::UnboundedReceiver<UiCommand>,
        crossbeam_channel::Sender<crate::client::DaemonEvent>,
    ) {
        let (ctx, mut state) = state_with_schedules();
        let (cmd_tx, commands) = tokio::sync::mpsc::unbounded_channel();
        let (events, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        let mut info = crate::protocol::ServerInfo::default();
        info.features.plugin_subscriptions = true;
        state.connection = ConnectionState::Connected(info);
        state.active_view = crate::state::ActiveView::Schedules;
        state.plugins.push(crate::plugins::PluginListItem {
            id: crate::manager::PLUGIN.into(),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
        state.schedules.editor = Some(edit_draft(&state.schedules.items[0]));
        (ctx, state, commands, events)
    }

    fn editor_frame(ctx: &egui::Context, state: &mut AppState, events: Vec<egui::Event>) -> egui::FullOutput {
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 900.0)));
        let p = state.palette;
        let mut out = ctx.run_ui(
            egui::RawInput {
                events,
                screen_rect,
                ..Default::default()
            },
            |ui| {
                show_editor(ui, state, &p, true);
            },
        );
        out.textures_delta.clear();
        out
    }

    fn click_editor_button(ctx: &egui::Context, state: &mut AppState, label: &str) {
        let pos = editor_frame(ctx, state, vec![])
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == label => Some(t.visual_bounding_rect().center()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{label} must be visible in the schedule form"));
        for pressed in [true, false] {
            editor_frame(
                ctx,
                state,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
    }

    fn compression_sub(
        commands: &mut tokio::sync::mpsc::UnboundedReceiver<UiCommand>,
        expected: &str,
    ) -> u64 {
        match commands.try_recv().expect("compression request") {
            UiCommand::PluginRpcSubscribe {
                plugin_id,
                method,
                input,
                sub,
            } => {
                assert_eq!(plugin_id, crate::manager::PLUGIN);
                assert_eq!(method, "manager.schedule.compress");
                assert_eq!(input["prompt"], expected);
                sub
            }
            command => panic!("expected compression request, got {command:?}"),
        }
    }

    #[test]
    fn compress_button_in_create_and_edit_forms_is_disabled_when_empty_or_busy() {
        let (ctx, mut state, mut commands, _) = compression_editor();
        for id in [None, Some("a".into())] {
            state.schedules.editor = Some(ScheduleDraft {
                id,
                prompt: "  ".into(),
                ..Default::default()
            });
            click_editor_button(&ctx, &mut state, "Compress");
            assert!(commands.try_recv().is_err(), "whitespace must disable Compress");

            state.schedules.editor.as_mut().unwrap().prompt = "Please check the reports".into();
            click_editor_button(&ctx, &mut state, "Compress");
            compression_sub(&mut commands, "Please check the reports");

            click_editor_button(&ctx, &mut state, "Compressing");
            assert!(
                commands.try_recv().is_err(),
                "an in-flight request must disable Compress"
            );
        }
    }

    #[test]
    fn compress_reply_replaces_the_open_draft_and_reports_word_counts() {
        let (ctx, mut state, mut commands, events) = compression_editor();
        click_editor_button(&ctx, &mut state, "Compress");
        let sub = compression_sub(&mut commands, "Look for what changed.");
        events
            .send(crate::client::DaemonEvent::PluginSubscription {
                plugin_id: crate::manager::PLUGIN.into(),
                sub,
                news: crate::client::PluginNews::Event(json!({ "prompt": "Find changes." })),
            })
            .unwrap();
        state.drain_daemon_events(&ctx);

        let editor = state.schedules.editor.as_ref().unwrap();
        assert_eq!(editor.prompt, "Find changes.");
        assert!(editor.can_compress());
        assert_eq!(state.schedules.items[0].prompt, "Look for what changed.");
        let toast = state.toast_text().unwrap();
        assert!(toast.contains("4 → 2"), "{toast}");
        assert!(matches!(commands.try_recv(), Ok(UiCommand::PluginRpcRelease { sub: id, .. }) if id == sub));
    }

    #[test]
    fn compress_reply_preserves_newer_input_even_after_editing_back() {
        let (ctx, mut state, mut commands, _) = compression_editor();
        for revert in [false, true] {
            state.schedules.editor = Some(edit_draft(&state.schedules.items[0]));
            click_editor_button(&ctx, &mut state, "Compress");
            let sub = compression_sub(&mut commands, "Look for what changed.");
            state.schedules.editor.as_mut().unwrap().wants_focus = true;
            editor_frame(&ctx, &mut state, vec![]);
            editor_frame(
                &ctx,
                &mut state,
                vec![egui::Event::Text(" Update the report too.".into())],
            );
            assert_ne!(
                state.schedules.editor.as_ref().unwrap().prompt,
                "Look for what changed."
            );
            if revert {
                let key = egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                };
                editor_frame(
                    &ctx,
                    &mut state,
                    vec![key, egui::Event::Text("Look for what changed.".into())],
                );
                assert_eq!(
                    state.schedules.editor.as_ref().unwrap().prompt,
                    "Look for what changed."
                );
            }
            let newer = state.schedules.editor.as_ref().unwrap().prompt.clone();
            state.schedule_compression_news(
                sub,
                crate::client::PluginNews::Event(json!({ "prompt": "Find changes." })),
            );
            assert_eq!(state.schedules.editor.as_ref().unwrap().prompt, newer);
            assert!(state.schedules.editor.as_ref().unwrap().can_compress());
            assert!(state.toast.is_none());
            assert!(matches!(
                commands.try_recv(),
                Ok(UiCommand::PluginRpcRelease { .. })
            ));
        }
    }

    #[test]
    fn compress_reply_ignores_a_cancelled_draft_and_another_schedules_request() {
        let (ctx, mut state, mut commands, _) = compression_editor();
        click_editor_button(&ctx, &mut state, "Compress");
        let old = compression_sub(&mut commands, "Look for what changed.");
        click_editor_button(&ctx, &mut state, "Cancel");
        assert!(state.schedules.editor.is_none());

        state.schedules.editor = Some(edit_draft(&state.schedules.items[1]));
        click_editor_button(&ctx, &mut state, "Compress");
        let new = compression_sub(&mut commands, "Look for what changed.");
        assert_ne!(new, old);

        state.schedule_compression_news(
            old,
            crate::client::PluginNews::Event(json!({ "prompt": "Find changes." })),
        );
        let editor = state.schedules.editor.as_ref().unwrap();
        assert_eq!(editor.id.as_deref(), Some("b"));
        assert_eq!(editor.prompt, "Look for what changed.");
        assert!(editor.compression.is_some());
        assert!(state.toast.is_none());

        state.schedule_compression_news(
            new,
            crate::client::PluginNews::Event(json!({ "prompt": "List changes." })),
        );
        assert_eq!(state.schedules.editor.as_ref().unwrap().prompt, "List changes.");
    }

    #[test]
    fn compress_failure_keeps_the_original_and_allows_retry() {
        let (ctx, mut state, mut commands, _) = compression_editor();
        click_editor_button(&ctx, &mut state, "Compress");
        let sub = compression_sub(&mut commands, "Look for what changed.");
        state.schedule_compression_news(
            sub,
            crate::client::PluginNews::Event(json!({ "error": "Provider unavailable" })),
        );
        assert_eq!(
            state.schedules.editor.as_ref().unwrap().prompt,
            "Look for what changed."
        );
        let toast = state.toast_text().unwrap();
        assert!(
            toast.contains("Could not compress the task") && toast.contains("Provider unavailable"),
            "{toast}"
        );
        assert!(matches!(
            commands.try_recv(),
            Ok(UiCommand::PluginRpcRelease { .. })
        ));

        click_editor_button(&ctx, &mut state, "Compress");
        assert_ne!(compression_sub(&mut commands, "Look for what changed."), sub);
    }

    #[test]
    fn rows_and_details_do_not_run_into_each_other() {
        let (ctx, mut state) = state_with_schedules();
        for (width, open) in [(1000.0, None), (1000.0, Some("a")), (420.0, None), (420.0, Some("b"))] {
            remember("schedules/expanded", &open.map(str::to_owned));
            let texts = texts(&mut state, &ctx, width);
            assert_eq!(texts.iter().any(|(text, _)| text == "Look for what changed."), open.is_some());
            for (i, (text, rect)) in texts.iter().enumerate() {
                assert!(rect.right() <= width, "{text} is cut at the edge");
                for (other, at) in &texts[..i] {
                    let common = rect.intersect(*at);
                    assert!(common.width() < 1.0 || common.height() < 1.0, "{other} is under {text} at {width}");
                }
            }
        }
        remember("schedules/expanded", &None::<String>);
    }

    #[test]
    fn a_narrow_schedule_filter_wraps_below_the_tabs() {
        let (ctx, mut state) = state_with_schedules();
        reset_schedule_view_memory();
        let labels = texts(&mut state, &ctx, 270.0);
        let at = |label: &str| labels.iter().find(|(text, _)| text == label).expect(label).1;
        assert!(at("Filter schedules").top() > at("Ended 0").bottom());
        assert!(at("Filter schedules").right() <= 270.0);
    }

    #[test]
    fn empty_schedules_can_open_the_editor_from_the_empty_state() {
        let (ctx, mut state) = state_with_schedules();
        state.connection = ConnectionState::Connected(Default::default());
        state.schedules.items.clear();
        let action = texts(&mut state, &ctx, 640.0)
            .into_iter()
            .rfind(|(text, _)| text == "New schedule")
            .expect("empty-state action").1.center();
        for pressed in [true, false] {
            let events = vec![
                egui::Event::PointerMoved(action),
                egui::Event::PointerButton { pos: action, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() },
            ];
            let input = egui::RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 1200.0))),
                ..Default::default()
            };
            ctx.run_ui(input, |ui| show_schedules_screen(ui, &mut state)).drop_without_applying_deltas();
        }
        assert!(state.schedules.editor.as_ref().is_some_and(|draft| draft.wants_focus));
    }

    #[test]
    fn a_narrow_page_covers_neither_its_title_nor_a_badge() {
        let (ctx, mut state) = state_with_schedules();
        let mut out = egui::FullOutput::default();
        for _ in 0..4 {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 800.0)));
            let input = egui::RawInput { screen_rect, ..Default::default() };
            out = ctx.run_ui(input, |ui| show_schedules_screen(ui, &mut state));
            out.textures_delta.clear();
        }
        let mut badges = Vec::new();
        for item in &out.shapes {
            if let egui::Shape::Text(text) = &item.shape
                && matches!(text.galley.text(), "Paused" | "Schedule")
            {
                let rect = text.visual_bounding_rect();
                assert!(item.clip_rect.contains_rect(rect), "{} is cut", text.galley.text());
                badges.push(text.galley.text());
            }
        }
        assert!(badges.contains(&"Paused"), "{badges:?}");
        let at = |name: &str| {
            out.shapes.iter().find_map(|item| match &item.shape {
                egui::Shape::Text(text) if text.galley.text() == name => Some(text.visual_bounding_rect()),
                _ => None,
            })
        };
        let (title, button) = (at("Schedules").unwrap(), at("New schedule").unwrap());
        assert!(title.right() < button.left(), "{title:?} {button:?}");
    }

    #[test]
    fn a_failed_list_is_not_asked_for_again_at_once() {
        let (_, mut state) = state_with_schedules();
        state.schedules.last_fetched = None;
        state.refresh_schedules();
        assert!(state.schedules.last_fetched.is_some());
    }

    #[test]
    fn formats_interval_and_cron_cadences() {
        assert_eq!(
            format_cadence(&ScheduleCadence::Every { every_ms: 60_000 }),
            "Every minute"
        );
        assert_eq!(
            format_cadence(&ScheduleCadence::Every { every_ms: 900_000 }),
            "Every 15 minutes"
        );
        assert_eq!(
            format_cadence(&ScheduleCadence::Every {
                every_ms: 3_600_000
            }),
            "Every hour"
        );
        assert_eq!(
            format_cadence(&ScheduleCadence::Every {
                every_ms: 86_400_000 * 2
            }),
            "Every 2 days"
        );
        assert_eq!(
            format_cadence(&ScheduleCadence::Cron {
                expression: "* * * * *".into(),
                timezone: None,
            }),
            "Every minute"
        );
        assert_eq!(
            format_cadence(&ScheduleCadence::Cron {
                expression: "*/5 * * * *".into(),
                timezone: None,
            }),
            "Every 5 minutes"
        );
        assert_eq!(
            format_cadence(&ScheduleCadence::Cron {
                expression: "0 * * * *".into(),
                timezone: None,
            }),
            "Every hour"
        );
        assert_eq!(
            format_cadence(&ScheduleCadence::Cron {
                expression: "0 9 * * 1-5".into(),
                timezone: Some("America/New_York".into()),
            }),
            "Weekdays at 09:00 America/New_York"
        );
        assert_eq!(
            format_cadence(&ScheduleCadence::Cron {
                expression: "15 10 1 * *".into(),
                timezone: Some("UTC".into()),
            }),
            "At 10:15 UTC, on day 1 of the month"
        );
    }

    #[test]
    fn a_duration_has_no_empty_parts() {
        let took = |ended| format_run_duration("2026-12-28T10:00:00Z", Some(ended)).unwrap();
        assert_eq!(took("2026-12-28T10:00:40Z"), "40s");
        assert_eq!(took("2026-12-28T10:10:00Z"), "10m");
        assert_eq!(took("2026-12-28T10:01:05Z"), "1m 5s");
        assert_eq!(took("2026-12-28T12:00:09Z"), "2h");
        assert_eq!(format_run_duration("2026-12-28T10:00:00Z", None), None);
    }

    #[test]
    fn formats_upcoming_run_times() {
        let now = "2026-12-28T10:00:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_second();
        assert_eq!(
            format_next_run("2026-12-28T10:00:30Z", now).as_deref(),
            Some("soon")
        );
        assert_eq!(
            format_next_run("2026-12-28T10:05:00Z", now).as_deref(),
            Some("in 5m")
        );
        assert_eq!(
            format_next_run("2026-12-28T13:00:00Z", now).as_deref(),
            Some("in 3h")
        );
        assert_eq!(
            format_next_run("2026-12-30T10:00:00Z", now).as_deref(),
            Some("in 2d")
        );
    }

    #[test]
    fn live_countdown_and_cycle_progress_track_active_timers() {
        let now = "2026-12-28T10:00:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_second();
        assert_eq!(format_live_countdown("2026-12-28T10:00:00Z", now).as_deref(), Some("now"));
        assert_eq!(format_live_countdown("2026-12-28T10:00:42Z", now).as_deref(), Some("42s"));
        assert_eq!(format_live_countdown("2026-12-28T10:04:05Z", now).as_deref(), Some("4m 05s"));
        assert_eq!(format_live_countdown("2026-12-28T12:15:00Z", now).as_deref(), Some("2h 15m"));
        assert_eq!(format_live_countdown("2026-12-30T13:00:00Z", now).as_deref(), Some("2d 3h"));

        let sched: ScheduleSummary = serde_json::from_value(json!({
            "id": "s1",
            "name": "Pulse",
            "prompt": "Check",
            "status": "active",
            "cadence": { "type": "every", "everyMs": 600_000 },
            "target": { "type": "agent", "agentId": "a1" },
            "createdAt": "2026-12-28T09:50:00Z",
            "updatedAt": "2026-12-28T09:50:00Z",
            "nextRunAt": "2026-12-28T10:02:30Z",
        }))
        .unwrap();
        let progress = cycle_progress(&sched, now).expect("progress");
        assert!((progress - 0.75).abs() < 0.01, "expected ~0.75, got {progress}");
    }

    #[test]
    fn upcoming_timeline_renders_cleanly_with_no_overlapping_text() {
        let (ctx, mut state) = state_with_schedules();
        let now = "2026-12-28T10:00:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_second();
        state.frame_now_secs = now;
        state.schedules.items[0].next_run_at = Some("2026-12-28T10:08:30Z".into());
        state.schedules.logs.insert(
            "a".into(),
            crate::state::ScheduleLogsState {
                runs: vec![
                    ScheduleRun {
                        id: "r1".into(),
                        started_at: "2026-12-28T09:45:00Z".into(),
                        ended_at: Some("2026-12-28T09:45:12Z".into()),
                        status: "succeeded".into(),
                        output: Some("All checks green".into()),
                        ..Default::default()
                    },
                    ScheduleRun {
                        id: "r2".into(),
                        started_at: "2026-12-28T09:30:00Z".into(),
                        ended_at: Some("2026-12-28T09:30:40Z".into()),
                        status: "failed".into(),
                        error: Some("Timed out".into()),
                        ..Default::default()
                    },
                ],
                loaded: true,
                loading: false,
                error: None,
            },
        );
        for (width, open) in [(1000.0, Some("a")), (420.0, None)] {
            remember("schedules/expanded", &open.map(str::to_owned));
            let items = texts(&mut state, &ctx, width);
            assert!(items.iter().any(|(t, _)| t == "Next up"), "should render Next up timeline");
            assert!(items.iter().any(|(t, _)| t == "in 8m 30s"), "should render live countdown");
            for (i, (text, rect)) in items.iter().enumerate() {
                assert!(rect.right() <= width, "{text} clipped at {width}");
                for (other, at) in &items[..i] {
                    let common = rect.intersect(*at);
                    assert!(
                        common.width() < 1.0 || common.height() < 1.0,
                        "{other} overlaps {text} at {width}"
                    );
                }
            }
        }
        remember("schedules/expanded", &None::<String>);
    }

    #[test]
    fn editor_sends_only_what_it_must() {
        let mut draft = ScheduleDraft {
            prompt: "sweep".into(),
            when: "weekdays at 9".into(),
            timezone: "UTC".into(),
            cwd: "/repo".into(),
            provider: "claude".into(),
            ..Default::default()
        };
        let made = save_fields(&draft, None).expect("complete");
        assert_eq!(made["cadence"]["expression"], "0 9 * * 1-5");
        assert_eq!(made["target"]["config"]["cwd"], "/repo");

        let old: ScheduleSummary = serde_json::from_value(json!({
            "id": "s1",
            "cadence": { "type": "cron", "expression": "0 9 * * 1-5" },
            "target": { "type": "agent", "agentId": "a" },
        }))
        .expect("schedule");
        draft.id = Some("s1".into());
        let changed = save_fields(&draft, Some(&old)).expect("complete");
        assert!(changed.get("cadence").is_none() && changed.get("target").is_none());
        assert_eq!(changed["name"], Value::Null);

        draft.timezone = "Nowhere/City".into();
        assert!(save_fields(&draft, Some(&old)).is_err());
    }

    #[test]
    fn editing_a_schedule_of_a_newer_daemon_keeps_when_it_runs() {
        let old: ScheduleSummary = serde_json::from_value(json!({
            "id": "s1",
            "prompt": "sweep",
            "cadence": { "type": "on-event", "event": "mail" },
            "target": { "type": "workflow" },
        }))
        .expect("schedule");
        let draft = edit_draft(&old);
        let changed = save_fields(&draft, Some(&old)).expect("complete");
        assert!(changed.get("cadence").is_none() && changed.get("target").is_none(), "{changed}");
    }

    fn make_workspace(
        id: &str,
        project: &str,
        name: &str,
        dir: &str,
        worktree: bool,
    ) -> WorkspaceDescriptor {
        WorkspaceDescriptor {
            id: id.into(),
            project_display_name: Some(project.into()),
            project_root_path: Some(dir.into()),
            workspace_directory: Some(dir.into()),
            workspace_kind: if worktree { "worktree".into() } else { "local".into() },
            name: name.into(),
            ..Default::default()
        }
    }

    fn make_agent_entry(
        id: &str,
        title: &str,
        workspace_id: Option<&str>,
        cwd: &str,
    ) -> crate::state::AgentEntry {
        let snap: crate::protocol::AgentSnapshot = serde_json::from_value(json!({
            "id": id,
            "provider": "claude",
            "cwd": cwd,
            "workspaceId": workspace_id,
            "title": title,
            "status": "idle",
        }))
        .unwrap();
        crate::state::AgentEntry::from_snapshot(snap, None)
    }

    fn reset_schedule_view_memory() {
        remember("schedules/bucket", ScheduleBucket::Active);
        remember("schedules/filter", String::new());
        remember("schedules/expanded", None::<String>);
        remember("schedules/confirm_delete", None::<String>);
    }

    fn assert_no_text_overlap(items: &[(String, Rect)], width: f32) {
        for (i, (text, rect)) in items.iter().enumerate() {
            assert!(rect.right() <= width, "{text} clipped at {width}");
            for (other, at) in &items[..i] {
                let common = rect.intersect(*at);
                assert!(
                    common.width() < 1.0 || common.height() < 1.0,
                    "{other} overlaps {text} at {width}"
                );
            }
        }
    }

    #[test]
    fn an_agent_named_like_its_workspace_is_named_once() {
        reset_schedule_view_memory();
        let (ctx, mut state) = test_ctx_and_state();
        let workspace = make_workspace("ws", "acme-web", "Redesign", "/work/acme-web", false);
        state.workspaces.insert("ws".into(), workspace);
        for (id, title) in [("same", "Redesign"), ("other", "Reviewer")] {
            state.agents.insert(id.into(), make_agent_entry(id, title, Some("ws"), "/work/acme-web"));
            state.schedules.items.push(
                serde_json::from_value(json!({
                    "id": id, "name": id, "prompt": "Look.", "status": "active",
                    "cadence": { "type": "every", "everyMs": 900_000 },
                    "target": { "type": "agent", "agentId": id },
                    "createdAt": "2026-12-28T10:00:00Z", "updatedAt": "2026-12-28T10:00:00Z",
                }))
                .unwrap(),
            );
        }
        state.schedules.loaded = true;
        state.schedules.last_fetched = Some(crate::time::Instant::now());
        let shown = texts(&mut state, &ctx, 1000.0);
        for about in ["Every 15 minutes · Never run · acme-web/Redesign", "Every 15 minutes · Never run · acme-web/Redesign · Reviewer"] {
            assert!(shown.iter().any(|(text, _)| text == about), "{about:?} is missing: {shown:?}");
        }
    }

    #[test]
    fn direct_workspace_schedule_shows_workspace_in_header_and_expanded_details() {
        reset_schedule_view_memory();
        let (ctx, mut state) = test_ctx_and_state();
        state.workspaces.insert(
            "ws-turbo".into(),
            make_workspace("ws-turbo", "hexu", "main", "/work/hexu", false),
        );
        state.workspaces.insert(
            "ws-wt".into(),
            make_workspace(
                "ws-wt",
                "hexu",
                "fix-auth",
                "/work/hexu/.worktrees/fix-auth",
                true,
            ),
        );
        state.sorted_workspace_ids = vec!["ws-turbo".into(), "ws-wt".into()];
        let created = "2026-12-28T10:00:00Z";
        state.schedules.items = vec![
            serde_json::from_value(json!({
                "id": "sched-direct",
                "name": "Nightly audit",
                "prompt": "Run nightly checks.",
                "status": "active",
                "workspaceId": "ws-turbo",
                "cadence": { "type": "every", "everyMs": 900_000 },
                "target": { "type": "new-agent", "config": { "provider": "claude", "cwd": "/work/hexu" } },
                "createdAt": created,
                "updatedAt": created,
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "id": "sched-cwd",
                "name": "Auth smoke",
                "prompt": "Verify auth.",
                "status": "active",
                "cadence": { "type": "every", "everyMs": 600_000 },
                "target": { "type": "new-agent", "config": { "provider": "claude", "cwd": "/work/hexu/.worktrees/fix-auth" } },
                "createdAt": created,
                "updatedAt": created,
            }))
            .unwrap(),
        ];
        state.schedules.loaded = true;
        state.schedules.last_fetched = Some(crate::time::Instant::now());

        let collapsed = texts(&mut state, &ctx, 1000.0);
        assert!(
            collapsed
                .iter()
                .any(|(t, _)| t.contains("Every 15 minutes") && t.contains("hexu")),
            "expected workspace name in collapsed subtitle: {collapsed:?}"
        );
        assert!(
            collapsed
                .iter()
                .any(|(t, _)| t.contains("Every 10 minutes") && t.contains("hexu/fix-auth")),
            "expected worktree workspace label in collapsed subtitle: {collapsed:?}"
        );
        assert_no_text_overlap(&collapsed, 1000.0);

        for (id, label, dir) in [
            ("sched-direct", "hexu", "/work/hexu"),
            ("sched-cwd", "hexu/fix-auth", "/work/hexu/.worktrees/fix-auth"),
        ] {
            remember("schedules/expanded", Some(id.to_owned()));
            for width in [1000.0, 420.0] {
                let expanded = texts(&mut state, &ctx, width);
                assert!(
                    expanded.iter().any(|(t, _)| t == "Workspace"),
                    "expected Workspace fact label for {id}"
                );
                assert!(
                    expanded.iter().any(|(t, _)| t == label),
                    "expected workspace value {label} in expanded details for {id}"
                );
                assert!(
                    expanded.iter().any(|(t, _)| t == "Directory"),
                    "expected Directory fact label for {id}"
                );
                assert!(
                    expanded.iter().any(|(t, _)| t.contains(dir)),
                    "expected directory {dir} in expanded details for {id}"
                );
                assert_no_text_overlap(&expanded, width);
            }
        }
        reset_schedule_view_memory();
    }

    #[test]
    fn heartbeat_schedule_resolves_and_displays_agent_workspace() {
        reset_schedule_view_memory();
        let (ctx, mut state) = test_ctx_and_state();
        state.workspaces.insert(
            "ws-boss".into(),
            make_workspace("ws-boss", "hexu", "main", "/work/hexu", false),
        );
        state.sorted_workspace_ids = vec!["ws-boss".into()];
        state.agents.insert(
            "boss-1".into(),
            make_agent_entry("boss-1", "BOSS", Some("ws-boss"), "/work/hexu"),
        );
        state.agents.insert(
            "orphan-1".into(),
            make_agent_entry("orphan-1", "Worker", None, "/tmp/fallback-dir"),
        );
        let created = "2026-12-28T10:00:00Z";
        state.schedules.items = vec![
            serde_json::from_value(json!({
                "id": "hb-boss",
                "name": "BOSS check-in",
                "prompt": "Review worker status.",
                "status": "active",
                "cadence": { "type": "every", "everyMs": 600_000 },
                "target": { "type": "agent", "agentId": "boss-1" },
                "createdAt": created,
                "updatedAt": created,
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "id": "hb-fallback",
                "name": "Fallback ping",
                "prompt": "Check logs.",
                "status": "active",
                "cadence": { "type": "every", "everyMs": 900_000 },
                "target": { "type": "agent", "agentId": "orphan-1" },
                "createdAt": created,
                "updatedAt": created,
            }))
            .unwrap(),
        ];
        state.schedules.loaded = true;
        state.schedules.last_fetched = Some(crate::time::Instant::now());

        let collapsed = texts(&mut state, &ctx, 1000.0);
        assert!(
            collapsed.iter().any(|(t, _)| {
                t.contains("Every 10 minutes") && t.contains("hexu") && t.contains("BOSS")
            }),
            "expected heartbeat subtitle to include workspace and agent: {collapsed:?}"
        );
        assert!(
            collapsed.iter().any(|(t, _)| {
                t.contains("Every 15 minutes")
                    && t.contains("/tmp/fallback-dir")
                    && t.contains("Worker")
            }),
            "expected fallback heartbeat subtitle to include agent cwd: {collapsed:?}"
        );

        remember("schedules/expanded", Some("hb-boss".to_owned()));
        let expanded = texts(&mut state, &ctx, 1000.0);
        assert!(expanded.iter().any(|(t, _)| t == "Workspace"));
        assert!(expanded.iter().any(|(t, _)| t == "hexu"));
        assert!(expanded.iter().any(|(t, _)| t == "Directory"));
        assert!(expanded.iter().any(|(t, _)| t == "/work/hexu"));
        assert_no_text_overlap(&expanded, 1000.0);

        let fallback = resolve_workspace(&state, &state.schedules.items[1]).expect("cwd fallback");
        assert_eq!(fallback.workspace_id, None);
        assert_eq!(fallback.label, "/tmp/fallback-dir");
        assert_eq!(fallback.directory.as_deref(), Some("/tmp/fallback-dir"));

        reset_schedule_view_memory();
    }

    #[test]
    fn clicking_workspace_link_selects_that_workspace() {
        reset_schedule_view_memory();
        let (ctx, mut state) = test_ctx_and_state();
        state.workspaces.insert(
            "ws-boss".into(),
            make_workspace("ws-boss", "hexu", "main", "/work/hexu", false),
        );
        state.sorted_workspace_ids = vec!["ws-boss".into()];
        state.agents.insert(
            "boss-1".into(),
            make_agent_entry("boss-1", "BOSS", Some("ws-boss"), "/work/hexu"),
        );
        let created = "2026-12-28T10:00:00Z";
        state.schedules.items = vec![
            serde_json::from_value(json!({
                "id": "hb-boss",
                "name": "BOSS check-in",
                "prompt": "Review worker status.",
                "status": "active",
                "cadence": { "type": "every", "everyMs": 600_000 },
                "target": { "type": "agent", "agentId": "boss-1" },
                "createdAt": created,
                "updatedAt": created,
            }))
            .unwrap(),
        ];
        state.schedules.loaded = true;
        state.schedules.last_fetched = Some(crate::time::Instant::now());
        state.active_view = crate::state::ActiveView::Schedules;
        state.selected_workspace_id = None;
        remember("schedules/expanded", Some("hb-boss".to_owned()));

        let items = texts(&mut state, &ctx, 1000.0);
        let ws_row_y = items
            .iter()
            .find_map(|(t, rect)| (t == "Workspace").then(|| rect.center().y))
            .expect("Workspace row");
        let link_rect = items
            .iter()
            .find_map(|(t, rect)| {
                (t == "hexu" && (rect.center().y - ws_row_y).abs() < 12.0).then_some(*rect)
            })
            .expect("clickable workspace link");

        let click_at = link_rect.center();
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 1200.0)));
        for events in [
            vec![egui::Event::PointerMoved(click_at)],
            vec![egui::Event::PointerButton {
                pos: click_at,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            vec![egui::Event::PointerButton {
                pos: click_at,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        ] {
            let input = egui::RawInput {
                screen_rect,
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| show_schedules_screen(ui, &mut state));
            out.textures_delta.clear();
        }

        assert_eq!(state.selected_workspace_id.as_deref(), Some("ws-boss"));
        assert_eq!(state.active_view, crate::state::ActiveView::Conversation);
        reset_schedule_view_memory();
    }

    #[test]
    fn filtering_schedules_by_workspace_name_works() {
        reset_schedule_view_memory();
        let (ctx, mut state) = test_ctx_and_state();
        state.workspaces.insert(
            "ws-turbo".into(),
            make_workspace("ws-turbo", "hexu", "main", "/work/hexu", false),
        );
        state.workspaces.insert(
            "ws-billing".into(),
            make_workspace("ws-billing", "billing-api", "v2-migration", "/srv/billing-v2", true),
        );
        state.sorted_workspace_ids = vec!["ws-turbo".into(), "ws-billing".into()];
        state.agents.insert(
            "boss-1".into(),
            make_agent_entry("boss-1", "BOSS", Some("ws-turbo"), "/work/hexu"),
        );
        let created = "2026-12-28T10:00:00Z";
        state.schedules.items = vec![
            serde_json::from_value(json!({
                "id": "hb-boss",
                "name": "Supervisor pulse",
                "prompt": "Check queue.",
                "status": "active",
                "cadence": { "type": "every", "everyMs": 600_000 },
                "target": { "type": "agent", "agentId": "boss-1" },
                "createdAt": created,
                "updatedAt": created,
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "id": "sched-billing",
                "name": "Ledger sync",
                "prompt": "Reconcile invoices.",
                "status": "active",
                "cadence": { "type": "every", "everyMs": 3_600_000 },
                "target": { "type": "new-agent", "config": { "provider": "claude", "cwd": "/srv/billing-v2" } },
                "createdAt": created,
                "updatedAt": created,
            }))
            .unwrap(),
        ];
        state.schedules.loaded = true;
        state.schedules.last_fetched = Some(crate::time::Instant::now());

        remember("schedules/filter", "hexu".to_owned());
        let turbo_texts = texts(&mut state, &ctx, 1000.0);
        assert!(turbo_texts.iter().any(|(t, _)| t == "Supervisor pulse"));
        assert!(!turbo_texts.iter().any(|(t, _)| t == "Ledger sync"));

        remember("schedules/filter", "v2-migration".to_owned());
        let billing_texts = texts(&mut state, &ctx, 1000.0);
        assert!(billing_texts.iter().any(|(t, _)| t == "Ledger sync"));
        assert!(!billing_texts.iter().any(|(t, _)| t == "Supervisor pulse"));

        remember("schedules/filter", "/srv/billing-v2".to_owned());
        let dir_texts = texts(&mut state, &ctx, 1000.0);
        assert!(dir_texts.iter().any(|(t, _)| t == "Ledger sync"));
        assert!(!dir_texts.iter().any(|(t, _)| t == "Supervisor pulse"));

        reset_schedule_view_memory();
    }

    #[test]
    fn large_schedule_list_scales_with_visible_rows() {
        reset_schedule_view_memory();
        let (ctx, mut state) = test_ctx_and_state();
        let created = "2026-12-28T10:00:00Z";
        state.schedules.items = (0..2_000)
            .map(|i| {
                serde_json::from_value(json!({
                    "id": format!("sched-{i:04}"),
                    "name": format!("Job {i:04}"),
                    "prompt": "Check system health.",
                    "status": "active",
                    "cadence": { "type": "every", "everyMs": 900_000 },
                    "target": { "type": "new-agent", "config": { "provider": "claude", "cwd": "/tmp/repo" } },
                    "createdAt": created,
                    "updatedAt": created,
                }))
                .unwrap()
            })
            .collect();
        state.schedules.loaded = true;
        state.schedules.last_fetched = Some(crate::time::Instant::now());

        let mut out = egui::FullOutput::default();
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0)));
        for _ in 0..2 {
            out = ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| {
                show_schedules_screen(ui, &mut state);
            });
            out.textures_delta.clear();
        }
        let painted_jobs = out
            .shapes
            .iter()
            .filter(|shape| matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text().starts_with("Job ")))
            .count();
        assert!(
            (1..=20).contains(&painted_jobs),
            "expected only visible rows to be painted, got {painted_jobs}"
        );
        reset_schedule_view_memory();
    }

    #[test]
    fn monthly_upcoming_schedule_expands_horizon_to_30_days() {
        let (window, ticks) = timeline_window(15 * 86_400);
        assert_eq!(window, 2_592_000);
        assert_eq!(ticks, ["Now", "+1w", "+2w", "+3w", "+30d"]);
    }

    #[test]
    fn iso_timestamp_cache_hits_and_stays_bounded() {
        ISO_SECS_CACHE.with(|cell| {
            let mut cache = cell.borrow_mut();
            cache.entries.clear();
            cache.hits = 0;
            cache.misses = 0;
        });

        let a = "2026-12-28T10:00:00Z";
        let b = "2026-12-28T11:30:00Z";
        let first_a = parse_iso_secs(a).expect("valid iso");
        let first_b = parse_iso_secs(b).expect("valid iso");
        assert_eq!(first_b - first_a, 5_400);
        assert_eq!(parse_iso_secs(a), Some(first_a));
        assert_eq!(parse_iso_secs(b), Some(first_b));
        assert_eq!(parse_iso_secs("not-a-timestamp"), None);
        assert_eq!(parse_iso_secs("not-a-timestamp"), None);

        ISO_SECS_CACHE.with(|cell| {
            let cache = cell.borrow();
            assert_eq!(cache.misses, 3, "expected 3 initial misses");
            assert_eq!(cache.hits, 3, "expected 3 cache hits on repeated reads");
        });

        for i in 0..=ISO_CACHE_CAP + 32 {
            let key = format!("invalid-iso-{i}");
            let _ = parse_iso_secs(&key);
        }
        ISO_SECS_CACHE.with(|cell| {
            assert!(cell.borrow().entries.len() <= ISO_CACHE_CAP);
        });
    }

    #[test]
    fn custom_cron_without_prose_still_describes_expression_and_invalid_zone_shows_error() {
        let (ctx, mut state) = state_with_schedules();
        state.connection = ConnectionState::Connected(Default::default());
        state.schedules.editor = Some(ScheduleDraft {
            prompt: "Run job".into(),
            picked: Picked { repeat: Repeat::Custom, ..Default::default() },
            when: "5 4 3 2 1".into(),
            timezone: "UTC".into(),
            cwd: "/tmp/repo".into(),
            provider: "claude".into(),
            ..Default::default()
        });
        let shown = texts(&mut state, &ctx, 640.0);
        assert!(
            shown.iter().any(|(t, _)| t.contains("5 4 3 2 1 (UTC)")),
            "expected fallback cron summary, got: {shown:?}"
        );

        state.schedules.editor.as_mut().unwrap().timezone = "Nowhere/City".into();
        let invalid = texts(&mut state, &ctx, 640.0);
        let tz_errors = invalid
            .iter()
            .filter(|(t, _)| t.contains("is not a time zone"))
            .count();
        assert_eq!(tz_errors, 1, "expected single timezone validation message: {invalid:?}");
    }
}
