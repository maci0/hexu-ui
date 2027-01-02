//! The tab of the process list with what workspaces left in shared and scratch folders.

use crate::display::{home_relative, plural, relative_time};
use crate::flow;
use crate::clipboard::write_clipboard_text;
use crate::icons::Icon;
use crate::scratch::{self, Entry, Link, Listing, Owner, Progress};
use crate::sidebar_tree::identity_initial;
use crate::state::AppState;
use crate::theme::{Palette, identity_color, ui_font, ui_mono, ui_row};
use crate::ui::plugins::list_card;
use crate::ui::processes::{
    Action, FIRST_CHEVRON_X, ROW_HEIGHT, format_memory, paint_name,
};
use crate::ui::units::project_label;
use crate::ui::widgets::{
    FxHasher, IconButton, Tone, copy_icon, empty_state, keep_animated, lines_tooltip, mark_copied,
    muted, notice, paint_cached_text, paint_disclosure, paint_focus_ring, paint_hover, paint_icon,
    paint_meter, paint_path, paint_project_icon, paint_spinner, paint_truncated_text,
    paint_vertical_rule, pointer_in, row_galley_top, tooltip, truncated_galley,
};
use egui::emath::GuiRounding as _;
use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;
use std::cmp::Reverse;
use std::collections::HashSet;
use std::hash::{Hash as _, Hasher as _};
use std::path::Path;

const ACTION_W: f32 = 36.0;
const SIZE_W: f32 = 76.0;
const AGE_W: f32 = 52.0;
const COUNT_W: f32 = 84.0;
/// How much of the free width the name of an entry takes at most.
const NAME_SHARE: f32 = 0.55;
/// How many other agents a tooltip lists.
const OTHERS_SHOWN: usize = 4;

/// Entries of one workspace, or of a folder whose workspace is not known.
#[derive(Clone, Debug, Default, PartialEq)]
struct Group {
    key: String,
    title: String,
    detail: String,
    /// What its icon is looked up by. Empty for what no agent named.
    cwd: String,
    /// A workspace that can be opened.
    workspace: Option<String>,
    entries: Vec<usize>,
    bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Group { at: usize, open: bool },
    Entry(usize),
}

/// The rows laid out for the last listing.
#[derive(Clone, Debug, Default)]
pub struct ScratchPage {
    groups: Vec<Group>,
    grouped_bytes: u128,
    rows: Vec<Row>,
    built_from: Option<u64>,
    built_key: u64,
    #[cfg(test)]
    builds: usize,
}

fn cache_key(
    state: &AppState,
    listing: &Listing,
    filter: &str,
    toggled: &HashSet<String>,
) -> u64 {
    let mut h = FxHasher::default();
    state.scratch.revision.hash(&mut h);
    filter.trim().hash(&mut h);
    toggled.len().hash(&mut h);
    let mut toggled_xor = 0u64;
    let mut toggled_sum = 0u64;
    for key in toggled {
        let mut kh = FxHasher::default();
        key.hash(&mut kh);
        let v = kh.finish();
        toggled_xor ^= v;
        toggled_sum = toggled_sum.wrapping_add(v);
    }
    toggled_xor.hash(&mut h);
    toggled_sum.hash(&mut h);
    for group in &listing.groups {
        match &group.owner {
            Owner::Workspace(id) => {
                if let Some(ws) = state.workspaces.get(id) {
                    0u8.hash(&mut h);
                    ws.title_across_projects().hash(&mut h);
                    ws.name_beside_title().hash(&mut h);
                    ws.directory().hash(&mut h);
                } else if listing.workspaces.contains_key(id) {
                    1u8.hash(&mut h);
                } else {
                    2u8.hash(&mut h);
                    if let Some(folder) = group
                        .entries
                        .first()
                        .and_then(|&at| listing.entries.get(at))
                        .and_then(|entry| entry.folder.as_deref())
                    {
                        project_label(state, folder).hash(&mut h);
                    }
                }
            }
            Owner::Folder(folder) => {
                3u8.hash(&mut h);
                project_label(state, folder).hash(&mut h);
            }
            Owner::Unknown => {
                4u8.hash(&mut h);
            }
        }
    }
    h.finish()
}

pub fn folder_name(folder: &str) -> String {
    let trimmed = folder.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return folder.to_owned();
    }
    trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed).to_owned()
}

/// Names a workspace, archived or not.
fn workspace_group(state: &AppState, listing: &Listing, id: &str) -> Option<Group> {
    let key = format!("scratch {id}");
    if let Some(workspace) = state.workspaces.get(id) {
        return Some(Group {
            key,
            title: workspace.title_across_projects().to_owned(),
            detail: workspace.name_beside_title().to_owned(),
            cwd: workspace.directory().to_owned(),
            workspace: Some(id.to_owned()),
            ..Group::default()
        });
    }
    let workspace = listing.workspaces.get(id)?;
    let folder = home_relative(Path::new(&workspace.cwd));
    let is_archived = if workspace.archived { "archived, " } else { "" };
    Some(Group {
        key,
        title: workspace.title.clone(),
        detail: format!("{is_archived}{folder}"),
        cwd: workspace.cwd.clone(),
        ..Group::default()
    })
}

fn folder_group(state: &AppState, folder: &str, detail: &str) -> Group {
    Group {
        key: format!("scratch {folder}"),
        title: project_label(state, folder),
        detail: format!("{detail}, {}", home_relative(Path::new(folder))),
        cwd: folder.to_owned(),
        ..Group::default()
    }
}

/// Names a group and what it is looked up by, without its entries.
fn name_group(state: &AppState, listing: &Listing, group: &scratch::Group) -> Group {
    let first = &listing.entries[group.entries[0]];
    match &group.owner {
        Owner::Workspace(id) => workspace_group(state, listing, id).unwrap_or_else(|| {
            // It is gone since the listing was made.
            folder_group(state, first.folder.as_deref().unwrap_or_default(), "workspace not known")
        }),
        Owner::Folder(folder) => {
            let is_linked = first.link.is_some();
            let detail = if is_linked { "no workspace" } else { "workspace not known" };
            folder_group(state, folder, detail)
        }
        Owner::Unknown => Group {
            key: "scratch unlinked".into(),
            title: "Not linked".into(),
            detail: if listing.problem.is_some() {
                String::new()
            } else {
                "no agent’s commands name these".into()
            },
            ..Group::default()
        },
    }
}

/// The entries that match `query` by workspace, the largest first. What no agent named comes last.
fn build_groups(state: &AppState, listing: &Listing, query: &str) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::with_capacity(listing.groups.len());
    for source in &listing.groups {
        let mut group = name_group(state, listing, source);
        let matches = |text: &str| text.to_lowercase().contains(query);
        if query.is_empty() || matches(&group.title) || matches(&group.detail) {
            (group.entries, group.bytes) = (source.entries.clone(), source.bytes);
        } else {
            let is_match = |at: &usize| {
                let entry = &listing.entries[*at];
                let link = entry.link.as_ref();
                let agent = link.and_then(|link| listing.agents.get(&link.agent));
                matches(&entry.path)
                    || link.is_some_and(|link| {
                        matches(&link.action)
                            || link.subagent.as_deref().is_some_and(matches)
                    })
                    || agent.is_some_and(|agent| matches(&agent.title))
            };
            group.entries = source.entries.iter().copied().filter(is_match).collect();
            group.bytes = listing.total_bytes(&group.entries);
        }
        if !group.entries.is_empty() {
            groups.push(group);
        }
    }
    groups.sort_by_cached_key(|group| {
        (group.cwd.is_empty(), Reverse(group.bytes), group.title.to_lowercase())
    });
    groups
}

impl ScratchPage {
    /// Lays the rows out again on the next frame.
    pub const fn invalidate(&mut self) {
        self.built_from = None;
    }

    fn is_fresh(&self, state: &AppState, filter: &str, toggled: &HashSet<String>) -> bool {
        let Some(listing) = state.scratch.listing() else {
            return false;
        };
        self.built_from == Some(state.scratch.revision)
            && self.built_key == cache_key(state, listing, filter, toggled)
    }

    fn ensure_fresh(&mut self, state: &AppState, filter: &str, toggled: &HashSet<String>) {
        let revision = state.scratch.revision;
        let Some(listing) = state.scratch.listing() else {
            return;
        };
        let key = cache_key(state, listing, filter, toggled);
        if self.built_from == Some(revision) && self.built_key == key {
            return;
        }
        let query = filter.trim().to_lowercase();
        self.groups = build_groups(state, listing, &query);
        self.grouped_bytes = self.groups.iter().map(|g| u128::from(g.bytes)).sum();
        self.rows.clear();
        for (at, group) in self.groups.iter().enumerate() {
            let open = !query.is_empty() ^ toggled.contains(&group.key);
            self.rows.push(Row::Group { at, open });
            if open {
                self.rows.extend(group.entries.iter().map(|at| Row::Entry(*at)));
            }
        }
        self.built_from = Some(revision);
        self.built_key = key;
        #[cfg(test)]
        {
            self.builds += 1;
        }
    }
}

/// What a run is busy with, in words.
pub fn progress_text(listing: Option<&Listing>) -> Option<String> {
    match listing?.progress {
        Progress::Idle => None,
        Progress::Reading(at) => {
            let time = jiff::Timestamp::from_second(at).ok()?;
            let day = time.to_zoned_datetime(jiff::tz::TimeZone::system()).strftime("%b %-d");
            Some(format!("Reading history back to {day}"))
        }
        Progress::Measuring(left) => Some(format!("Measuring {}", plural(left, "folder"))),
    }
}

/// Draws the tab once without showing it, when it has new entries and is about to be opened. Its
/// texts and icons take several times as long the first time.
pub fn prepare_scratch(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    page: &mut ScratchPage,
    filter: &str,
    toggled: &HashSet<String>,
) {
    if !page.is_fresh(state, filter, toggled) && state.scratch.listing().is_some() {
        let mut unseen = ui.new_child(egui::UiBuilder::new().id_salt("scratch").invisible());
        show_scratch(&mut unseen, state, p, page, filter, toggled);
    }
}

pub fn show_scratch(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    page: &mut ScratchPage,
    filter: &str,
    toggled: &HashSet<String>,
) -> Option<Action> {
    page.ensure_fresh(state, filter, toggled);
    let Some(listing) = state.scratch.listing() else {
        ui.add_space((ui.available_height() * 0.36 - 20.0).clamp(24.0, 160.0));
        ui.vertical_centered(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
            paint_spinner(ui.painter(), rect.center(), 8.0, p.foreground_muted, state.anim_time());
            if crate::motion::effect(crate::motion::Effect::StatusMotion) {
                keep_animated();
            }
            ui.add_space(8.0);
            ui.label(muted(p, "Scanning scratch files…"));
        });
        return None;
    };
    if let Some(problem) = listing.problem {
        notice(ui, p, Icon::TriangleAlert, Tone::Warning, problem);
        ui.add_space(6.0);
    }
    if page.rows.is_empty() {
        let (title, detail) = if filter.trim().is_empty() {
            let detail = if cfg!(windows) {
                "What agents leave in temp, cache, and scratch folders shows up here."
            } else {
                "What agents leave in /tmp, /var/tmp, ~/.cache, and scratch folders shows up here."
            };
            ("No scratch files", detail)
        } else {
            ("No matching files", "Try a file, workspace, or command.")
        };
        empty_state(ui, p, Icon::Folder, title, detail, None);
        return None;
    }
    let mut action = None;
    list_card(ui, p, |ui| {
        let height = ui_row(ROW_HEIGHT);
        let count = page.rows.len();
        let size = Vec2::new(ui.available_width(), height * count as f32);
        let (all, slot) = ui.allocate_exact_size(size, Sense::hover());
        // There can be thousands of rows, so only those in view are touched.
        let view = ui.clip_rect();
        if view.bottom() < all.top() || view.top() > all.bottom() {
            return;
        }
        let row_at = |y: f32| ((y - all.top()) / height).max(0.0) as usize;
        let classic = p.win2k || p.macos9 || p.nextstep;
        let end_radius = if classic { 0 } else if p.winxp { 3 } else { 7 };
        for at in row_at(view.top())..count.min(row_at(view.bottom()) + 1) {
            let top = all.top() + height * at as f32;
            let rect = Rect::from_min_size(Pos2::new(all.left(), top), Vec2::new(all.width(), height));
            let corners = (
                if at == 0 { end_radius } else { 0 },
                if at + 1 == count { end_radius } else { 0 },
            );
            let picked = match page.rows[at] {
                Row::Group { at, open } => {
                    show_group(
                        ui, state, p, rect, corners, &page.groups[at], page.grouped_bytes, open,
                        slot.id, at > 0,
                    )
                }
                Row::Entry(at) => {
                    let entry = &listing.entries[at];
                    show_entry(ui, state, p, rect, corners, entry, listing, slot.id)
                }
            };
            action = picked.or(action.take());
        }
    });
    action
}

pub const fn rounded((top, bottom): (u8, u8)) -> CornerRadius {
    CornerRadius { nw: top, ne: top, sw: bottom, se: bottom }
}

#[expect(clippy::too_many_arguments, reason = "one call site")]
fn show_group(
    ui: &Ui,
    state: &AppState,
    p: &Palette,
    rect: Rect,
    corners: (u8, u8),
    group: &Group,
    grouped_bytes: u128,
    open: bool,
    list: egui::Id,
    draw_top_rule: bool,
) -> Option<Action> {
    let id = list.with(&group.key);
    let resp = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    crate::render_cache::record_widget(&resp);
    let open_id = id.with("open");
    let open_focused = ui.memory(|m| m.has_focus(open_id));
    let hovered = resp.has_focus() || open_focused || pointer_in(ui, rect);
    let cy = rect.center().y;
    let mut action = resp.clicked().then(|| Action::Toggle(group.key.clone()));
    if draw_top_rule {
        ui.painter().hline(rect.x_range(), rect.top(), Stroke::new(1.0, p.border));
    }
    flow::opens(&resp);
    paint_hover(ui, p, id, rect, rounded(corners), hovered);
    paint_focus_ring(ui, p, rect, &resp);
    let mut open_hovered = false;
    if hovered {
        if let Some(workspace) = &group.workspace {
            let center = Pos2::new(rect.right() - ACTION_W * 0.5, cy);
            let open_resp = IconButton::new(Icon::ArrowRight, "Open workspace")
                .small()
                .show_at(ui, p, center, open_id);
            open_hovered = open_resp.hovered();
            if open_resp.clicked() {
                action = Some(Action::OpenWorkspace(workspace.clone()));
            }
        }
    }
    let tint = if hovered { p.foreground } else { p.foreground_muted };
    let left = rect.left() + FIRST_CHEVRON_X;
    paint_disclosure(ui, p, Pos2::new(left, cy), open, tint);
    let icon_at = Pos2::new(left + 22.0, cy);
    if group.cwd.is_empty() {
        paint_icon(ui, Icon::Folder, icon_at, 16.0, p.foreground_muted);
    } else {
        let label = folder_name(&group.cwd);
        let fallback = (identity_color(&label), identity_initial(&label));
        let image = state.project_icon_for_cwd(&group.cwd);
        paint_project_icon(ui, icon_at, 16.0, image, fallback);
    }
    let font = ui_font(Weight::Medium, 12.0);
    let name_left = left + 38.0;
    let mut right = rect.right() - ACTION_W;
    if right - name_left >= ui_row(88.0) {
        let size = Pos2::new(right, cy);
        paint_cached_text(
            ui.painter(),
            size,
            Align2::RIGHT_CENTER,
            format_memory(group.bytes),
            font,
            p.foreground,
        );
        right -= ui_row(SIZE_W);
    }
    if rect.width() >= ui_row(480.0) {
        let count = match group.entries.len() {
            1 => "1 entry".to_owned(),
            count => format!("{count} entries"),
        };
        let font = ui_font(Weight::Regular, 12.0);
        let color = p.foreground_muted;
        paint_cached_text(
            ui.painter(),
            Pos2::new(right, cy),
            Align2::RIGHT_CENTER,
            count,
            font,
            color,
        );
        right -= ui_row(COUNT_W);
    }
    let mut meter_hovered = false;
    if rect.width() >= ui_row(660.0) && grouped_bytes > 0 {
        let share = group.bytes as f32 / grouped_bytes as f32;
        let label = if share > 0.0 && share < 0.01 {
            "<1%".to_owned()
        } else {
            format!("{:.0}%", share * 100.0)
        };
        paint_cached_text(
            ui.painter(),
            Pos2::new(right, cy),
            Align2::RIGHT_CENTER,
            label,
            ui_font(Weight::Medium, 12.0),
            p.foreground_muted,
        );
        let width = ui_row(88.0);
        let start = Pos2::new(right - ui_row(44.0) - width, cy - 2.5);
        let track = Rect::from_min_size(start, Vec2::new(width, 5.0));
        paint_meter(ui, p, track, share, p.meter());
        if !open_hovered
            && ui.rect_contains_pointer(Rect::from_min_max(
                Pos2::new(start.x, rect.top()),
                Pos2::new(right, rect.bottom()),
            ))
        {
            meter_hovered = true;
            tooltip(resp.clone(), p, "Share of measured bytes across matching groups", None);
        }
        right = start.x - ui_row(16.0);
    }
    let names = (group.title.as_str(), group.detail.as_str());
    let name_right = right.max(name_left);
    paint_name(ui, p, name_left, cy, name_right, names, Weight::Medium);
    if !open_hovered && !meter_hovered && hovered {
        let title_w = crate::ui::widgets::cached_no_wrap_galley(
            ui.painter(),
            &group.title,
            ui_font(Weight::Medium, 13.0),
            Color32::PLACEHOLDER,
        )
        .size()
        .x;
        let detail_w = if group.detail.is_empty() {
            0.0
        } else {
            8.0 + crate::ui::widgets::cached_no_wrap_galley(
                ui.painter(),
                &group.detail,
                ui_font(Weight::Regular, 12.0),
                Color32::PLACEHOLDER,
            )
            .size()
            .x
        };
        if title_w + detail_w > (name_right - name_left) {
            let tip = if group.detail.is_empty() {
                group.title.clone()
            } else {
                format!("{} · {}", group.title, group.detail)
            };
            tooltip(resp.clone(), p, &tip, None);
        }
    }
    resp.widget_info(|| {
        let role = egui::Role::DisclosureTriangle;
        egui::WidgetInfo::selected(role, ui.is_enabled(), open, &group.title)
    });
    action
}

pub fn time_ago(secs: i64, now: i64) -> String {
    match relative_time(secs, now).as_str() {
        "now" => "just now".to_owned(),
        time => format!("{time} ago"),
    }
}

/// Who named an entry when, and with what. The flag marks a line of code.
pub(super) fn describe(listing: &Listing, entry: &Entry, now: i64) -> Vec<(String, bool)> {
    let made = format!("Made {}", time_ago(entry.born, now));
    let mut lines = vec![(home_relative(Path::new(&entry.path)), false), (made, false)];
    let title = |id: &String| {
        let title = listing.agents.get(id).map_or("", |agent| agent.title.trim());
        if title.is_empty() { "an untitled agent".to_owned() } else { title.to_owned() }
    };
    let Some(Link { agent, subagent, at, action, others, .. }) = &entry.link else {
        let unread = matches!(listing.progress, Progress::Reading(at) if at > entry.born);
        if unread {
            lines.push(("The history from then is not read yet".to_owned(), false));
        } else if listing.problem.is_none() {
            lines.push(("No agent’s commands name it".to_owned(), false));
        }
        return lines;
    };
    let who = match subagent {
        Some(sub) if !sub.is_empty() => format!("{} (subagent {sub})", title(agent)),
        _ => title(agent),
    };
    lines.push((format!("Named {} by {who}:", time_ago(*at, now)), false));
    lines.push((action.clone(), true));
    if !others.is_empty() {
        let mut names: Vec<_> = others.iter().take(OTHERS_SHOWN).map(title).collect();
        if others.len() > OTHERS_SHOWN {
            names.push(format!("{} more", others.len() - OTHERS_SHOWN));
        }
        lines.push((format!("Also named by {}", names.join(", ")), false));
    }
    lines
}

#[expect(clippy::too_many_arguments, reason = "one call site")]
fn show_entry(
    ui: &Ui,
    state: &AppState,
    p: &Palette,
    rect: Rect,
    corners: (u8, u8),
    entry: &Entry,
    listing: &Listing,
    list: egui::Id,
) -> Option<Action> {
    let id = list.with(&entry.path);
    let agent = entry.link.as_ref().map(|link| &link.agent);
    let agent = agent.filter(|id| state.agents.contains_key(*id));
    let sense = if agent.is_some() { Sense::click() } else { Sense::hover() };
    let resp = ui.interact(rect, id, sense);
    if agent.is_some() {
        crate::render_cache::record_widget(&resp);
    }
    let resp = if agent.is_some() {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    };
    let cy = rect.center().y;
    let copy_id = id.with("copy");
    let copy_focused = ui.memory(|m| m.has_focus(copy_id));
    let hovered = resp.has_focus() || copy_focused || pointer_in(ui, rect);
    paint_hover(ui, p, id, rect, rounded(corners), hovered);
    if agent.is_some() {
        paint_focus_ring(ui, p, rect, &resp);
    }
    let mut copy_hovered = false;
    let mut copy_clicked = false;
    if hovered {
        let center = Pos2::new(rect.right() - ACTION_W * 0.5, cy);
        let copy = copy_icon(ui, id, "Copy path").small();
        let copy_resp = copy.show_at(ui, p, center, copy_id);
        copy_hovered = copy_resp.hovered();
        if copy_resp.clicked() {
            copy_clicked = true;
            write_clipboard_text(ui.ctx(), &entry.on_disk());
            mark_copied(ui, id);
        }
    }
    let action = (!copy_clicked)
        .then(|| agent.filter(|_| resp.clicked()).map(|id| Action::Open(id.clone())))
        .flatten();
    let now = if state.frame_now_secs > 0 {
        state.frame_now_secs
    } else {
        jiff::Timestamp::now().as_second()
    };
    let font = ui_font(Weight::Regular, 12.0);
    let left = rect.left() + FIRST_CHEVRON_X + 38.0;
    let mut right = rect.right() - ACTION_W;
    let figure = |right: f32, text: String, color: Color32| {
        let at = Pos2::new(right, cy);
        paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, text, font.clone(), color);
    };
    if right - left >= ui_row(88.0) {
        figure(right, entry.bytes.map_or_else(String::new, format_memory), p.foreground_muted);
        right -= ui_row(SIZE_W);
    }
    if rect.width() >= ui_row(480.0) {
        figure(right, relative_time(entry.born, now), p.foreground_extra_muted);
        right -= ui_row(AGE_W);
    }
    // Inline subagent badge when a subagent scope produced this entry's link.
    if let Some(sub) = entry.link.as_ref().and_then(|l| l.subagent.as_deref()).filter(|s| !s.is_empty())
        && rect.width() >= ui_row(520.0)
    {
        let pill_text = format!("sub · {sub}");
        let tone = Tone::Info;
        let fill = tone.badge_fill(p);
        let color = p.status_text(tone.color(p), p.surface1.blend(fill));
        let galley = truncated_galley(
            ui.painter(),
            &pill_text,
            ui_font(Weight::Medium, 10.5),
            Color32::PLACEHOLDER,
            ui_row(120.0),
        );
        let pw = (galley.size().x + 10.0).ceil();
        if right - left >= pw + ui_row(80.0) {
            let ph = (galley.size().y + 4.0).ceil().max(ui_row(17.0));
            let prect = Rect::from_min_size(
                Pos2::new(right - pw, (cy - ph * 0.5).round_to_pixels(ui.pixels_per_point())),
                Vec2::new(pw, ph),
            );
            let badge_radius = if p.win2k || p.macos9 || p.nextstep {
                CornerRadius::ZERO
            } else if p.winxp {
                CornerRadius::same(4)
            } else {
                CornerRadius::same(5)
            };
            if p.win2k || p.high_contrast {
                ui.painter().rect(
                    prect,
                    badge_radius,
                    fill,
                    Stroke::new(1.0, p.border),
                    StrokeKind::Inside,
                );
            } else {
                ui.painter().rect_filled(prect, badge_radius, fill);
            }
            let text_x = prect.center().x - galley.size().x * 0.5;
            let text_y = row_galley_top(ui.painter(), prect.center().y, &galley);
            ui.painter().galley(Pos2::new(text_x, text_y), galley, color);
            right -= pw + 8.0;
        }
    }
    let action_text = entry.link.as_ref().map_or("", |link| link.action.as_str());
    let guide = (rect.left() + FIRST_CHEVRON_X).floor();
    paint_vertical_rule(ui, guide, rect.y_range(), p.tree_guide);
    // A long name leaves room for what made it, unless the column is too narrow for both.
    let total_room = (right - left).max(0.0);
    let show_action = !action_text.is_empty() && total_room >= ui_row(220.0);
    let share = if show_action { NAME_SHARE } else { 1.0 };
    let font = ui_font(Weight::Regular, 13.0);
    let max = total_room * share;
    let (width, _) = paint_path(ui.painter(), left, cy, max, &entry.shown, font, p.foreground);
    let action_left = left + width + 8.0;
    let action_room = (right - action_left).max(0.0);
    if show_action && action_room >= ui_row(60.0) {
        paint_truncated_text(
            ui.painter(),
            action_left,
            cy,
            action_room,
            action_text,
            ui_mono(12.0),
            p.foreground_extra_muted,
        );
    }
    resp.widget_info(|| {
        let role = if agent.is_some() { egui::Role::Button } else { egui::Role::Label };
        egui::WidgetInfo::labeled(role, ui.is_enabled(), &entry.shown)
    });
    crate::render_cache::record_tooltip_rect(rect);
    if pointer_in(ui, rect) && !copy_hovered {
        lines_tooltip(resp, p, &describe(listing, entry, now));
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::protocol::WorkspaceDescriptor;
    use crate::scratch::{AgentName, WorkspaceName, linked, unlinked};
    use crate::theme::ThemeKind;

    fn state() -> AppState {
        let text = fastframe_text::detect();
        let url = "ws://127.0.0.1:1/ws".to_owned();
        let config = AppConfig::default();
        let mut state = AppState::new(url, None, ThemeKind::PaseoDark, text, None, config);
        for (id, folder) in [("w1", "/w/app"), ("w2", "/w/trees/fix")] {
            let workspace = WorkspaceDescriptor {
                id: id.into(),
                title: Some(format!("Work {id}")),
                workspace_directory: Some(folder.into()),
                project_root_path: Some("/w/app".into()),
                ..Default::default()
            };
            state.workspaces.insert(id.into(), workspace);
        }
        let agent = |workspace: Option<&str>| AgentName {
            title: "Task".into(),
            cwd: "/w/lib".into(),
            workspace: workspace.map(str::to_owned),
        };
        let name = |title: &str, cwd: &str, archived: bool| WorkspaceName {
            title: title.into(),
            cwd: cwd.into(),
            archived,
        };
        let listing = Listing {
            entries: vec![
                linked("/tmp/a", 10, "one", "make a"),
                linked("/tmp/b", 30, "one", "make b"),
                linked("/tmp/c", 20, "two", "make c"),
                linked("/tmp/d", 5, "three", "make d"),
                unlinked("/tmp/e", 900, None),
                unlinked("/w/trees/fix/.scratch/f", 1, Some("/w/trees/fix")),
                unlinked("/w/app/.scratch/g", 2, Some("/w/app")),
            ],
            agents: [("one", Some("w2")), ("two", Some("w9")), ("three", None)]
                .map(|(id, workspace)| (id.to_owned(), agent(workspace)))
                .into(),
            workspaces: [
                ("w2".to_owned(), name("Earlier title", "/w/trees/fix", false)),
                ("w9".to_owned(), name("Old work", "/w/old", true)),
            ]
            .into(),
            ..Listing::default()
        };
        state.scratch.set(listing, &[("/w/trees/fix", "w2")]);
        state
    }

    fn summary(state: &AppState, query: &str) -> Vec<(String, u64, Vec<usize>)> {
        let groups = build_groups(state, state.scratch.listing().expect("set"), query);
        groups.into_iter().map(|g| (g.title, g.bytes, g.entries)).collect()
    }

    #[test]
    fn entries_go_to_the_workspace_of_the_agent_or_of_the_folder() {
        let groups = summary(&state(), "");
        let expected = [
            ("Work w2", 41, vec![1, 0, 5]),
            ("Old work", 20, vec![2]),
            ("lib", 5, vec![3]),
            ("app", 2, vec![6]),
            ("Not linked", 900, vec![4]),
        ];
        assert_eq!(groups, expected.map(|(title, bytes, at)| (title.to_owned(), bytes, at)));
        let state = state();
        let groups = build_groups(&state, state.scratch.listing().expect("set"), "");
        assert_eq!(groups[0].workspace.as_deref(), Some("w2"));
        assert_eq!((&groups[1].workspace, groups[1].detail.as_str()), (&None, "archived, /w/old"));
    }

    #[test]
    fn a_workspace_that_is_gone_since_goes_by_its_folder() {
        let mut state = state();
        let listing = Listing {
            entries: vec![unlinked("/w/trees/fix/.scratch/f", 1, Some("/w/trees/fix"))],
            ..Listing::default()
        };
        state.scratch.set(listing, &[("/w/trees/fix", "w2")]);
        assert_eq!(summary(&state, ""), [("Work w2".to_owned(), 1, vec![0])]);
        state.workspaces.remove("w2");
        let groups = build_groups(&state, state.scratch.listing().expect("set"), "");
        assert_eq!((groups[0].cwd.as_str(), &groups[0].workspace), ("/w/trees/fix", &None));
    }

    #[test]
    fn a_filter_finds_files_by_command_and_opens_their_group() {
        let state = state();
        assert_eq!(summary(&state, "make b"), [("Work w2".to_owned(), 30, vec![1])]);
        let mut page = ScratchPage::default();
        page.ensure_fresh(&state, "", &HashSet::from(["scratch w9".to_owned()]));
        let open = |page: &ScratchPage| page.rows.iter().filter(|r| matches!(r, Row::Entry(_))).count();
        assert_eq!((page.rows.len(), open(&page)), (6, 1));
        assert_eq!(page.grouped_bytes, 968);
        page.invalidate();
        page.ensure_fresh(&state, "make", &HashSet::new());
        assert_eq!((page.rows.len(), open(&page)), (7, 4));
        page.invalidate();
        page.ensure_fresh(&state, "make b", &HashSet::new());
        assert_eq!(page.grouped_bytes, 30);
    }

    #[test]
    fn a_tab_that_is_about_to_be_opened_is_laid_out_but_not_painted() {
        let state = state();
        let p = state.palette;
        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        let mut page = ScratchPage::default();
        let mut taken = Vec2::ZERO;
        let mut painted = |page: &mut ScratchPage, show: bool| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let before = ui.cursor();
                if show {
                    show_scratch(ui, &state, &p, page, "", &HashSet::new());
                } else {
                    prepare_scratch(ui, &state, &p, page, "", &HashSet::new());
                }
                taken = ui.cursor().min - before.min;
            });
            output.textures_delta.clear();
            let is_text = |shape: &&egui::epaint::ClippedShape| matches!(shape.shape, egui::Shape::Text(_));
            (output.shapes.iter().filter(is_text).count(), taken)
        };
        assert_eq!(painted(&mut page, false), (0, Vec2::ZERO));
        assert_eq!(page.rows.len(), 5);
        assert!(painted(&mut page, true).0 >= 5);
    }

    #[test]
    fn a_description_says_who_made_an_entry_and_how() {
        let state = state();
        let listing = state.scratch.listing().expect("set");
        let lines = describe(listing, &listing.entries[0], 7200);
        let expected = ["/tmp/a", "Made 2h ago", "Named 2h ago by Task:", "make a"];
        assert_eq!(lines.iter().map(|(line, _)| line).collect::<Vec<_>>(), expected);
        assert!(lines[3].1 && !lines[2].1);
        let lines = describe(listing, &listing.entries[4], 7200);
        assert_eq!(lines[2].0, "No agent’s commands name it");
        assert_eq!(time_ago(7180, 7200), "just now");
    }

    #[test]
    fn scratch_page_cache_hits_and_keys_filter_and_toggled_inputs() {
        let state = state();
        let mut page = ScratchPage::default();
        let empty = HashSet::new();
        page.ensure_fresh(&state, "", &empty);
        assert_eq!(page.builds, 1);

        // Identical inputs hit the cache without rebuilding.
        page.ensure_fresh(&state, "", &empty);
        assert_eq!(page.builds, 1);

        // Changing the filter or toggled set invalidates automatically even without `invalidate()`.
        page.ensure_fresh(&state, "make b", &empty);
        assert_eq!(page.builds, 2);
        assert_eq!(page.grouped_bytes, 30);

        let toggled = HashSet::from(["scratch w2".to_owned()]);
        page.ensure_fresh(&state, "make b", &toggled);
        assert_eq!(page.builds, 3);
        page.ensure_fresh(&state, "make b", &toggled);
        assert_eq!(page.builds, 3);
    }

    #[test]
    fn folder_name_trims_trailing_slashes_and_handles_backslashes() {
        assert_eq!(folder_name("/w/app"), "app");
        assert_eq!(folder_name("/w/app/"), "app");
        assert_eq!(folder_name(r"C:\Users\me\repo\"), "repo");
        assert_eq!(folder_name("/"), "/");
    }

    #[test]
    fn scratch_page_cache_keys_workspace_title_changes() {
        let mut state = state();
        let mut page = ScratchPage::default();
        let empty = HashSet::new();
        page.ensure_fresh(&state, "", &empty);
        assert_eq!(page.builds, 1);

        state.workspaces.get_mut("w2").unwrap().title = Some("Renamed work".into());
        page.ensure_fresh(&state, "", &empty);
        assert_eq!(page.builds, 2);
        assert!(page.groups.iter().any(|g| g.title == "Renamed work"));
    }

    #[test]
    fn filter_matches_subagent_name_and_narrow_widths_render_cleanly() {
        let mut state = state();
        let mut entry = linked("/tmp/sub-artifact.log", 42, "one", "pytest");
        entry.link.as_mut().unwrap().subagent = Some("verifier".into());
        let listing = Listing {
            entries: vec![entry],
            agents: [("one".to_owned(), AgentName {
                title: "Main".into(),
                cwd: "/w/app".into(),
                workspace: Some("w1".into()),
            })]
            .into(),
            ..Listing::default()
        };
        state.scratch.set(listing, &[]);
        assert_eq!(summary(&state, "verifier"), [("Work w1".to_owned(), 42, vec![0])]);

        let ctx = egui::Context::default();
        ctx.set_fonts(fastframe_fonts::FontSetup::default().definitions());
        let p = state.palette;
        let mut page = ScratchPage::default();
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(220.0, 400.0))),
                ..Default::default()
            },
            |ui| {
                ui.set_width(200.0);
                let _ = show_scratch(ui, &state, &p, &mut page, "verifier", &HashSet::new());
            },
        )
        .drop_without_applying_deltas();
    }
}
