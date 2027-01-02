//! The Usage view of the Skills page: which skills agents read, and how much text each one has.

use super::file_buttons;
use crate::display::{home_relative, plural, provider_label_cow};
use crate::icons::Icon;
use crate::skills::{Library, RecentRead, SkillStats, UsageOrder, UsagePeriod, UsageStats};
use crate::state::AgentEntry;
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::timeline_tasks::format_tokens;
use crate::ui::plugins::list_card;
use crate::ui::scratch::time_ago;
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, MenuRow, SelectStyle, TextButton, empty_state, hairline, lines_tooltip, menu_row, muted, paint_cached_text,
    paint_hover, paint_icon, paint_meter, paint_selection, paint_truncated_text, search_field, segmented_control, select,
    selected_fill,
    tooltip,
};
use egui::{Align, Align2, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Ui, Vec2};
use fastframe_fonts::Weight;
use std::collections::{BTreeMap, HashMap};

const ROW_HEIGHT: f32 = 48.0;
const BAR: Vec2 = Vec2::new(72.0, 4.0);
const RANGES: [(UsagePeriod, &str); 4] = [
    (UsagePeriod::All, "All time"),
    (UsagePeriod::Days7, "Last 7 days"),
    (UsagePeriod::Days30, "Last 30 days"),
    (UsagePeriod::Days90, "Last 90 days"),
];

/// Which skills the list has, and in which order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum View {
    MostRead,
    Recent,
    Largest,
    Unused,
    Dormant,
}

impl View {
    const ALL: [(Self, &'static str); 5] = [
        (Self::MostRead, "Most read"),
        (Self::Recent, "Recent"),
        (Self::Largest, "Largest"),
        (Self::Unused, "Unused"),
        (Self::Dormant, "Dormant"),
    ];

    fn of(library: &Library) -> Self {
        match library.usage_order {
            _ if library.usage_period == UsagePeriod::Dormant => Self::Dormant,
            UsageOrder::MostRead => Self::MostRead,
            UsageOrder::Recent => Self::Recent,
            UsageOrder::Largest => Self::Largest,
            UsageOrder::Unused => Self::Unused,
        }
    }

    fn apply(self, library: &mut Library, now: i64) {
        let (order, period) = match self {
            Self::Dormant => (UsageOrder::Recent, UsagePeriod::Dormant),
            Self::Unused => (UsageOrder::Unused, UsagePeriod::All),
            Self::MostRead => (UsageOrder::MostRead, library.usage_period),
            Self::Recent => (UsageOrder::Recent, library.usage_period),
            Self::Largest => (UsageOrder::Largest, library.usage_period),
        };
        let was_dormant = library.usage_period == UsagePeriod::Dormant;
        let period = if was_dormant && self != Self::Dormant { UsagePeriod::All } else { period };
        library.set_usage_order(order);
        library.set_usage_period(period, now);
    }

    /// Whether the reads of a range of days can be told apart.
    const fn has_range(self) -> bool {
        !matches!(self, Self::Unused | Self::Dormant)
    }
}

/// Returns the agent whose session to open.
pub(super) fn show(
    ui: &mut Ui,
    p: &Palette,
    library: &mut Library,
    now: i64,
    agents: &HashMap<String, AgentEntry>,
    error: &mut Option<String>,
) -> Option<String> {
    let total = library.inventory.unique_name_count;
    if total == 0 {
        let (title, detail) = if library.busy() {
            ("Loading skills", "The list will refresh when the scan finishes.")
        } else {
            ("No installed skills found", "Rescan after adding skills to an agent folder.")
        };
        empty_state(ui, p, Icon::ChartColumn, title, detail, None);
        return None;
    }
    show_controls(ui, p, library, now);
    let view = View::of(library);
    if library.usage_period != UsagePeriod::All {
        crate::pane::changes_in(86_400 - now.rem_euclid(86_400));
    }
    let period = library.usage_period;
    let is_searching = !library.query.trim().is_empty();
    let stats = library.stats();
    ui.add_space(8.0);
    show_summary(ui, p, view, period, stats, total);
    ui.add_space(8.0);
    if stats.rows.is_empty() {
        let (title, detail) = match view {
            _ if is_searching => ("No matching skills", "Try a different name, source, or path."),
            View::Unused => ("Every skill was read", "Skills that no agent reads appear here."),
            View::Dormant => ("No dormant skills", "Skills without a read in 30 days appear here."),
            _ => ("No reads in these days", "Choose a longer time to see earlier reads."),
        };
        let clear = is_searching
            .then(|| TextButton::new(ButtonKind::Secondary, "Clear search"));
        if empty_state(ui, p, Icon::ChartColumn, title, detail, clear) {
            library.query.clear();
            ui.ctx().request_repaint();
        }
        return None;
    }
    show_browser(ui, p, view, stats, now, agents, error)
}

fn show_controls(ui: &mut Ui, p: &Palette, library: &mut Library, now: i64) {
    let view = View::of(library);
    let mut next = None;
    let mut range = None;
    let controls = |ui: &mut Ui, library: &Library| {
        let next = segmented_control(ui, p, &View::ALL, view);
        let range = view.has_range().then(|| show_ranges(ui, p, library.usage_period)).flatten();
        (next, range)
    };
    let search = |ui: &mut Ui, query: &mut String| {
        search_field(ui, p, "skills_usage_search", query, "Search skills, sources, paths", ui.available_width());
    };
    let width = ui.available_width();
    let row = Vec2::new(width, ui_row(CONTROL_HEIGHT));
    if width >= ui_row(680.0) {
        ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            (next, range) = controls(ui, library);
            search(ui, &mut library.query);
        });
    } else {
        search(ui, &mut library.query);
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(8.0);
            (next, range) = controls(ui, library);
        });
    }
    next.unwrap_or(view).apply(library, now);
    if let Some(range) = range {
        library.set_usage_period(range, now);
    }
}

fn show_ranges(ui: &mut Ui, p: &Palette, current: UsagePeriod) -> Option<UsagePeriod> {
    let text = RANGES.iter().find(|(range, _)| *range == current).map_or("All time", |(_, label)| label);
    let style = SelectStyle {
        tooltip: "Count the reads of these days",
        width: Some(ui_row(120.0)),
        menu_width: 160.0,
        ..Default::default()
    };
    let mut chosen = None;
    select(ui, p, "skills_usage_range", text, style, |ui| {
        for (range, label) in RANGES {
            let row = MenuRow { label, selected: range == current, ..Default::default() };
            if menu_row(ui, p, row).clicked() {
                chosen = Some(range);
                ui.close();
            }
        }
    });
    chosen
}

fn show_summary(ui: &mut Ui, p: &Palette, view: View, period: UsagePeriod, stats: &UsageStats, total: usize) {
    let skills = plural(total, "skill");
    let tokens = |count: u64| format!("~{} instruction tokens", format_tokens(count));
    let text = match (view, period) {
        (View::Unused, _) => {
            let unused = total.saturating_sub(stats.used);
            format!("{unused} of {skills} never read · {}", tokens(stats.unused_instruction_tokens))
        }
        (View::Dormant, _) => format!("{} of {skills} read before, but not in the last 30 days", stats.dormant),
        (_, UsagePeriod::All) => {
            let reads = plural(stats.reads, "read");
            format!("{} of {skills} used · {reads} · {}", stats.used, tokens(stats.instruction_tokens))
        }
        _ => format!("{} of {skills} used in these days · {}", stats.used_in_period, plural(stats.reads, "read")),
    };
    let mut about = vec![
        "Counts the reads of SKILL.md in the conversations this computer has seen.".to_owned(),
        "Tokens are estimated from the size of SKILL.md, with four bytes per token.".to_owned(),
    ];
    if let Some((first, last)) = stats.first_detailed_read.zip(stats.last_detailed_read) {
        about.push(format!("The reads are from {} to {}.", day(first), day(last)));
    }
    if stats.sized_skills < total {
        about.push(format!("The size is known for {} of {skills}.", stats.sized_skills));
    }
    let about: Vec<_> = about.into_iter().map(|line| (line, false)).collect();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 2.0);
        ui.label(muted(p, text));
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(ui_row(18.0)), Sense::hover());
        let color = if response.hovered() { p.foreground } else { p.foreground_muted };
        paint_icon(ui, Icon::Info, rect.center(), 14.0, color);
        let name = about.iter().map(|(line, _)| line.as_str()).collect::<Vec<_>>().join(" ");
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &name));
        lines_tooltip(response, p, &about);
    });
}

/// The local day, such as "Dec 24, 2026".
pub(super) fn day(at: i64) -> String {
    let Ok(at) = jiff::Timestamp::from_second(at) else { return String::new() };
    at.to_zoned_datetime(jiff::tz::TimeZone::system()).strftime("%b %-d, %Y").to_string()
}

fn show_browser(
    ui: &mut Ui,
    p: &Palette,
    view: View,
    stats: &UsageStats,
    now: i64,
    agents: &HashMap<String, AgentEntry>,
    error: &mut Option<String>,
) -> Option<String> {
    let selection_id = ui.scope_id().with("skill_usage_selection");
    let previous = ui.ctx().data(|data| data.get_temp::<String>(selection_id));
    let selected = previous.and_then(|name| stats.skill(&name)).unwrap_or(&stats.rows[0]);
    let list = |ui: &mut Ui, height: f32, fills: bool| {
        let top = if matches!(view, View::Recent | View::Dormant) {
            Top { reads: 1, tokens: 1 }
        } else {
            Top::of(&stats.rows)
        };
        let row_height = ui_row(ROW_HEIGHT);
        list_card(ui, p, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("skills_usage", view))
                .max_height(height)
                .content_margin(egui::Margin::same(4))
                .auto_shrink([false, !fills])
                .show_rows(ui, row_height, stats.rows.len(), |ui, rows| {
                    for row in &stats.rows[rows] {
                        if usage_row(ui, p, row, view, &top, std::ptr::eq(row, selected), now) {
                            ui.ctx().request_repaint();
                            ui.ctx().data_mut(|data| data.insert_temp(selection_id, row.name.clone()));
                        }
                    }
                });
        });
    };
    // Less the borders of the cards and the space that ends a page, so that only the list scrolls.
    let viewport = (ui.clip_rect().bottom() - ui.cursor().top() - 44.0).max(ui_row(250.0));
    if ui.available_width() < ui_row(680.0) {
        list(ui, ui_row(ROW_HEIGHT * 5.5), false);
        ui.add_space(12.0);
        let mut open = None;
        list_card(ui, p, |ui| open = show_details(ui, p, selected, now, agents, error));
        return open;
    }
    let spacing = 12.0;
    let width = ui.available_width() - spacing;
    let left_width = (width * 0.54).floor();
    let column = |ui: &mut Ui, width: f32, content: &mut dyn FnMut(&mut Ui)| {
        ui.allocate_ui_with_layout(Vec2::new(width, viewport), Layout::top_down(Align::Min), |ui| {
            ui.set_width(width);
            content(ui);
        });
    };
    let mut open = None;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = spacing;
        column(ui, left_width, &mut |ui| list(ui, viewport, true));
        column(ui, width - left_width, &mut |ui| {
            list_card(ui, p, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(("skills_usage_details", &selected.name))
                    .max_height(viewport)
                    .show(ui, |ui| open = show_details(ui, p, selected, now, agents, error));
            });
        });
    });
    open
}

/// The largest values of the list, which fill their bars.
struct Top {
    reads: usize,
    tokens: u64,
}

impl Top {
    fn of(rows: &[SkillStats]) -> Self {
        Self {
            reads: rows.iter().map(|row| row.reads).max().unwrap_or(0).max(1),
            tokens: rows.iter().filter_map(|row| row.instruction_tokens).max().unwrap_or(0).max(1),
        }
    }
}

fn size_text(skill: &SkillStats) -> String {
    skill.instruction_tokens.map_or_else(|| "Unknown size".to_owned(), |count| format!("~{} tokens", format_tokens(count)))
}

/// What the row says at its right edge, with the filled part of the bar below it.
fn figure(skill: &SkillStats, view: View, top: &Top, now: i64) -> (String, Option<f32>) {
    match view {
        View::MostRead => (plural(skill.reads, "read"), Some(skill.reads as f32 / top.reads as f32)),
        View::Largest | View::Unused => {
            let share = skill.instruction_tokens.map(|count| count as f32 / top.tokens as f32);
            (size_text(skill), share)
        }
        View::Recent | View::Dormant => (last_read(skill, now).unwrap_or_else(|| "Never".to_owned()), None),
    }
}

fn last_read(skill: &SkillStats, now: i64) -> Option<String> {
    skill.last_read.map(|at| time_ago(at.as_second(), now))
}

/// What the row says below the name, without what its figure says already.
fn note(skill: &SkillStats, view: View, now: i64) -> String {
    if view == View::Unused {
        let folder = skill.file.parent().and_then(std::path::Path::parent);
        return folder.map(home_relative).unwrap_or_default();
    }
    if skill.reads == 0 && skill.last_read.is_none() {
        return if view == View::Largest { "Never read".to_owned() } else { size_text(skill) };
    }
    let sessions = skill.session_count();
    let parts = [
        (view != View::MostRead).then(|| plural(skill.reads, "read")),
        (sessions > 0).then(|| plural(sessions, "session")),
        (view != View::Largest).then(|| size_text(skill)),
        (!matches!(view, View::Recent | View::Dormant)).then(|| last_read(skill, now)).flatten(),
    ];
    parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

fn usage_row(ui: &mut Ui, p: &Palette, skill: &SkillStats, view: View, top: &Top, selected: bool, now: i64) -> bool {
    let size = Vec2::new(ui.available_width(), ui_row(ROW_HEIGHT));
    let (rect, response) = ui.push_id(&skill.name, |ui| ui.allocate_exact_size(size, Sense::click())).inner;
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    crate::render_cache::record_widget(&response);
    let (figure, share) = figure(skill, view, top, now);
    response.widget_info(|| {
        let name = format!("{}, {figure}", skill.name);
        egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), selected, name)
    });
    let radius_px = if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        4
    } else {
        6
    };
    if selected {
        paint_selection(ui.painter(), p, rect, radius_px, selected_fill(p));
    } else {
        let hot = response.hovered() || response.has_focus();
        paint_hover(ui, p, response.id, rect, CornerRadius::same(radius_px), hot);
    }
    crate::ui::widgets::paint_focus_ring(ui, p, rect, &response);
    let p = &p.in_row(selected);
    let (left, right) = (rect.left() + 10.0, rect.right() - 10.0);
    let offset = ui_row(9.0);
    let (upper, lower) = (rect.center().y - offset, rect.center().y + offset);
    let font = ui_font(Weight::Medium, 12.0);
    let at = Pos2::new(right, if share.is_some() { upper } else { rect.center().y });
    let taken = paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, figure, font, p.foreground).width();
    if let Some(share) = share {
        let at = Pos2::new(right - BAR.x, (lower - BAR.y * 0.5).round());
        paint_meter(ui, p, Rect::from_min_size(at, BAR), share, p.meter());
    }
    let width = (right - left - taken.max(if share.is_some() { BAR.x } else { 0.0 }) - 12.0).max(0.0);
    let font = ui_font(Weight::Medium, 13.0);
    paint_truncated_text(ui.painter(), left, upper, width, &skill.name, font, p.foreground);
    let font = ui_font(Weight::Regular, 12.0);
    paint_truncated_text(ui.painter(), left, lower, width, &note(skill, view, now), font, p.foreground_muted);
    tooltip(response, p, &skill.name, None).clicked()
}

fn show_details(
    ui: &mut Ui,
    p: &Palette,
    skill: &SkillStats,
    now: i64,
    agents: &HashMap<String, AgentEntry>,
    error: &mut Option<String>,
) -> Option<String> {
    let mut open = None;
    egui::Frame::new().inner_margin(egui::Margin::same(16)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 7.0;
        ui.add(
            egui::Label::new(
                RichText::new(&skill.name)
                    .font(ui_font(Weight::SemiBold, 16.0))
                    .color(p.foreground),
            )
            .wrap(),
        );
        let used = last_read(skill, now).map_or_else(|| "never read".to_owned(), |ago| format!("read {ago}"));
        ui.add(egui::Label::new(muted(p, format!("{} · {used}", size_text(skill)))).wrap());
        ui.add_space(4.0);
        file_buttons(ui, p, &skill.file, None, error);
        ui.add_space(4.0);
        hairline(ui, p);
        ui.add_space(4.0);
        if skill.reads > 0 {
            show_figures(ui, p, skill);
            show_shares(ui, p, "Projects", &skill.projects, |name| name.into());
            show_shares(ui, p, "Providers", &skill.providers, |id| provider_label_cow(id));
        } else {
            ui.add(egui::Label::new(muted(p, "No conversation this computer has seen reads this skill.")).wrap());
        }
        if !skill.recent.is_empty() {
            heading(ui, p, "Recent reads");
            ui.spacing_mut().item_spacing.y = 0.0;
            for read in &skill.recent {
                if recent_row(ui, p, read, now, agents) {
                    open = Some(read.agent.clone());
                }
            }
        }
    });
    open
}

fn heading(ui: &mut Ui, p: &Palette, title: &str) {
    ui.add_space(8.0);
    ui.label(
        RichText::new(title)
            .font(ui_font(Weight::SemiBold, 12.0))
            .color(p.foreground),
    );
}

fn show_figures(ui: &mut Ui, p: &Palette, skill: &SkillStats) {
    let sessions = match skill.session_count() {
        0 => "-".to_owned(),
        count => count.to_string(),
    };
    let (output, about) = if skill.reads_with_output > 0 {
        let about = format!("Text that {} of {} gave to agents", skill.reads_with_output, plural(skill.reads, "read"));
        (format!("~{}", format_tokens(skill.output_tokens)), about)
    } else {
        ("-".to_owned(), "How much text the reads gave to agents is not known".to_owned())
    };
    let figures = [("Reads", skill.reads.to_string(), ""), ("Sessions", sessions, ""), ("Tokens read", output, &about)];
    ui.columns(figures.len(), |columns| {
        for (ui, (label, value, about)) in columns.iter_mut().zip(figures) {
            ui.spacing_mut().item_spacing.y = 2.0;
            let label = ui.label(muted(p, label).font(ui_font(Weight::Regular, 12.0)));
            let value = ui.label(RichText::new(value).font(ui_font(Weight::SemiBold, 16.0)).color(p.foreground));
            tooltip(label.union(value), p, about, None);
        }
    });
}

/// How the reads spread over projects or providers, the most first.
fn show_shares<'a>(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    counts: &'a BTreeMap<String, usize>,
    name: impl Fn(&'a str) -> std::borrow::Cow<'a, str>,
) {
    let Some(most) = counts.values().max() else { return };
    heading(ui, p, title);
    let mut counts: Vec<_> = counts.iter().collect();
    counts.sort_by_key(|(_, count)| std::cmp::Reverse(**count));
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (id, count) in counts {
            let name = name(id);
            let size = Vec2::new(ui.available_width(), ui_row(22.0));
            let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
            let cy = rect.center().y;
            let font = ui_font(Weight::Medium, 12.0);
            let at = Pos2::new(rect.right(), cy);
            paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, count.to_string(), font, p.foreground);
            let bar_left = rect.right() - ui_row(36.0) - BAR.x;
            let bar = Rect::from_min_size(Pos2::new(bar_left, (cy - BAR.y * 0.5).round()), BAR);
            paint_meter(ui, p, bar, *count as f32 / *most as f32, p.meter());
            let width = (bar_left - rect.left() - 12.0).max(0.0);
            let font = ui_font(Weight::Regular, 13.0);
            paint_truncated_text(ui.painter(), rect.left(), cy, width, &name, font, p.foreground_muted);
            let text = format!("{name}, {}", plural(*count, "read"));
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &text));
        }
    });
}

/// One read, which opens its session. Returns whether it was clicked.
fn recent_row(ui: &mut Ui, p: &Palette, read: &RecentRead, now: i64, agents: &HashMap<String, AgentEntry>) -> bool {
    let entry = agents.get(&read.agent);
    let title = entry.map_or("A session that is gone", |entry| entry.snapshot.display_title());
    let parts = [
        read.project.clone(),
        read.provider.as_deref().map(|id| provider_label_cow(id).into_owned()),
        read.output_tokens.map(|count| format!("~{} tokens", format_tokens(count))),
    ];
    let detail = parts.into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let sense = if entry.is_some() { Sense::click() } else { Sense::hover() };
    let size = Vec2::new(ui.available_width(), ui_row(42.0));
    let (rect, mut response) = ui.allocate_exact_size(size, sense);
    if entry.is_some() {
        response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        crate::render_cache::record_widget(&response);
        let hot = response.hovered() || response.has_focus();
        let highlight = rect.expand2(Vec2::new(8.0, 0.0));
        let radius = if p.win2k || p.macos9 || p.nextstep {
            CornerRadius::ZERO
        } else if p.winxp {
            CornerRadius::same(4)
        } else {
            CornerRadius::same(6)
        };
        paint_hover(ui, p, response.id, highlight, radius, hot);
        crate::ui::widgets::paint_focus_ring(ui, p, highlight, &response);
    }
    let offset = ui_row(8.5);
    let (upper, lower) = (rect.center().y - offset, rect.center().y + offset);
    let ago = time_ago(read.at, now);
    let font = ui_font(Weight::Regular, 12.0);
    let at = Pos2::new(rect.right(), upper);
    let taken = paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, ago.clone(), font.clone(), p.foreground_muted);
    let width = (rect.width() - taken.width() - 12.0).max(0.0);
    let color = if entry.is_some() { p.foreground } else { p.foreground_muted };
    let title_font = ui_font(Weight::Medium, 13.0);
    paint_truncated_text(ui.painter(), rect.left(), upper, width, title, title_font, color);
    paint_truncated_text(ui.painter(), rect.left(), lower, rect.width(), &detail, font, p.foreground_muted);
    response.widget_info(|| {
        let role = if entry.is_some() { egui::Role::Button } else { egui::Role::Label };
        egui::WidgetInfo::labeled(role, ui.is_enabled(), format!("{title}, {ago}"))
    });
    let tip = if entry.is_some() { format!("Open {title}") } else { String::new() };
    tooltip(response, p, &tip, None).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::{ReadContext, Skill, Status};

    const NOW: i64 = 1_775_088_000;

    fn library() -> Library {
        let mut library = Library::default();
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("skills");
        for (name, tokens) in [("hexu-ui-tabbar", 2400), ("hexu-ui-plugin", 90)] {
            let file = folder.join(name).join("SKILL.md").canonicalize().unwrap();
            library.inventory.skills.push(Skill {
                name: name.to_owned(),
                description: String::new(),
                version: String::new(),
                directory: file.parent().unwrap().to_owned(),
                file,
                locations: Vec::new(),
                instruction_tokens: Some(tokens),
                source: None,
                status: Status::Local,
                update: None,
            });
        }
        library.inventory.unique_name_count = 2;
        let read = library.inventory.skills[0].file.clone();
        for (call, day) in [("a", 1), ("b", 2), ("c", 40)] {
            let at = jiff::Timestamp::from_second(NOW - day * 86_400).unwrap().to_string();
            let context = ReadContext { project: Some("acme"), provider: Some("claude"), output_bytes: Some(4000) };
            assert!(library.observe_read(&read, "agent", call, &at, context));
        }
        library
    }

    fn texts(library: &mut Library, width: f32) -> Vec<String> {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let mut texts = Vec::new();
        for _ in 0..2 {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 900.0)));
            let mut out = ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| {
                show(ui, &state.palette, library, NOW, &HashMap::new(), &mut None);
                assert!(ui.min_rect().width() <= width + 0.5, "{:?} leaves a window {width} wide", ui.min_rect());
            });
            out.textures_delta.clear();
            texts = out.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            }).collect();
        }
        texts
    }

    #[test]
    fn a_view_keeps_the_range_only_where_it_counts() {
        let mut library = library();
        library.set_usage_period(UsagePeriod::Days7, NOW);
        for (view, _) in View::ALL {
            view.apply(&mut library, NOW);
            assert_eq!(View::of(&library), view);
            let expected = match view {
                View::Dormant => UsagePeriod::Dormant,
                View::Unused => UsagePeriod::All,
                _ => UsagePeriod::Days7,
            };
            assert_eq!(library.usage_period, expected, "{view:?}");
        }
        View::MostRead.apply(&mut library, NOW);
        assert_eq!(library.usage_period, UsagePeriod::All, "dormant skills have no range to keep");
    }

    #[test]
    fn each_view_shows_its_figures_in_wide_and_narrow_windows() {
        let mut library = library();
        for width in [360.0, 700.0, 860.0] {
            for (view, _) in View::ALL {
                view.apply(&mut library, NOW);
                let texts = texts(&mut library, width);
                let has = |text: &str| texts.iter().any(|shown| shown == text);
                match view {
                    View::MostRead => {
                        assert!(has("3 reads") && has("1 session · ~2.4k tokens · 1d ago"), "{texts:?}");
                        assert!(has("1 of 2 skills used · 3 reads · ~2.5k instruction tokens"), "{texts:?}");
                        assert!(has("acme") && has("Claude") && has("A session that is gone"), "{texts:?}");
                    }
                    View::Unused => {
                        assert!(has("1 of 2 skills never read · ~90 instruction tokens"), "{texts:?}");
                        assert!(has("hexu-ui-plugin") && !has("hexu-ui-tabbar"), "{texts:?}");
                    }
                    View::Dormant => assert!(has("No dormant skills"), "{texts:?}"),
                    View::Recent => assert!(has("1d ago") && has("Never"), "{texts:?}"),
                    View::Largest => assert!(has("~2.4k tokens") && has("Never read"), "{texts:?}"),
                }
            }
        }
        library.set_usage_order(UsageOrder::MostRead);
        library.set_usage_period(UsagePeriod::Days7, NOW);
        let texts = texts(&mut library, 860.0);
        assert!(texts.iter().any(|text| text == "1 of 2 skills used in these days · 2 reads"), "{texts:?}");
    }
}
