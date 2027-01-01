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
    IconButton, Tone, copy_icon, empty_state, lines_tooltip, mark_copied, muted, paint_cached_text,
    paint_disclosure, paint_hover, paint_icon, paint_meter, paint_project_icon, paint_spinner, paint_truncated_text,
    paint_vertical_rule, truncated_galley, tooltip,
};
use egui::emath::GuiRounding as _;
use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Ui, Vec2};
use fastframe_fonts::Weight;
use std::cmp::Reverse;
use std::collections::HashSet;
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
}

pub fn folder_name(folder: &str) -> String {
    folder.rsplit('/').next().unwrap_or(folder).to_owned()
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
                    || link.is_some_and(|link| matches(&link.action))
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

    fn ensure_fresh(&mut self, state: &AppState, filter: &str, toggled: &HashSet<String>) {
        let revision = state.scratch.revision;
        let Some(listing) = state.scratch.listing().filter(|_| self.built_from != Some(revision))
        else {
            return;
        };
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
    if page.built_from != Some(state.scratch.revision) && state.scratch.listing().is_some() {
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
        ui.add_space(80.0);
        let size = Vec2::new(ui.available_width(), 20.0);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        paint_spinner(ui.painter(), rect.center(), 8.0, p.foreground_muted, state.anim_time());
        ui.ctx().request_repaint();
        return None;
    };
    if let Some(problem) = listing.problem {
        ui.label(muted(p, problem));
        ui.add_space(6.0);
    }
    if page.rows.is_empty() {
        let (title, detail) = if filter.trim().is_empty() {
            ("No scratch files", "What agents leave in /tmp, /var/tmp, ~/.cache and scratch folders shows up here.")
        } else {
            ("No matching files", "Try a file, a workspace or a command.")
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
        let row_at = |y: f32| ((y - all.top()) / height).max(0.0) as usize;
        for at in row_at(view.top())..count.min(row_at(view.bottom()) + 1) {
            let top = all.top() + height * at as f32;
            let rect = Rect::from_min_size(Pos2::new(all.left(), top), Vec2::new(all.width(), height));
            let corners = (if at == 0 { 7 } else { 0 }, if at + 1 == count { 7 } else { 0 });
            let picked = match page.rows[at] {
                Row::Group { at, open } => {
                    show_group(
                        ui, state, p, rect, corners, &page.groups[at], page.grouped_bytes, open,
                        slot.id,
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
) -> Option<Action> {
    let id = list.with(&group.key);
    let resp = ui.interact(rect, id, Sense::click());
    let hovered = resp.has_focus() || ui.rect_contains_pointer(rect);
    let cy = rect.center().y;
    let mut action = resp.clicked().then(|| Action::Toggle(group.key.clone()));
    if corners.0 == 0 {
        ui.painter().hline(rect.x_range(), rect.top(), egui::Stroke::new(1.0, p.border));
    }
    flow::opens(&resp);
    paint_hover(ui, p, id, rect, rounded(corners), hovered);
    if hovered {
        if let Some(workspace) = &group.workspace {
            let center = Pos2::new(rect.right() - ACTION_W * 0.5, cy);
            let button = IconButton::new(Icon::ArrowRight, "Open workspace").small();
            if button.show_at(ui, p, center, id.with("open")).clicked() {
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
    let mut right = rect.right() - ACTION_W;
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
        if ui.rect_contains_pointer(Rect::from_min_max(
            Pos2::new(start.x, rect.top()),
            Pos2::new(right, rect.bottom()),
        )) {
            tooltip(resp.clone(), p, "Share of measured bytes across matching groups", None);
        }
        right = start.x - ui_row(16.0);
    }
    let names = (group.title.as_str(), group.detail.as_str());
    paint_name(ui, p, left + 38.0, cy, right, names, Weight::Medium);
    resp.widget_info(|| {
        let role = egui::Role::DisclosureTriangle;
        egui::WidgetInfo::labeled(role, ui.is_enabled(), &group.title)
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
    let cy = rect.center().y;
    let action = agent.filter(|_| resp.clicked()).map(|id| Action::Open(id.clone()));
    let hovered = resp.has_focus() || ui.rect_contains_pointer(rect);
    paint_hover(ui, p, id, rect, rounded(corners), hovered);
    if hovered {
        let center = Pos2::new(rect.right() - ACTION_W * 0.5, cy);
        let copy = copy_icon(ui, id, "Copy path").small();
        if copy.show_at(ui, p, center, id.with("copy")).clicked() {
            write_clipboard_text(ui.ctx(), &entry.on_disk());
            mark_copied(ui, id);
        }
    }
    let now = jiff::Timestamp::now().as_second();
    let font = ui_font(Weight::Regular, 12.0);
    let mut right = rect.right() - ACTION_W;
    let figure = |right: f32, text: String, color: Color32| {
        let at = Pos2::new(right, cy);
        paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, text, font.clone(), color);
    };
    figure(right, entry.bytes.map_or_else(String::new, format_memory), p.foreground_muted);
    right -= ui_row(SIZE_W);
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
            color,
            120.0,
        );
        let pw = (galley.size().x + 10.0).ceil();
        let prect = Rect::from_min_size(
            Pos2::new(right - pw, (cy - 8.5).round_to_pixels(ui.pixels_per_point())),
            Vec2::new(pw, 17.0),
        );
        ui.painter()
            .rect_filled(prect, CornerRadius::same(4), fill);
        ui.painter()
            .galley(prect.center() - galley.size() * 0.5, galley, color);
        right -= pw + 8.0;
    }
    let action_text = entry.link.as_ref().map_or("", |link| link.action.as_str());
    let guide = (rect.left() + FIRST_CHEVRON_X).floor();
    paint_vertical_rule(ui, guide, rect.y_range(), p.tree_guide);
    let left = rect.left() + FIRST_CHEVRON_X + 38.0;
    // A long name leaves room for what made it.
    let share = if action_text.is_empty() { 1.0 } else { NAME_SHARE };
    let font = ui_font(Weight::Regular, 13.0);
    let max = (right - left) * share;
    let width = paint_truncated_text(ui.painter(), left, cy, max, &entry.shown, font, p.foreground);
    let left = left + width + 8.0;
    let color = p.foreground_extra_muted;
    paint_truncated_text(ui.painter(), left, cy, right - left, action_text, ui_mono(12.0), color);
    resp.widget_info(|| {
        let role = if agent.is_some() { egui::Role::Button } else { egui::Role::Label };
        egui::WidgetInfo::labeled(role, ui.is_enabled(), &entry.shown)
    });
    if ui.rect_contains_pointer(rect) {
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
        let mut state = AppState::new(url, None, ThemeKind::HexuDark, text, None, config);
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
}
