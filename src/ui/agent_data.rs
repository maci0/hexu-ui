//! The tab of the Resources page with the sessions, memories and other files that agents keep.

use crate::agent_data::{Item, Kind, Listing, Owner, Progress};
use crate::clipboard::write_clipboard_text;
use crate::display::{home_relative, plural, provider_name, relative_time};
use crate::flow;
use crate::icons::Icon;
use crate::sidebar_tree::identity_initial;
use crate::state::AppState;
use crate::theme::{Palette, identity_color, ui_font, ui_row};
use crate::ui::plugins::list_card;
use crate::ui::processes::{Action, FIRST_CHEVRON_X, ProcessView, ROW_HEIGHT, format_memory, paint_name};
use crate::ui::scratch::{folder_name, rounded, time_ago};
use crate::ui::units::project_label;
use crate::ui::widgets::{
    ButtonKind, FxHasher, TextButton, Tone, card, copy_icon, empty_state, lines_tooltip,
    mark_copied, muted, neutral_fill, notice, paint_cached_text, paint_disclosure,
    paint_focus_ring, paint_hairline, paint_hover, paint_icon, paint_project_icon, paint_spinner,
    paint_vertical_rule, pointer_in, segmented_control, ui_text,
};
use egui::{Align2, Color32, Pos2, Rect, Sense, Ui, Vec2};
use fastframe_fonts::Weight;
use std::collections::HashSet;
use std::hash::{Hash as _, Hasher as _};
use std::path::Path;

const ACTION_W: f32 = 36.0;
const SIZE_W: f32 = 76.0;
const AGE_W: f32 = 52.0;
const COUNT_W: f32 = 176.0;
/// What a filter finds the items by whose folder no longer exists.
pub const GONE: &str = "folder is gone";

/// Items of one project, or of a provider for all projects.
#[derive(Clone, Debug, Default, PartialEq)]
struct Group {
    key: String,
    title: String,
    detail: String,
    /// What its icon is looked up by. Empty for a provider.
    folder: String,
    provider: &'static str,
    items: Vec<usize>,
    bytes: u64,
    /// How many there are of each kind.
    counts: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Group { at: usize, open: bool },
    Item { at: usize, group: usize },
}

/// Inner corner radius of rows inside [`list_card`], matching the card border across themes.
const fn card_inner_radius(p: &Palette) -> u8 {
    if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        3
    } else {
        7
    }
}

/// Corner radius of the proportional overview bar across classic and modern themes.
const fn bar_radius(p: &Palette) -> u8 {
    if p.win2k || p.macos9 || p.nextstep { 0 } else { 2 }
}

/// Keys every input read by [`AgentDataPage::ensure_fresh`] so cached rows never go stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CacheKey {
    revision: u64,
    kind: Option<Kind>,
    filter_hash: u64,
    toggled_hash: u64,
    projects_hash: u64,
    providers_hash: u64,
}

impl CacheKey {
    fn new(state: &AppState, kind: Option<Kind>, filter: &str, toggled: &HashSet<String>) -> Self {
        let mut filter_hasher = FxHasher::default();
        filter.trim().hash(&mut filter_hasher);
        // XOR + sum per-entry hashes so HashSet iteration order cannot perturb the key
        // and duplicate/symmetric hashes cannot cancel out.
        let mut toggled_xor = 0_u64;
        let mut toggled_sum = 0_u64;
        for entry in toggled {
            let mut entry_hasher = FxHasher::default();
            entry.hash(&mut entry_hasher);
            let value = entry_hasher.finish();
            toggled_xor ^= value;
            toggled_sum = toggled_sum.wrapping_add(value);
        }
        let mut toggled_hasher = FxHasher::default();
        toggled.len().hash(&mut toggled_hasher);
        toggled_xor.hash(&mut toggled_hasher);
        toggled_sum.hash(&mut toggled_hasher);

        let mut projects_hasher = FxHasher::default();
        state.projects.len().hash(&mut projects_hasher);
        let mut proj_xor = 0_u64;
        let mut proj_sum = 0_u64;
        for project in state.projects.values() {
            let mut item = FxHasher::default();
            project.project_root_path.trim_end_matches('/').hash(&mut item);
            project.effective_name().hash(&mut item);
            let value = item.finish();
            proj_xor ^= value;
            proj_sum = proj_sum.wrapping_add(value);
        }
        proj_xor.hash(&mut projects_hasher);
        proj_sum.hash(&mut projects_hasher);
        state.empty_projects.len().hash(&mut projects_hasher);
        for project in &state.empty_projects {
            project.project_root_path.trim_end_matches('/').hash(&mut projects_hasher);
            project.effective_name().hash(&mut projects_hasher);
        }

        let mut providers_hasher = FxHasher::default();
        state.providers.len().hash(&mut providers_hasher);
        for provider in &state.providers {
            provider.provider.hash(&mut providers_hasher);
            provider.label.hash(&mut providers_hasher);
        }

        Self {
            revision: state.agent_data.revision,
            kind,
            filter_hash: filter_hasher.finish(),
            toggled_hash: toggled_hasher.finish(),
            projects_hash: projects_hasher.finish(),
            providers_hash: providers_hasher.finish(),
        }
    }
}

/// The rows laid out for the last listing.
#[derive(Clone, Debug, Default)]
pub struct AgentDataPage {
    /// `None` shows all kinds.
    kind: Option<Kind>,
    groups: Vec<Group>,
    rows: Vec<Row>,
    built_from: Option<CacheKey>,
    #[cfg(test)]
    rebuilds: usize,
}

fn counts_text(listing: &Listing, items: &[usize]) -> String {
    let count = |kind: Kind| items.iter().filter(|at| listing.items[**at].kind == kind).count();
    let memories = match count(Kind::Memory) {
        1 => "1 memory".to_owned(),
        count => format!("{count} memories"),
    };
    let counts = [
        (count(Kind::Session), plural(count(Kind::Session), "session")),
        (count(Kind::Memory), memories),
        (count(Kind::Other), plural(count(Kind::Other), "other item")),
    ];
    let counts: Vec<_> = counts.into_iter().filter(|(n, _)| *n > 0).map(|(_, text)| text).collect();
    counts.join(", ")
}

fn name_group(state: &AppState, owner: &Owner, gone: bool) -> Group {
    match owner {
        Owner::Project(folder) if folder == "/tmp" => Group {
            key: "data /tmp".into(),
            title: "Temporary folders".into(),
            detail: "/tmp".into(),
            folder: folder.clone(),
            ..Group::default()
        },
        Owner::Project(folder) => Group {
            key: format!("data {folder}"),
            title: project_label(state, folder),
            detail: match (folder.starts_with('/'), gone) {
                // Only an encoded name is left of some folders, and the title is that name.
                (false, true) => GONE.to_owned(),
                (_, true) => format!("{}, {GONE}", home_relative(Path::new(folder))),
                (_, false) => home_relative(Path::new(folder)),
            },
            folder: folder.clone(),
            ..Group::default()
        },
        Owner::Provider(provider) => Group {
            key: format!("data provider {provider}"),
            title: provider_name(&state.providers, provider),
            detail: "for all projects".into(),
            provider,
            ..Group::default()
        },
    }
}

/// The items of `kind` that match `query`, by project, the largest group first.
fn build_groups(state: &AppState, listing: &Listing, kind: Option<Kind>, query: &str) -> Vec<Group> {
    let matches = |text: &str| text.to_lowercase().contains(query);
    let mut groups = Vec::with_capacity(listing.groups.len());
    for source in &listing.groups {
        let mut group = name_group(state, &source.owner, source.gone);
        let all = query.is_empty() || matches(&group.title) || matches(&group.detail);
        let is_match = |at: &&usize| {
            let item = &listing.items[**at];
            let of_kind = kind.is_none_or(|kind| kind == item.kind);
            of_kind
                && (all
                    || (item.gone && GONE.contains(query))
                    || [&item.title, &item.detail, &item.path].into_iter().any(|text| matches(text))
                    || item.folder.as_deref().is_some_and(matches)
                    || matches(&provider_name(&state.providers, item.provider)))
        };
        group.items = source.items.iter().filter(is_match).copied().collect();
        if group.items.is_empty() {
            continue;
        }
        group.bytes = group.items.iter().filter_map(|at| listing.items[*at].bytes).sum();
        group.counts = counts_text(listing, &group.items);
        groups.push(group);
    }
    groups.sort_by_key(|group| std::cmp::Reverse(group.bytes));
    groups
}

impl AgentDataPage {
    pub const fn kind(&self) -> Option<Kind> {
        self.kind
    }

    /// Lays the rows out again on the next frame.
    pub const fn invalidate(&mut self) {
        self.built_from = None;
    }

    fn ensure_fresh(&mut self, state: &AppState, filter: &str, toggled: &HashSet<String>) {
        let key = CacheKey::new(state, self.kind, filter, toggled);
        let Some(listing) = state.agent_data.listing().filter(|_| self.built_from != Some(key))
        else {
            return;
        };
        let query = filter.trim().to_lowercase();
        self.groups = build_groups(state, listing, self.kind, &query);
        self.rows.clear();
        for (group, known) in self.groups.iter().enumerate() {
            let open = !query.is_empty() ^ toggled.contains(&known.key);
            self.rows.push(Row::Group { at: group, open });
            if open {
                self.rows.extend(known.items.iter().map(|at| Row::Item { at: *at, group }));
            }
        }
        self.built_from = Some(key);
        #[cfg(test)]
        {
            self.rebuilds += 1;
        }
    }
}

/// What a run is busy with, in words.
pub fn agent_progress_text(listing: Option<&Listing>) -> Option<String> {
    match listing?.progress {
        Progress::Idle => None,
        Progress::Listing => Some("Looking for sessions".to_owned()),
        Progress::Reading(left) => Some(format!("Reading {}", plural(left, "title"))),
        Progress::Measuring(left) => Some(format!("Measuring {}", plural(left, "folder"))),
    }
}

fn show_loading(ui: &mut Ui, state: &AppState, p: &Palette) {
    ui.add_space((ui.available_height() * 0.36 - 20.0).max(48.0));
    let size = Vec2::new(ui.available_width(), 20.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    paint_spinner(ui.painter(), rect.center(), 8.0, p.foreground_muted, state.anim_time());
    ui.add_space(8.0);
    let status = agent_progress_text(state.agent_data.listing())
        .unwrap_or_else(|| "Scanning agent data…".to_owned());
    ui.vertical_centered(|ui| {
        ui.label(muted(p, status));
    });
    if crate::motion::effect(crate::motion::Effect::StatusMotion) {
        ui.ctx().request_repaint();
    }
}

fn storage_overview(ui: &mut Ui, state: &AppState, p: &Palette, listing: &Listing) {
    let total: u64 = listing.totals.iter().map(|(_, bytes)| bytes).sum();
    if total == 0 {
        return;
    }

    card(ui, p, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(ui_text(format_memory(total), 13.0, p.foreground).strong());
            ui.label(muted(p, "Measured on this computer"));
        });
        ui.add_space(4.0);
        let (track, track_resp) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 8.0), Sense::hover());
        let cap = bar_radius(p);
        ui.painter().rect_filled(track, f32::from(cap), neutral_fill(p));
        let mut counted = 0;
        let mut segments = Vec::with_capacity(listing.totals.len());
        for (provider, bytes) in &listing.totals {
            let x = |bytes: u64| track.left() + track.width() * (bytes as f64 / total as f64) as f32;
            let left = x(counted);
            counted += bytes;
            let right = x(counted);
            if right - left < 0.5 {
                continue;
            }
            segments.push((*provider, left, right));
        }
        let last = segments.len().saturating_sub(1);
        for (idx, (provider, left, right)) in segments.into_iter().enumerate() {
            let segment = Rect::from_min_max(
                Pos2::new(left, track.top()),
                Pos2::new(right, track.bottom()),
            );
            let r_left = if idx == 0 { cap } else { 0 };
            let r_right = if idx == last { cap } else { 0 };
            let radius = egui::CornerRadius { nw: r_left, sw: r_left, ne: r_right, se: r_right };
            let color = identity_color(provider);
            let color = if p.eink { crate::eink::grey(color) } else { color };
            ui.painter().rect_filled(segment, radius, color);
        }
        if track_resp.hovered() {
            let lines: Vec<_> = listing
                .totals
                .iter()
                .map(|(provider, bytes)| {
                    let name = provider_name(&state.providers, provider);
                    let pct = (*bytes as f64 / total as f64) * 100.0;
                    (format!("{name}: {} ({pct:.0}%)", format_memory(*bytes)), false)
                })
                .collect();
            lines_tooltip(track_resp, p, &lines);
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            for (provider, bytes) in &listing.totals {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let (swatch, _) =
                        ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                    let color = identity_color(provider);
                    let color = if p.eink { crate::eink::grey(color) } else { color };
                    ui.painter().circle_filled(swatch.center(), 3.5, color);
                    let name = provider_name(&state.providers, provider);
                    ui.label(muted(p, format!("{name} {}", format_memory(*bytes))));
                });
            }
        });
    });
    ui.add_space(10.0);
}

pub fn show_agent_data(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    page: &mut AgentDataPage,
    filter: &str,
    toggled: &HashSet<String>,
) -> Option<Action> {
    let Some(listing) = state.agent_data.listing() else {
        show_loading(ui, state, p);
        return None;
    };
    storage_overview(ui, state, p, listing);
    ui.horizontal(|ui| {
        let kinds = [
            (None, "All"),
            (Some(Kind::Session), "Sessions"),
            (Some(Kind::Memory), "Memories"),
            (Some(Kind::Other), "Other"),
        ];
        if let Some(kind) = segmented_control(ui, p, &kinds, page.kind()) {
            page.kind = kind;
            page.invalidate();
        }
    });
    ui.add_space(10.0);
    if listing.scan_failed {
        notice(ui, p, Icon::TriangleAlert, Tone::Warning, "The agent data scan could not start.");
        ui.add_space(6.0);
    }
    if let Some(issue) = listing.history_issue {
        notice(ui, p, Icon::TriangleAlert, Tone::Warning, issue);
        ui.add_space(6.0);
    }
    for provider in &listing.unavailable_sessions {
        let name = provider_name(&state.providers, provider);
        notice(
            ui,
            p,
            Icon::TriangleAlert,
            Tone::Warning,
            &format!("Could not read the {name} session database."),
        );
        ui.add_space(6.0);
    }
    page.ensure_fresh(state, filter, toggled);
    if page.rows.is_empty() {
        if listing.progress != Progress::Idle {
            show_loading(ui, state, p);
            return None;
        }
        let unavailable = listing.scan_failed
            || (!listing.unavailable_sessions.is_empty()
                && matches!(page.kind, None | Some(Kind::Session)));
        let (title, detail) = if unavailable {
            ("Agent data unavailable", "No entries could be shown for this selection.")
        } else if !filter.trim().is_empty() {
            ("No matches", "Try a title, project, provider, or session ID.")
        } else if page.kind == Some(Kind::Session) {
            ("No sessions", "Agent sessions on this computer show up here.")
        } else if page.kind == Some(Kind::Memory) {
            ("No memories", "What agents remember about you and your projects shows up here.")
        } else if page.kind == Some(Kind::Other) {
            ("No other files", "Caches and other files kept by agents show up here.")
        } else {
            ("No agent data", "Sessions and memories of the agents on this computer show up here.")
        };
        let filtered = !filter.trim().is_empty();
        let clear = (!unavailable && filtered)
            .then(|| TextButton::new(ButtonKind::Secondary, "Clear filter"));
        if empty_state(ui, p, Icon::Brain, title, detail, clear) {
            return Some(Action::SwitchView(ProcessView::AgentData, String::new()));
        }
        return None;
    }
    let mut action = None;
    list_card(ui, p, |ui| {
        let height = ui_row(ROW_HEIGHT);
        let count = page.rows.len();
        let size = Vec2::new(ui.available_width(), height * count as f32);
        let (all, slot) = ui.allocate_exact_size(size, Sense::hover());
        let inner_r = card_inner_radius(p);
        // There can be thousands of rows, so only those in view are touched.
        let view = ui.clip_rect();
        let row_at = |y: f32| ((y - all.top()) / height).max(0.0) as usize;
        for at in row_at(view.top())..count.min(row_at(view.bottom()) + 1) {
            let top = all.top() + height * at as f32;
            let rect = Rect::from_min_size(Pos2::new(all.left(), top), Vec2::new(all.width(), height));
            let corners = (if at == 0 { inner_r } else { 0 }, if at + 1 == count { inner_r } else { 0 });
            let place = Place { rect, corners, divider: at > 0, list: slot.id };
            let picked = match page.rows[at] {
                Row::Group { at, open } => show_group(ui, state, p, place, &page.groups[at], open),
                Row::Item { at, group } => {
                    show_item(ui, state, p, place, &listing.items[at], &page.groups[group])
                }
            };
            action = picked.or(action.take());
        }
    });
    action
}

/// Where a row is in the list.
#[derive(Clone, Copy)]
struct Place {
    rect: Rect,
    /// The radius of its upper and its lower corners.
    corners: (u8, u8),
    /// Whether this row sits below another row and should paint a top hairline when needed.
    divider: bool,
    list: egui::Id,
}

/// Paints a figure that ends at `right` and returns its painted width.
fn figure(ui: &Ui, right: f32, cy: f32, text: String, weight: Weight, color: Color32) -> f32 {
    let (at, font) = (Pos2::new(right, cy), ui_font(weight, 12.0));
    paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, text, font, color).width()
}

fn show_group(
    ui: &Ui,
    state: &AppState,
    p: &Palette,
    Place { rect, corners, divider, list }: Place,
    group: &Group,
    open: bool,
) -> Option<Action> {
    let resp = ui
        .interact(rect, list.with(&group.key), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let hovered = resp.has_focus() || pointer_in(ui, rect);
    let cy = rect.center().y;
    if divider {
        paint_hairline(ui, p, rect);
    }
    paint_hover(ui, p, resp.id, rect, rounded(corners), hovered);
    paint_focus_ring(ui, p, rect, &resp);
    flow::opens(&resp);
    let tint = if hovered { p.foreground } else { p.foreground_muted };
    let left = rect.left() + FIRST_CHEVRON_X;
    paint_disclosure(ui, p, Pos2::new(left, cy), open, tint);
    let icon_at = Pos2::new(left + 22.0, cy);
    if group.folder.is_empty() {
        paint_icon(ui, provider_icon(group.provider), icon_at, 16.0, p.foreground_muted);
    } else {
        let label = folder_name(&group.folder);
        let fallback = (identity_color(&label), identity_initial(&label));
        paint_project_icon(ui, icon_at, 16.0, state.project_icon_for_cwd(&group.folder), fallback);
    }
    let name_left = left + 38.0;
    let mut right = rect.right() - ui_row(ACTION_W);
    if right - name_left >= ui_row(88.0) {
        figure(ui, right, cy, format_memory(group.bytes), Weight::Medium, p.foreground);
        right -= ui_row(SIZE_W);
    }
    if rect.width() >= ui_row(560.0) {
        let used = figure(ui, right, cy, group.counts.clone(), Weight::Regular, p.foreground_muted);
        right -= ui_row(COUNT_W).max(used + 12.0);
    }
    paint_name(ui, p, name_left, cy, right.max(name_left), (&group.title, &group.detail), Weight::Medium);
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::DisclosureTriangle, ui.is_enabled(), open, &group.title)
    });
    let clicked = resp.clicked();
    if pointer_in(ui, rect) {
        let mut lines = vec![(group.title.clone(), false)];
        if !group.detail.is_empty() {
            lines.push((group.detail.clone(), !group.folder.is_empty()));
        }
        lines.push((format!("{} ({})", group.counts, format_memory(group.bytes)), false));
        lines_tooltip(resp, p, &lines);
    }
    clicked.then(|| Action::Toggle(group.key.clone()))
}

fn provider_icon(provider: &str) -> Icon {
    if matches!(provider, "paseo" | "hexu") { Icon::Server } else { Icon::for_provider(provider) }
}

/// What stands for an item. A session that is in no index and wrote no title has none.
pub fn title_of(item: &Item) -> &str {
    if item.title.is_empty() { "Untitled session" } else { &item.title }
}

/// What a row says after its title.
fn detail_of(item: &Item, group: &Group) -> String {
    let mut parts = Vec::new();
    if !item.detail.is_empty() {
        parts.push(item.detail.clone());
    }
    if item.kind == Kind::Other {
        // Each account can have files with the same name. The row for the rest has the folder itself.
        let path = Path::new(&item.path);
        let folder = if item.path == item.id { path } else { path.parent().unwrap_or(path) };
        parts.push(home_relative(folder));
    }
    if let Some(folder) = item.folder.as_ref().filter(|folder| **folder != group.folder) {
        parts.push(home_relative(Path::new(folder)));
    }
    if item.archived {
        parts.push("archived".to_owned());
    }
    if item.subagents > 0 {
        parts.push(format!("with {}", plural(item.subagents, "subagent")));
    }
    parts.join(", ")
}

fn describe(state: &AppState, item: &Item, now: i64) -> Vec<(String, bool)> {
    let provider = provider_name(&state.providers, item.provider);
    let kind = match item.kind {
        Kind::Session => "Session",
        Kind::Memory => "Memory",
        Kind::Other => "Files",
    };
    let mut lines = vec![(title_of(item).to_owned(), false)];
    if !item.detail.is_empty() {
        lines.push((item.detail.clone(), false));
    }
    let changed = time_ago(item.modified, now);
    lines.push((format!("{kind} of {provider}, last changed {changed}"), false));
    if let Some(folder) = &item.folder {
        let folder = home_relative(Path::new(folder));
        let gone = if item.gone { format!(", {GONE}") } else { String::new() };
        lines.push((format!("In {folder}{gone}"), false));
    }
    lines.push((home_relative(Path::new(&item.path)), true));
    if item.kind == Kind::Session && item.bytes.is_none() {
        lines.push(("Its size is not known, since it shares a database with others".to_owned(), false));
    }
    if item.agent.as_ref().is_some_and(|id| state.agents.contains_key(id)) {
        lines.push(("Click to open the agent".to_owned(), false));
    }
    lines
}

fn show_item(
    ui: &Ui,
    state: &AppState,
    p: &Palette,
    Place { rect, corners, list, .. }: Place,
    item: &Item,
    group: &Group,
) -> Option<Action> {
    // Sessions in a database have the same path.
    let id = list.with((&item.path, &item.id));
    let agent = item.agent.as_ref().filter(|id| state.agents.contains_key(*id));
    let sense = if agent.is_some() { Sense::click() } else { Sense::hover() };
    let mut resp = ui.interact(rect, id, sense);
    if agent.is_some() {
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    let cy = rect.center().y;
    let copy_id = id.with("copy");
    let pointer_over = pointer_in(ui, rect);
    let active = resp.has_focus()
        || ui.ctx().memory(|m| m.has_focus(copy_id))
        || pointer_over;
    paint_hover(ui, p, id, rect, rounded(corners), active);
    if agent.is_some() {
        paint_focus_ring(ui, p, rect, &resp);
        flow::opens(&resp);
    }
    let action_w = ui_row(ACTION_W);
    let mut copy_clicked = false;
    let mut copy_hovered = false;
    if active {
        let center = Pos2::new(rect.right() - action_w * 0.5, cy);
        let copy = copy_icon(ui, id, "Copy path").small();
        let copy_resp = copy.show_at(ui, p, center, copy_id);
        copy_hovered = copy_resp.hovered();
        if copy_resp.clicked() {
            write_clipboard_text(ui.ctx(), &item.path);
            mark_copied(ui, id);
            copy_clicked = true;
        }
    }
    let action = agent.filter(|_| !copy_clicked && resp.clicked()).map(|id| Action::Open(id.clone()));
    let now = if state.frame_now_secs > 0 {
        state.frame_now_secs
    } else {
        jiff::Timestamp::now().as_second()
    };
    let guide = (rect.left() + FIRST_CHEVRON_X).floor();
    paint_vertical_rule(ui, guide, rect.y_range(), p.tree_guide);
    let left = rect.left() + FIRST_CHEVRON_X + 22.0;
    let name_left = left + 16.0;
    let mut right = rect.right() - action_w;
    if right - name_left >= ui_row(88.0) {
        if let Some(bytes) = item.bytes {
            figure(ui, right, cy, format_memory(bytes), Weight::Regular, p.foreground_muted);
        }
        right -= ui_row(SIZE_W);
    }
    if rect.width() >= ui_row(480.0) {
        let age = relative_time(item.modified, now);
        figure(ui, right, cy, age, Weight::Regular, p.foreground_extra_muted);
        right -= ui_row(AGE_W);
    }
    let icon = if item.kind == Kind::Memory { Icon::Brain } else { provider_icon(item.provider) };
    paint_icon(ui, icon, Pos2::new(left, cy), 14.0, p.foreground_muted);
    let detail = detail_of(item, group);
    paint_name(ui, p, name_left, cy, right.max(name_left), (title_of(item), &detail), Weight::Regular);
    resp.widget_info(|| {
        let role = if agent.is_some() { egui::Role::Button } else { egui::Role::Label };
        egui::WidgetInfo::labeled(role, ui.is_enabled(), title_of(item))
    });
    if pointer_over && !copy_hovered {
        lines_tooltip(resp, p, &describe(state, item, now));
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_data::{Known, item};
    use crate::config::AppConfig;
    use crate::protocol::AgentSnapshot;
    use crate::state::AgentEntry;
    use crate::theme::ThemeKind;
    use std::collections::HashMap;

    fn state() -> AppState {
        let text = fastframe_text::detect();
        let url = "ws://127.0.0.1:1/ws".to_owned();
        let config = AppConfig::default();
        let mut state = AppState::new(url, None, ThemeKind::PaseoDark, text, None, config);
        let snapshot = AgentSnapshot { id: "a1".into(), cwd: "/w/app".into(), ..Default::default() };
        state.agents.insert("a1".into(), AgentEntry::from_snapshot(snapshot, None));
        let known = Known {
            projects: [("/w/app", "/w/app"), ("/w/trees/fix", "/w/app")]
                .map(|(folder, project)| (folder.to_owned(), project.to_owned()))
                .into(),
            agents: HashMap::from([("s1".to_owned(), ("a1".to_owned(), "Port the parser".to_owned()))]),
            ..Known::default()
        };
        let items = vec![
            item(Kind::Memory, "claude", "m1", Some("/w/app"), 900),
            item(Kind::Session, "claude", "s1", Some("/w/app"), 10),
            item(Kind::Session, "codex", "s2", Some("/w/trees/fix"), 40),
            item(Kind::Session, "codex", "s3", Some("/tmp/x"), 7),
            item(Kind::Other, "codex", "cache", None, 20 << 20),
        ];
        state.agent_data.set(items, &known);
        state
    }

    fn summary(state: &AppState, kind: Option<Kind>, query: &str) -> Vec<(String, u64, Vec<usize>, String)> {
        let groups = build_groups(state, state.agent_data.listing().expect("set"), kind, query);
        groups.into_iter().map(|g| (g.title, g.bytes, g.items, g.counts)).collect()
    }

    #[test]
    fn items_go_to_their_project_or_provider_with_sessions_first() {
        let expected = [
            ("Codex", 20 << 20, vec![4], "1 other item"),
            ("app", 950, vec![2, 1, 0], "2 sessions, 1 memory"),
            ("Temporary folders", 7, vec![3], "1 session"),
        ];
        let expected = expected.map(|(title, bytes, at, counts)| (title.to_owned(), bytes, at, counts.to_owned()));
        assert_eq!(summary(&state(), None, ""), expected);
    }

    #[test]
    fn kinds_and_the_filter_narrow_the_list() {
        let state = state();
        let at = |kind, query: &str| -> Vec<usize> {
            summary(&state, kind, query).into_iter().flat_map(|(_, _, at, _)| at).collect()
        };
        assert_eq!(at(Some(Kind::Memory), ""), [0]);
        assert_eq!(at(None, "parser"), [1]);
        assert_eq!(at(None, "claude"), [1, 0]);
        assert_eq!(at(Some(Kind::Session), "trees/fix"), [2]);
        assert_eq!(at(Some(Kind::Session), GONE), [2, 1, 3]);
        assert!(at(None, "nothing like it").is_empty());
    }

    #[test]
    fn a_row_says_what_its_group_does_not() {
        let state = state();
        let listing = state.agent_data.listing().expect("set");
        let group = Group { folder: "/w/app".into(), ..Group::default() };
        assert_eq!(detail_of(&listing.items[1], &group), "");
        assert_eq!(detail_of(&listing.items[2], &group), "/w/trees/fix");
        assert_eq!(detail_of(&listing.items[4], &group), "/data");
        let lines = describe(&state, &listing.items[1], 0);
        let lines: Vec<_> = lines.iter().map(|(line, _)| line.as_str()).collect();
        assert_eq!(lines[0], "Port the parser");
        assert_eq!(lines[2], "In /w/app, folder is gone");
        assert_eq!(lines.last(), Some(&"Click to open the agent"));
    }

    #[test]
    fn rows_are_painted_and_open_with_a_filter() {
        let state = state();
        let p = state.palette;
        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        let mut page = AgentDataPage::default();
        for (filter, rows) in [("", 3), ("app", 4)] {
            page.invalidate();
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                assert!(show_agent_data(ui, &state, &p, &mut page, filter, &HashSet::new()).is_none());
            });
            output.textures_delta.clear();
            assert_eq!(page.rows.len(), rows);
        }
    }

    #[test]
    fn row_cache_hits_on_unchanged_inputs_and_rebuilds_on_filter_or_toggle_change() {
        let state = state();
        let mut page = AgentDataPage::default();
        let mut toggled = HashSet::new();

        page.ensure_fresh(&state, "", &toggled);
        assert_eq!(page.rebuilds, 1);
        assert_eq!(page.rows.len(), 3);

        // Same inputs hit the cache without rebuilding.
        page.ensure_fresh(&state, "", &toggled);
        assert_eq!(page.rebuilds, 1);

        // Changing the filter invalidates automatically even without `invalidate()`.
        page.ensure_fresh(&state, "app", &toggled);
        assert_eq!(page.rebuilds, 2);
        assert_eq!(page.rows.len(), 4);

        // Repeating the same filter hits the cache.
        page.ensure_fresh(&state, "app", &toggled);
        assert_eq!(page.rebuilds, 2);

        // Toggling a group invalidates automatically.
        toggled.insert("data /w/app".into());
        page.ensure_fresh(&state, "app", &toggled);
        assert_eq!(page.rebuilds, 3);
        assert_eq!(page.rows.len(), 1);

        // Updating a provider label invalidates automatically.
        let mut state = state;
        state.providers.push(crate::protocol::ProviderSnapshotEntry {
            provider: "claude".into(),
            label: Some("Claude Custom".into()),
            ..Default::default()
        });
        page.ensure_fresh(&state, "app", &toggled);
        assert_eq!(page.rebuilds, 4);
    }

    #[test]
    fn filtered_empty_state_offers_clear_filter_action() {
        let state = state();
        let p = state.palette;
        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        let mut page = AgentDataPage::default();
        let mut frame = |events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 480.0))),
                events,
                ..Default::default()
            };
            let mut picked = None;
            let mut out = ctx.run_ui(input, |ui| {
                picked = show_agent_data(ui, &state, &p, &mut page, "no-such-match", &HashSet::new());
            });
            out.textures_delta.clear();
            let pos = out.shapes.into_iter().find_map(|s| match s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Clear filter" => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            });
            (picked, pos)
        };
        let (_, pos) = frame(Vec::new());
        let pos = pos.expect("Clear filter button is rendered");
        frame(vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let (picked, _) = frame(vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        assert!(matches!(picked, Some(Action::SwitchView(ProcessView::AgentData, ref f)) if f.is_empty()));
    }
}
