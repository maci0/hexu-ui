//! The Statistics page: tokens, cost, requests and written lines of all agents on this computer.

use crate::display::{home_relative, model_name, provider_name, relative_time};
use crate::icons::Icon;
use crate::sidebar_tree::identity_initial;
use crate::state::{ActiveView, AppState};
use crate::statistics::Data;
use crate::statistics::prices::Prices;
use crate::statistics::report::{
    Bar, Favorite, Favorites, Filter, Line, Metric, PROVIDERS, Part, Range, Report, Step, Sum, WEEKS,
};
use crate::theme::{Palette, identity_color, ui_font, ui_row};
use crate::toast::Toast;
use crate::ui::plugins::{PAGE_WIDTH, list_card};
use crate::ui::units::project_label;
use crate::ui::widgets::{
    CONTROL_HEIGHT, CONTROL_RADIUS, ButtonKind, IconButton, TextButton, Tone, cached_no_wrap_galley, card, empty_state,
    hairline, lines_tooltip, muted, notice, page, page_header, paint_cached_text, paint_focus_ring, paint_hover,
    paint_icon, paint_meter, TILE_GAP, TILE_PAD, paint_project_icon, paint_spinner, paint_truncated_text,
    row_galley_top, segmented_control, tooltip, wrapped_galley,
};
use egui::{
    Align, Align2, Color32, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
    Ui, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;
use jiff::ToSpan as _;
use jiff::civil::{Date, Weekday};
use std::path::Path;
use std::sync::Arc;

const GAP: f32 = 10.0;
const CHART_HEIGHT: f32 = 168.0;
const AXIS_WIDTH: f32 = 46.0;
const MAX_BAR_WIDTH: f32 = 24.0;
/// How many rows a breakdown has before the button for all of them.
const SHORT_LIST: usize = 10;
const ROW_HEIGHT: f32 = 40.0;
/// The columns with numbers, from the right.
const COLUMNS: [(Metric, &str, f32); 4] = [
    (Metric::Lines, "Lines", 72.0),
    (Metric::Requests, "Requests", 76.0),
    (Metric::Tokens, "Tokens", 72.0),
    (Metric::Cost, "Cost", 84.0),
];

/// What the page is computed from.
#[derive(Clone, Debug, PartialEq)]
struct Key {
    revision: u64,
    filter: Filter,
    metric: Metric,
    part: Part,
    hour: jiff::civil::DateTime,
    providers: usize,
    workspaces_version: u64,
    projects_len: usize,
    empty_projects_len: usize,
}

/// Rendered breakdown row.
#[derive(Clone, Debug, Default)]
struct Label {
    title: String,
    detail: String,
}

/// One of the favorites, as it is shown.
#[derive(Clone, Debug, Default)]
struct FavoriteCell {
    title: &'static str,
    value: String,
    detail: String,
    /// The lines of its tooltip.
    more: Vec<String>,
    /// What a click leaves on the page.
    only: Option<(Part, Favorite)>,
}

#[derive(Default)]
pub struct StatisticsPage {
    pub filter: Filter,
    pub metric: Metric,
    pub part: Part,
    show_all: bool,
    shown: Option<Shown>,
}

impl StatisticsPage {
    /// Retention key covering all user-visible controls and filters on the statistics page.
    pub fn view_key(&self) -> u64 {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = crate::ui::widgets::FxHasher::default();
        (self.filter.range as u8).hash(&mut h);
        for (part, value) in &self.filter.only {
            (*part as u8).hash(&mut h);
            value.hash(&mut h);
        }
        (self.metric as u8).hash(&mut h);
        (self.part as u8).hash(&mut h);
        self.show_all.hash(&mut h);
        h.finish()
    }
}

struct Shown {
    key: Key,
    report: Report,
    levels: Vec<u8>,
    labels: Vec<Label>,
    favorites: [FavoriteCell; 6],
    /// The names of [`Report::providers`].
    providers: Vec<String>,
}

enum Action {
    Range(Range),
    Metric(Metric),
    Part(Part),
    Day(Option<Date>),
    Only(Part, String),
    /// Takes the filter at this position away.
    Any(usize),
    Clear,
    ShowAll(bool),
    OpenAgent(String),
    UpdatePrices,
}

/// A number with a comma between thousands.
fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::with_capacity(digits.len() * 4 / 3 + 1);
    for (at, digit) in digits.char_indices() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn plural(count: u64, noun: &str) -> String {
    format!("{} {noun}{}", grouped(count), if count == 1 { "" } else { "s" })
}

/// `1234` as `1.23k`, with three digits at most.
fn compact(number: f64) -> String {
    const UNITS: [(f64, &str); 4] = [(1e12, "T"), (1e9, "B"), (1e6, "M"), (1e3, "k")];
    // Promote values rounding up to 1000 to next unit.
    let unit = UNITS.iter().find(|(size, _)| number >= size * 0.9995);
    let Some((size, name)) = unit.filter(|_| number >= 999.5) else {
        return format!("{number:.0}");
    };
    let number = number / size;
    let decimals = if number < 9.995 { 2 } else { usize::from(number < 99.95) };
    let text = format!("{number:.decimals$}");
    let text = if decimals > 0 { text.trim_end_matches('0').trim_end_matches('.') } else { &text };
    format!("{text}{name}")
}

fn dollars(amount: f64) -> String {
    match amount.abs() {
        0.0 => "$0".to_owned(),
        small if small < 0.005 => "<$0.01".to_owned(),
        size => {
            let sign = if amount < 0.0 { "-" } else { "" };
            if size < 999.995 {
                format!("{sign}${size:.2}")
            } else {
                format!("{sign}${}", grouped(size.round() as u64))
            }
        }
    }
}

fn short_value(metric: Metric, value: f64) -> String {
    match metric {
        Metric::Cost if value >= 9999.5 => format!("${}", compact(value)),
        Metric::Cost => dollars(value),
        _ => compact(value),
    }
}

/// A value with its unit, for tooltips.
fn long_value(metric: Metric, sum: &Sum) -> String {
    match metric {
        Metric::Cost => dollars(sum.dollars.total()),
        Metric::Tokens => plural(sum.amount.tokens(), "token"),
        Metric::Requests => plural(sum.amount.requests, "request"),
        Metric::Lines => {
            let removed = sum.amount.removed;
            format!("{} written, {} removed", plural(sum.amount.added, "line"), grouped(removed))
        }
    }
}

fn day_text(day: Date) -> String {
    day.strftime("%a, %b %-d, %Y").to_string()
}

const fn card_radius(p: &Palette) -> u8 {
    if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        4
    } else {
        8
    }
}

const fn row_inner_radius(p: &Palette) -> u8 {
    if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        3
    } else {
        7
    }
}

const fn chip_radius(p: &Palette) -> CornerRadius {
    if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(3)
    } else {
        CONTROL_RADIUS
    }
}

/// The colour of a provider stays the same whatever else is shown. The order is that of
/// [`PROVIDERS`], in which neighbours are told apart by people who do not see all colours.
fn provider_color(p: &Palette, provider: &str) -> Color32 {
    const DARK: [Color32; PROVIDERS.len()] = [
        Color32::from_rgb(0x33, 0x8c, 0xed),
        Color32::from_rgb(0xe7, 0x66, 0x24),
        Color32::from_rgb(0x00, 0xa8, 0x88),
        Color32::from_rgb(0xd2, 0x8e, 0x05),
        Color32::from_rgb(0xe2, 0x4d, 0x8b),
    ];
    const LIGHT: [Color32; PROVIDERS.len()] = [
        Color32::from_rgb(0x25, 0x7d, 0xe0),
        Color32::from_rgb(0xf4, 0x72, 0x30),
        Color32::from_rgb(0x00, 0xb8, 0x94),
        Color32::from_rgb(0xf2, 0xa6, 0x00),
        Color32::from_rgb(0xee, 0x7f, 0xac),
    ];
    let colors = if p.dark { DARK } else { LIGHT };
    let at = PROVIDERS.iter().position(|known| *known == provider);
    let color = at.map_or(p.foreground_extra_muted, |at| colors[at]);
    if p.eink { crate::eink::grey(color) } else { color }
}

/// Calendar heatmap color (0 = none .. 4 = busiest).
fn level_color(p: &Palette, level: u8) -> Color32 {
    let (full, empty) = if p.dark {
        // Darker than the lowest level, which `surface3` is not.
        (Color32::from_rgb(0x39, 0xd3, 0x53), p.surface2.lerp_to_gamma(p.surface3, 0.4))
    } else {
        (Color32::from_rgb(0x1a, 0x6b, 0x35), p.surface3)
    };
    let color = match level {
        0 => empty,
        level => p.surface1.lerp_to_gamma(full, [0.32, 0.54, 0.77, 1.0][usize::from(level.min(4)) - 1]),
    };
    if p.eink { crate::eink::grey(color) } else { color }
}

fn effort_name(effort: &str) -> String {
    match effort {
        "" => "Not recorded".to_owned(),
        "xhigh" => "Extra high".to_owned(),
        other => {
            let mut letters = other.chars();
            let first = letters.next().into_iter().flat_map(char::to_uppercase);
            first.chain(letters).collect()
        }
    }
}

fn project_name(state: &AppState, folder: &str) -> String {
    match folder {
        "" => "Unknown folder".to_owned(),
        "/tmp" => "Temporary folders".to_owned(),
        folder => project_label(state, folder),
    }
}

/// The name of one value of a part.
fn name_of(state: &AppState, data: &Data, part: Part, key: &str, provider: &str) -> String {
    match part {
        Part::Model if key.is_empty() => "Unknown model".to_owned(),
        Part::Model => model_name(&state.providers, provider, key).into_owned(),
        Part::Effort => effort_name(key),
        Part::Provider => provider_name(&state.providers, key),
        Part::Project => project_name(state, key),
        Part::Session => {
            let title = data.agents.get(key).map(|(_, title)| title.trim());
            let short: String = key.chars().take(8).collect();
            match title {
                Some(title) if !title.is_empty() => title.to_owned(),
                _ if short.is_empty() => "Unknown session".to_owned(),
                _ => format!("Session {short}"),
            }
        }
        Part::Subagent if key.is_empty() => "Main agents".to_owned(),
        Part::Subagent => key.to_owned(),
    }
}

fn label(state: &AppState, data: &Data, part: Part, line: &Line, now: i64) -> Label {
    let provider = provider_name(&state.providers, &line.provider);
    let sessions = plural(line.sessions as u64, "session");
    let detail = match part {
        Part::Model => {
            let name = name_of(state, data, part, &line.key, &line.provider);
            if name == line.key { provider } else { format!("{provider}, {}", line.key) }
        }
        Part::Effort | Part::Provider | Part::Subagent => sessions,
        Part::Project => format!("{}, {sessions}", home_relative(Path::new(&line.key))),
        Part::Session => {
            let ago = match relative_time(line.last, now) {
                now if now == "now" => now,
                time => format!("{time} ago"),
            };
            format!("{provider}, {}, {ago}", project_name(state, &line.project))
        }
    };
    Label { title: name_of(state, data, part, &line.key, &line.provider), detail }
}

/// How much of a prompt a tooltip shows, in characters.
const PROMPT_CHARS: usize = 110;

fn favorite_cells(state: &AppState, data: &Data, report: &Report) -> [FavoriteCell; 6] {
    let favorites = &report.favorites;
    let total = report.total.amount.requests.max(1) as f64;
    let used = |title, value: String, requests: u64| {
        let detail = match requests as f64 / total * 100.0 {
            small if small < 1.0 => "under 1% of requests".to_owned(),
            share => format!("{share:.0}% of requests"),
        };
        // A long name is cut in the cell.
        let more = vec![value.clone(), plural(requests, "request")];
        FavoriteCell { title, value, detail, more, only: None }
    };
    let unknown =
        |title| FavoriteCell { title, value: "Not known".into(), ..FavoriteCell::default() };
    let part = |title, part, favorite: Option<&Favorite>| {
        favorite.map_or_else(
            || unknown(title),
            |found| {
                let name = name_of(state, data, part, &found.key, &found.provider);
                let only = Some((part, found.clone()));
                FavoriteCell { only, ..used(title, name, found.requests) }
            },
        )
    };
    let day = favorites.weekday.map(|(day, requests)| used("Day", weekday_name(day).into(), requests));
    let hour = favorites.hour.map(|(hour, requests)| {
        used("Hour", format!("{hour:02}:00 to {:02}:00", (hour + 1) % 24), requests)
    });
    [
        part("Agent", Part::Provider, favorites.provider.as_ref()),
        part("Model", Part::Model, favorites.model.as_ref()),
        part("Project", Part::Project, favorites.project.as_ref()),
        prompt_cell(favorites),
        day.unwrap_or_else(|| unknown("Day")),
        hour.unwrap_or_else(|| unknown("Hour")),
    ]
}

fn prompt_cell(favorites: &Favorites) -> FavoriteCell {
    let (value, detail) = match favorites.prompts.first() {
        Some((text, count)) => (format!("“{text}”"), format!("sent {} times", grouped(*count))),
        None if favorites.prompts_unknown => {
            ("Not known".into(), "for one model or thinking level".into())
        }
        // Also true before agent prompt history is read, and when it cannot be.
        None => ("None yet".into(), "no repeated prompt found".into()),
    };
    let line = |(text, count): &(String, u64)| {
        let end = text.char_indices().nth(PROMPT_CHARS).map_or(text.len(), |(at, _)| at);
        let cut = if end < text.len() { "…" } else { "" };
        format!("{}: “{}{cut}”", grouped(*count), &text[..end])
    };
    let more = favorites.prompts.iter().map(line).collect();
    FavoriteCell { title: "Prompt", value, detail, more, only: None }
}

const fn weekday_name(day: Weekday) -> &'static str {
    match day {
        Weekday::Monday => "Monday",
        Weekday::Tuesday => "Tuesday",
        Weekday::Wednesday => "Wednesday",
        Weekday::Thursday => "Thursday",
        Weekday::Friday => "Friday",
        Weekday::Saturday => "Saturday",
        Weekday::Sunday => "Sunday",
    }
}

impl StatisticsPage {
    fn key(&self, state: &AppState, now: &jiff::ZonedDateTime) -> Key {
        let hour = now.datetime();
        Key {
            revision: state.statistics.revision,
            filter: self.filter.clone(),
            metric: self.metric,
            part: self.part,
            hour: hour.date().at(hour.hour(), 0, 0, 0),
            providers: state.providers.len(),
            workspaces_version: state.workspaces_version,
            projects_len: state.projects.len(),
            empty_projects_len: state.empty_projects.len(),
        }
    }

    fn compute(&mut self, state: &AppState, data: &Data, prices: &Prices) {
        let now = jiff::ZonedDateTime::now();
        let key = self.key(state, &now);
        if self.shown.as_ref().is_some_and(|shown| shown.key == key) {
            return;
        }
        let report = Report::new(data, prices, &self.filter, self.metric, self.part, &now);
        let now = now.timestamp().as_second();
        self.shown = Some(Shown {
            levels: report.levels(self.metric),
            favorites: favorite_cells(state, data, &report),
            labels: report.lines.iter().map(|line| label(state, data, self.part, line, now)).collect(),
            providers: report
                .providers
                .iter()
                .map(|provider| provider_name(&state.providers, provider))
                .collect(),
            key,
            report,
        });
    }

    fn apply(&mut self, action: Action, state: &mut AppState, ctx: &egui::Context) {
        match action {
            Action::Range(range) => (self.filter.range, self.filter.day) = (range, None),
            Action::Metric(metric) => self.metric = metric,
            Action::Part(part) => (self.part, self.show_all) = (part, false),
            Action::Day(day) => self.filter.day = day,
            Action::Only(part, key) => {
                self.filter.only.retain(|(known, _)| *known != part);
                self.filter.only.push((part, key));
                self.show_all = false;
            }
            Action::Any(at) => {
                self.filter.only.remove(at);
            }
            Action::Clear => (self.filter.day, self.filter.only) = (None, Vec::new()),
            Action::ShowAll(all) => self.show_all = all,
            Action::OpenAgent(agent) => {
                if state.agents.contains_key(&agent) {
                    state.select_agent(agent);
                    state.active_view = ActiveView::Conversation;
                } else {
                    state.show_toast(Toast::warning("This agent is no longer in the list"));
                }
            }
            Action::UpdatePrices => state.statistics.download_prices(ctx),
        }
        ctx.request_repaint();
    }
}

pub fn show(ui: &mut Ui, state: &mut AppState) {
    let mut own = std::mem::take(&mut state.statistics_page);
    let prices = state.statistics.prices();
    let data = state.statistics.data().map(Arc::clone);
    if let Some(data) = &data {
        own.compute(state, data, &prices);
    }
    let action = page_content(ui, state, &own, data.as_deref(), &prices);
    if let Some(action) = action {
        own.apply(action, state, ui.ctx());
    }
    state.statistics_page = own;
}

fn page_content(
    ui: &mut Ui,
    state: &AppState,
    own: &StatisticsPage,
    data: Option<&Data>,
    prices: &Prices,
) -> Option<Action> {
    let p = state.palette;
    let progress = state.statistics.progress().filter(|progress| *progress > 0.0);
    let mut action = None;
    page(ui, "hexu_statistics_screen", PAGE_WIDTH, |ui| {
        let subtitle = "Usage and activity from agent transcripts on this computer.";
        page_header(ui, &p, "Statistics", subtitle, |ui| {
            if let Some(progress) = progress {
                show_progress(ui, &p, progress, state.anim_time());
            }
        });
        if let Some(issue) = state.statistics.issue {
            notice(ui, &p, Icon::TriangleAlert, Tone::Warning, issue);
            ui.add_space(12.0);
        }
        let (Some(data), Some(shown)) = (data, &own.shown) else {
            if state.statistics.issue.is_none() {
                let detail = "The first look reads all of them. It can take a few minutes and goes on \
                              when you leave this page.";
                empty_state(ui, &p, Icon::ChartColumn, "Reading transcripts", detail, None);
            }
            return;
        };
        if data.rows.is_empty() {
            let title = if progress.is_some() { "Reading transcripts" } else { "Nothing used yet" };
            let detail = "Claude Code, Codex, OpenCode, Antigravity and microagent are counted here.";
            empty_state(ui, &p, Icon::ChartColumn, title, detail, None);
            return;
        }
        let report = &shown.report;
        show_controls(ui, &p, own, &mut action);
        show_filters(ui, state, own, data, &mut action);
        show_tiles(ui, &p, own, report);
        ui.add_space(GAP);
        card(ui, &p, |ui| show_chart(ui, &p, own, shown, &mut action));
        ui.add_space(GAP);
        card(ui, &p, |ui| show_favorites(ui, state, own, shown, &mut action));
        ui.add_space(GAP);
        card(ui, &p, |ui| show_calendar(ui, &p, own, shown, &mut action));
        ui.add_space(GAP);
        card(ui, &p, |ui| show_kinds(ui, &p, report));
        ui.add_space(18.0);
        show_breakdown(ui, state, own, data, shown, &mut action);
        ui.add_space(18.0);
        show_notes(ui, state, report, prices, &mut action);
    });
    action
}

fn show_progress(ui: &mut Ui, p: &Palette, progress: f32, time: f64) {
    let text = format!("Reading transcripts, {:.0}%", (progress * 100.0).floor());
    ui.label(muted(p, text));
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
    paint_spinner(ui.painter(), rect.center(), 6.0, p.foreground_muted, time);
}

fn show_controls(ui: &mut Ui, p: &Palette, own: &StatisticsPage, action: &mut Option<Action>) {
    let range = |ui: &mut Ui, action: &mut Option<Action>| {
        // While a day is picked, no range is, so that a click on any of them goes back to it.
        let ranges = Range::ALL.map(|(range, name)| (Some(range), name));
        let current = own.filter.day.is_none().then_some(own.filter.range);
        if let Some(Some(range)) = segmented_control(ui, p, &ranges, current) {
            *action = Some(Action::Range(range));
        }
    };
    let metric = |ui: &mut Ui, action: &mut Option<Action>| {
        if let Some(metric) = segmented_control(ui, p, &Metric::ALL, own.metric) {
            *action = Some(Action::Metric(metric));
        }
    };
    if ui.available_width() < ui_row(640.0) {
        range(ui, action);
        ui.add_space(2.0);
        metric(ui, action);
    } else {
        ui.horizontal(|ui| {
            range(ui, action);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| metric(ui, action));
        });
    }
    ui.add_space(GAP - 4.0);
}

/// A button for each filter, which takes it away.
fn show_filters(
    ui: &mut Ui,
    state: &AppState,
    own: &StatisticsPage,
    data: &Data,
    action: &mut Option<Action>,
) {
    let p = state.palette;
    let filter = &own.filter;
    if filter.day.is_none() && filter.only.is_empty() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        if let Some(day) = filter.day
            && show_chip(ui, &p, &day_text(day))
        {
            *action = Some(Action::Day(None));
        }
        for (at, (part, key)) in filter.only.iter().enumerate() {
            let used = data.contexts.iter().find(|context| match part {
                Part::Model => context.model == *key,
                _ => false,
            });
            let provider = used.map_or("", |context| context.provider.as_str());
            if show_chip(ui, &p, &name_of(state, data, *part, key, provider)) {
                *action = Some(Action::Any(at));
            }
        }
        if usize::from(filter.day.is_some()) + filter.only.len() > 1
            && TextButton::new(ButtonKind::Ghost, "Clear all").show(ui, &p).clicked()
        {
            *action = Some(Action::Clear);
        }
    });
    ui.add_space(GAP - 4.0);
}

fn show_chip(ui: &mut Ui, p: &Palette, text: &str) -> bool {
    const MAX_WIDTH: f32 = 260.0;
    let font = ui_font(Weight::Medium, 12.0);
    let max_text = (ui.available_width() - 34.0).clamp(0.0, MAX_WIDTH);
    let galley = crate::ui::widgets::truncated_galley(ui.painter(), text, font, p.foreground, max_text);
    let truncated = galley.text() != text;
    let size = Vec2::new(galley.size().x + 34.0, ui_row(26.0));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hot = resp.hovered() || resp.has_focus();
    let radius = chip_radius(p);
    ui.painter().rect(rect, radius, p.surface2, Stroke::new(1.0, p.border), StrokeKind::Inside);
    paint_hover(ui, p, resp.id, rect, radius, hot);
    paint_focus_ring(ui, p, rect, &resp);
    let top = row_galley_top(ui.painter(), rect.center().y, &galley);
    ui.painter().galley(Pos2::new(rect.left() + 9.0, top), galley, p.foreground);
    let close = Pos2::new(rect.right() - 13.0, rect.center().y);
    paint_icon(ui, Icon::X, close, 12.0, if hot { p.foreground } else { p.foreground_muted });
    resp.widget_info(|| {
        WidgetInfo::labeled(egui::accesskit::Role::Button, true, format!("Remove filter {text}"))
    });
    let resp = if truncated {
        lines_tooltip(resp, p, &[(text.to_owned(), false), ("Remove filter".to_owned(), false)])
    } else {
        tooltip(resp, p, "Remove filter", None)
    };
    resp.clicked()
}

fn show_tiles(ui: &mut Ui, p: &Palette, own: &StatisticsPage, report: &Report) {
    let total = &report.total;
    let amount = &total.amount;
    let span = match (own.filter.day, own.filter.range) {
        (Some(_), _) | (None, Range::Today) => "the day before",
        (None, Range::Week) => "the 7 days before",
        (None, Range::Month) => "the 30 days before",
        (None, Range::Quarter) => "the 90 days before",
        (None, Range::All) => "",
    };
    let cost = total.dollars.total();
    let (change, before) = match (&report.before, report.first_day) {
        (Some(before), _) => {
            let before = before.dollars.total();
            let before_str = dollars(before);
            let summary = if (cost - before).abs() < 0.005 {
                format!("same as {before_str}")
            } else if cost < before {
                format!("down from {before_str}")
            } else {
                format!("up from {before_str}")
            };
            (summary, format!("{before_str} in {span}"))
        }
        (None, Some(first)) if own.filter.range == Range::All && own.filter.day.is_none() => {
            (format!("since {}", first.strftime("%b %-d, %Y")), String::new())
        }
        _ => ("nothing before".to_owned(), String::new()),
    };
    let prompt = amount.tokens().saturating_sub(amount.output);
    let cached = if prompt == 0 { 0.0 } else { amount.cache_read as f64 / prompt as f64 };
    let searches = match amount.searches {
        0 => String::new(),
        1 => ", 1 web search".to_owned(),
        count => format!(", {} web searches", grouped(count)),
    };
    let tiles = [
        ("Cost at list prices", dollars(cost), change, before),
        (
            "Tokens",
            compact(amount.tokens() as f64),
            format!("{} written by models", compact(amount.output as f64)),
            format!("{} read, {} written", grouped(prompt), grouped(amount.output)),
        ),
        (
            "Requests",
            grouped(amount.requests),
            format!("in {}", plural(report.sessions as u64, "session")),
            format!("{} in {}{searches}", grouped(amount.requests), plural(report.sessions as u64, "session")),
        ),
        (
            "Prompt from cache",
            format!("{:.1}%", (cached * 1000.0).floor() / 10.0),
            match total.dollars.saved {
                saved if saved >= 0.0 => format!("saved {}", dollars(saved)),
                lost => format!("cost {} more", dollars(-lost)),
            },
            "Compared with sending the same prompts without a cache".to_owned(),
        ),
        (
            "Lines written",
            grouped(amount.added),
            format!("{} removed", grouped(amount.removed)),
            format!("In {}", plural(amount.edits, "edit")),
        ),
    ];
    let least = ui_row(128.0 + 2.0 * TILE_PAD);
    let width = ui.available_width();
    let fits = (((width + TILE_GAP) / (least + TILE_GAP)) as usize).clamp(2, tiles.len());
    let row_count = tiles.len().div_ceil(fits);
    for (row_idx, row) in tiles.chunks(fits).enumerate() {
        let tile = ((width - TILE_GAP * (fits - 1) as f32) / fits as f32).floor();
        let height = ui_row(84.0);
        let (rect, slot) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
        for (at, (title, value, detail, more)) in row.iter().enumerate() {
            let left = rect.left() + (tile + TILE_GAP) * at as f32;
            // The last one takes what rounding has left.
            let right = if at + 1 == fits { rect.right() } else { left + tile };
            let tile = Rect::from_x_y_ranges(left..=right, rect.y_range());
            paint_tile(ui, p, tile, title, value, detail);
            let resp = ui.interact(tile, slot.id.with(at), Sense::hover());
            if resp.hovered() && !more.is_empty() {
                lines_tooltip(resp, p, &[(more.clone(), false)]);
            }
        }
        if row_idx + 1 < row_count {
            ui.add_space(TILE_GAP - ui.spacing().item_spacing.y);
        }
    }
}

fn paint_tile(ui: &Ui, p: &Palette, rect: Rect, title: &str, value: &str, detail: &str) {
    let fill = if p.win2k || p.nextstep {
        Color32::TRANSPARENT
    } else if p.glass.is_some() {
        Color32::from_rgba_unmultiplied(p.surface1.r(), p.surface1.g(), p.surface1.b(), 212)
    } else {
        p.surface1
    };
    let radius = card_radius(p);
    let stroke = Stroke::new(1.0, p.border);
    ui.painter().rect(rect, CornerRadius::same(radius), fill, stroke, StrokeKind::Inside);
    if let Some(g) = p.glass {
        super::glass::paint_glass_overlay_chrome(ui.painter(), rect, f32::from(radius), g, 0.78);
    }
    let (left, room) = (rect.left() + TILE_PAD, (rect.width() - 2.0 * TILE_PAD).max(0.0));
    let line = |y: f32, text: &str, weight: Weight, size: f32, color: Color32| {
        let y = rect.top() + rect.height() * y;
        paint_truncated_text(ui.painter(), left, y, room, text, ui_font(weight, size), color);
    };
    line(0.22, title, Weight::Regular, 12.0, p.foreground_muted);
    line(0.50, value, Weight::SemiBold, 20.0, p.foreground);
    line(0.79, detail, Weight::Regular, 11.5, p.foreground_muted);
}

fn heading(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(RichText::new(text).font(ui_font(Weight::SemiBold, 13.0)).color(p.foreground));
}

/// The smallest number that is not below `value` and has one digit before its zeros. Its half is
/// as short, so 5, 7 and 9 are left out.
fn nice_ceiling(value: f64) -> f64 {
    if value <= 0.0 {
        return 1.0;
    }
    let power = 10f64.powf(value.log10().floor());
    let step = [1.0, 2.0, 3.0, 4.0, 6.0, 8.0, 10.0].into_iter().find(|step| step * power >= value * 0.999_999);
    step.unwrap_or(10.0) * power
}

fn bar_name(step: Step, bar: &Bar, short: bool) -> String {
    let format = match (step, short) {
        (Step::Hour, _) => "%H:%M",
        (Step::Day | Step::Week, true) => "%b %-d",
        (Step::Day, false) => "%a, %b %-d, %Y",
        (Step::Week, false) => "Week from %b %-d, %Y",
        (Step::Month, true) => "%b %Y",
        (Step::Month, false) => "%B %Y",
    };
    bar.start.strftime(format).to_string()
}

fn show_legend_item(ui: &mut Ui, p: &Palette, name: &str, provider: &str) {
    let font = ui_font(Weight::Regular, 12.0);
    let galley = cached_no_wrap_galley(ui.painter(), name, font, p.foreground_muted);
    let size = Vec2::new(galley.size().x + 14.0, galley.size().y);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let swatch = Rect::from_center_size(rect.left_center() + Vec2::new(4.0, 0.0), Vec2::splat(8.0));
    ui.painter().rect_filled(swatch, CornerRadius::same(2), provider_color(p, provider));
    ui.painter().galley(rect.min + Vec2::new(14.0, 0.0), galley, p.foreground_muted);
}

fn show_legend(ui: &mut Ui, p: &Palette, shown: &Shown, rtl: bool) {
    ui.spacing_mut().item_spacing.x = 12.0;
    if rtl {
        // From the right, so that they read in the order of the bars.
        for (name, provider) in shown.providers.iter().zip(&shown.report.providers).rev() {
            show_legend_item(ui, p, name, provider);
        }
    } else {
        for (name, provider) in shown.providers.iter().zip(&shown.report.providers) {
            show_legend_item(ui, p, name, provider);
        }
    }
}

fn show_chart(
    ui: &mut Ui,
    p: &Palette,
    own: &StatisticsPage,
    shown: &Shown,
    action: &mut Option<Action>,
) {
    let (report, metric) = (&shown.report, own.metric);
    let per = match report.step {
        Step::Hour => "hour",
        Step::Day => "day",
        Step::Week => "week",
        Step::Month => "month",
    };
    let name = Metric::ALL.iter().find(|(known, _)| *known == metric).map_or("", |(_, name)| *name);
    let title = format!("{name} per {per}");
    if shown.providers.len() > 1 && ui.available_width() < ui_row(520.0) {
        heading(ui, p, &title);
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| show_legend(ui, p, shown, false));
    } else {
        ui.horizontal(|ui| {
            heading(ui, p, &title);
            if shown.providers.len() > 1 {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| show_legend(ui, p, shown, true));
            }
        });
    }
    ui.add_space(6.0);
    let most = report.bars.iter().map(|bar| bar.total().of(metric)).fold(0.0, f64::max);
    // Integer axes omit fractional ticks.
    let least = if metric == Metric::Cost { 0.0 } else { 4.0 };
    let top = nice_ceiling(most.max(least));
    let small = ui_font(Weight::Regular, 11.0);
    let ticks = [0.0_f32, 0.5, 1.0].map(|quarter| (quarter, short_value(metric, top * f64::from(quarter))));
    let max_label_w = ticks
        .iter()
        .map(|(_, value)| cached_no_wrap_galley(ui.painter(), value, small.clone(), Color32::PLACEHOLDER).size().x)
        .fold(0.0_f32, f32::max);
    let axis_width = ui_row(AXIS_WIDTH).max((max_label_w + 10.0).ceil());
    let size = Vec2::new(ui.available_width(), CHART_HEIGHT + ui_row(20.0));
    let (area, slot) = ui.allocate_exact_size(size, Sense::hover());
    let plot = Rect::from_min_max(
        area.min + Vec2::new(axis_width.min(area.width() * 0.4), 6.0),
        Pos2::new(area.right(), area.top() + CHART_HEIGHT),
    );
    let text = |at: Pos2, anchor: Align2, text: String| {
        paint_cached_text(ui.painter(), at, anchor, text, small.clone(), p.foreground_muted);
    };
    for (quarter, value) in ticks {
        let y = plot.bottom() - plot.height() * quarter;
        ui.painter().hline(plot.x_range(), y, Stroke::new(1.0, p.border));
        text(Pos2::new(plot.left() - 8.0, y), Align2::RIGHT_CENTER, value);
    }
    let count = report.bars.len().max(1);
    let pitch = plot.width() / count as f32;
    let gap = if pitch >= 5.0 { 2.0 } else { 1.0 };
    let width = (pitch - gap).clamp(1.0, MAX_BAR_WIDTH);
    let label_width = ui_row(if report.step == Step::Month { 62.0 } else { 52.0 });
    let every = (label_width / pitch).ceil().max(1.0) as usize;
    let hover_alpha = if p.high_contrast { 0.14 } else { 0.06 };
    for (at, bar) in report.bars.iter().enumerate() {
        let left = plot.left() + pitch * at as f32;
        let column = Rect::from_x_y_ranges(left..=left + pitch, plot.y_range());
        let is_day = report.step == Step::Day;
        let sense = if is_day { Sense::CLICK } else { Sense::hover() };
        let mut resp = ui.interact(column, slot.id.with(at), sense | Sense::HOVER);
        if is_day {
            resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        }
        if resp.hovered() || (is_day && resp.has_focus()) {
            ui.painter().rect_filled(column, CornerRadius::ZERO, p.foreground.gamma_multiply(hover_alpha));
        }
        if is_day {
            paint_focus_ring(ui, p, column, &resp);
            resp.widget_info(|| {
                let label = format!("{}, {}", bar_name(report.step, bar, false), long_value(metric, &bar.total()));
                WidgetInfo::labeled(egui::accesskit::Role::Button, true, label)
            });
        }
        paint_bar(ui, p, report, bar, metric, top, plot, column.center().x, width);
        if at % every == 0
            && column.center().x - label_width * 0.4 >= area.left()
            && column.center().x + label_width * 0.4 < area.right()
        {
            let below = Pos2::new(column.center().x, area.bottom() - ui_row(8.0));
            text(below, Align2::CENTER_CENTER, bar_name(report.step, bar, true));
        }
        if is_day && resp.clicked() {
            *action = Some(Action::Day(Some(bar.start.date())));
        }
        if resp.hovered() {
            let mut lines = vec![(bar_name(report.step, bar, false), false)];
            // In the order of the stack.
            for (name, sum) in shown.providers.iter().zip(&bar.sums).rev() {
                if sum.of(metric) > 0.0 {
                    lines.push((format!("{name}: {}", long_value(metric, sum)), false));
                }
            }
            if lines.len() != 2 {
                lines.push((format!("Total: {}", long_value(metric, &bar.total())), false));
            }
            lines_tooltip(resp, p, &lines);
        }
    }
}

#[expect(clippy::too_many_arguments)]
fn paint_bar(
    ui: &Ui,
    p: &Palette,
    report: &Report,
    bar: &Bar,
    metric: Metric,
    top: f64,
    plot: Rect,
    center: f32,
    width: f32,
) {
    let last = bar.sums.iter().rposition(|sum| sum.of(metric) > 0.0);
    let mut below = 0.0;
    let y_of = |value: f64| plot.bottom() - plot.height() * (value / top) as f32;
    for (at, sum) in bar.sums.iter().enumerate() {
        let value = sum.of(metric);
        if value <= 0.0 {
            continue;
        }
        let (from, mut to) = (y_of(below), y_of(below + value));
        below += value;
        let radius = if Some(at) == last {
            // Keep minimal-usage days visible.
            to = to.min(from - 1.5);
            let radius = (width * 0.4).min(4.0) as u8;
            CornerRadius { nw: radius, ne: radius, sw: 0, se: 0 }
        } else {
            to += if from - to > 4.0 { 2.0 } else { 0.0 };
            CornerRadius::ZERO
        };
        let x = (center - width * 0.5)..=(center + width * 0.5);
        let rect = Rect::from_x_y_ranges(x, to..=from);
        ui.painter().rect_filled(rect, radius, provider_color(p, &report.providers[at]));
    }
}

fn show_calendar(
    ui: &mut Ui,
    p: &Palette,
    own: &StatisticsPage,
    shown: &Shown,
    action: &mut Option<Action>,
) {
    const CELL_GAP: f32 = 3.0;
    const MIN_CELL: f32 = 9.0;
    let report = &shown.report;
    let streaks = report.streaks;
    let streak_text = format!(
        "{}, current streak {}, longest {}",
        plural(streaks.active_days as u64, "active day"),
        plural(streaks.current as u64, "day"),
        plural(streaks.longest as u64, "day"),
    );
    if ui.available_width() < ui_row(480.0) {
        heading(ui, p, "Activity");
        ui.label(RichText::new(&streak_text).font(ui_font(Weight::Regular, 12.0)).color(p.foreground_muted));
    } else {
        ui.horizontal(|ui| {
            heading(ui, p, "Activity");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(&streak_text).font(ui_font(Weight::Regular, 12.0)).color(p.foreground_muted));
            });
        });
    }
    let room = ui.available_width() - ui_row(30.0);
    let weeks = (((room + CELL_GAP) / (MIN_CELL + CELL_GAP)) as usize).clamp(1, WEEKS);
    // A narrow window has no room for a year.
    let span = if weeks == WEEKS { "12 months".to_owned() } else { plural(weeks as u64, "week") };
    ui.label(
        RichText::new(format!("Always the last {span}. The counts cover all time."))
            .font(ui_font(Weight::Regular, 12.0))
            .color(p.foreground_muted),
    );
    ui.add_space(6.0);
    let Some(start) = report.calendar_start else { return };
    let cell = ((room + CELL_GAP) / weeks as f32 - CELL_GAP).min(16.0).floor();
    let pitch = cell + CELL_GAP;
    let months = ui_row(16.0);
    let size = Vec2::new(ui.available_width(), months + pitch * 7.0);
    let (area, slot) = ui.allocate_exact_size(size, Sense::hover());
    // Whole pixels per day leave a rest, which goes to the labels.
    let grid = area.right_top() + Vec2::new(CELL_GAP - pitch * weeks as f32, months);
    let small = ui_font(Weight::Regular, 11.0);
    let text = |at: Pos2, anchor: Align2, text: &str| {
        paint_cached_text(ui.painter(), at, anchor, text, small.clone(), p.foreground_muted);
    };
    for (row, name) in [(0, "Mon"), (2, "Wed"), (4, "Fri")] {
        let y = grid.y + pitch * row as f32 + cell * 0.5;
        text(Pos2::new(area.left(), y), Align2::LEFT_CENTER, name);
    }
    let skipped = (WEEKS - weeks) * 7;
    let mut named = None;
    let mut free_from = f32::MIN;
    for (at, (sum, level)) in report.calendar.iter().zip(&shown.levels).enumerate().skip(skipped) {
        let day = start.saturating_add((at as i64).days());
        let (week, row) = ((at - skipped) / 7, at % 7);
        let min = grid + Vec2::new(pitch * week as f32, pitch * row as f32);
        if row == 0 && named != Some(day.month()) {
            // Label first column's month only if next leaves room.
            let is_named = named.is_some() || day.day() <= 14;
            if is_named && min.x >= free_from && min.x + ui_row(24.0) < area.right() {
                let at = Pos2::new(min.x, area.top() + months * 0.4);
                text(at, Align2::LEFT_CENTER, &day.strftime("%b").to_string());
                free_from = min.x + ui_row(30.0);
            }
            named = Some(day.month());
        }
        let rect = Rect::from_min_size(min, Vec2::splat(cell));
        let resp = ui
            .interact(rect.expand(CELL_GAP * 0.5), slot.id.with(at), Sense::CLICK | Sense::HOVER)
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let radius = CornerRadius::same(2);
        ui.painter().rect_filled(rect, radius, level_color(p, *level));
        let is_picked = own.filter.day == Some(day);
        if resp.hovered() || is_picked {
            let color = if is_picked { p.foreground } else { p.foreground_muted };
            ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, color), StrokeKind::Outside);
        }
        paint_focus_ring(ui, p, rect, &resp);
        resp.widget_info(|| {
            let used = if sum.is_empty() { "Nothing".into() } else { long_value(own.metric, sum) };
            WidgetInfo::selected(egui::accesskit::Role::Button, true, is_picked, format!("{}, {used}", day_text(day)))
        });
        if resp.clicked() {
            *action = Some(Action::Day((!is_picked).then_some(day)));
        }
        if resp.hovered() {
            let used = if sum.is_empty() { "Nothing".into() } else { long_value(own.metric, sum) };
            lines_tooltip(resp, p, &[(day_text(day), false), (used, false)]);
        }
    }
    ui.add_space(4.0);
    let line = Vec2::new(ui.available_width(), ui_row(16.0));
    ui.allocate_ui_with_layout(line, Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = CELL_GAP;
        let word = |ui: &mut Ui, word: &str| {
            let text = RichText::new(word).font(ui_font(Weight::Regular, 11.0));
            ui.label(text.color(p.foreground_muted));
        };
        word(ui, "More");
        ui.add_space(3.0);
        for level in (0..=4).rev() {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(cell.min(12.0)), Sense::hover());
            ui.painter().rect_filled(rect, CornerRadius::same(2), level_color(p, level));
        }
        ui.add_space(3.0);
        word(ui, "Less");
    });
}

/// What the user goes back to the most. Those that the page can be narrowed to are buttons.
fn show_favorites(
    ui: &mut Ui,
    state: &AppState,
    own: &StatisticsPage,
    shown: &Shown,
    action: &mut Option<Action>,
) {
    /// How far the highlight of a cell goes beyond its text.
    const PAD: f32 = 8.0;
    let p = &state.palette;
    heading(ui, p, "Your favorites");
    ui.add_space(4.0);
    let width = ui.available_width();
    let columns = if width < ui_row(560.0) { 2 } else { 3 };
    let cell = (width - GAP * (columns - 1) as f32) / columns as f32;
    for (row, cells) in shown.favorites.chunks(columns).enumerate() {
        let (rect, slot) = ui.allocate_exact_size(Vec2::new(width, ui_row(62.0)), Sense::hover());
        for (at, favorite) in cells.iter().enumerate() {
            let left = rect.left() + (cell + GAP) * at as f32;
            let area = Rect::from_x_y_ranges(left..=left + cell, rect.y_range());
            let is_only = |(part, found): &(Part, Favorite)| {
                own.filter.only.iter().any(|(known, key)| known == part && *key == found.key)
            };
            let target = favorite.only.as_ref().filter(|only| !is_only(only));
            let sense = if target.is_some() { Sense::click() } else { Sense::hover() };
            let mut resp = ui.interact(area, slot.id.with((row, at)), sense);
            if target.is_some() {
                resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            }
            let hot = target.is_some() && (resp.hovered() || resp.has_focus());
            let glow = area.expand2(Vec2::new(PAD, 0.0));
            paint_hover(ui, p, resp.id, glow, chip_radius(p), hot);
            if target.is_some() {
                paint_focus_ring(ui, p, glow, &resp);
            }
            paint_favorite(ui, state, area, favorite);
            if let Some((part, found)) = target {
                resp.widget_info(|| {
                    let name = format!("Show only {}", favorite.value);
                    WidgetInfo::labeled(egui::accesskit::Role::Button, true, name)
                });
                if resp.clicked() {
                    *action = Some(Action::Only(*part, found.key.clone()));
                }
            }
            if resp.hovered() && !favorite.more.is_empty() {
                let lines: Vec<_> = favorite.more.iter().map(|line| (line.clone(), false)).collect();
                lines_tooltip(resp, p, &lines);
            }
        }
    }
}

fn paint_favorite(ui: &Ui, state: &AppState, area: Rect, favorite: &FavoriteCell) {
    let p = &state.palette;
    let y = |share: f32| area.top() + area.height() * share;
    let line = |left: f32, y: f32, text: &str, weight: Weight, size: f32, color: Color32| {
        let room = (area.right() - left).max(0.0);
        paint_truncated_text(ui.painter(), left, y, room, text, ui_font(weight, size), color);
    };
    line(area.left(), y(0.18), favorite.title, Weight::Regular, 12.0, p.foreground_muted);
    let mut left = area.left();
    match &favorite.only {
        Some((Part::Project, found)) => {
            let fallback = (identity_color(&found.key), identity_initial(&favorite.value));
            let icon = state.project_icon_for_cwd(&found.key);
            paint_project_icon(ui, Pos2::new(left + 8.0, y(0.50)), 16.0, icon, fallback);
            left += 22.0;
        }
        Some((_, found)) => {
            let dot = Rect::from_center_size(Pos2::new(left + 4.0, y(0.50)), Vec2::splat(8.0));
            let color = provider_color(p, &found.provider);
            ui.painter().rect_filled(dot, CornerRadius::same(2), color);
            left += 14.0;
        }
        None => {}
    }
    line(left, y(0.50), &favorite.value, Weight::SemiBold, 15.0, p.foreground);
    line(area.left(), y(0.82), &favorite.detail, Weight::Regular, 11.5, p.foreground_muted);
}

/// Token breakdown and per-kind costs.
fn show_kinds(ui: &mut Ui, p: &Palette, report: &Report) {
    let (amount, cost) = (&report.total.amount, &report.total.dollars);
    let mut rows = vec![
        ("New input", Some(amount.input), cost.input),
        ("Read from cache", Some(amount.cache_read), cost.cache_read),
        ("Written to cache", Some(amount.cache_write + amount.cache_write_hour), cost.cache_write),
        ("Output", Some(amount.output), cost.output),
    ];
    if cost.searches > 0.0 {
        rows.push(("Web searches", None, cost.searches));
    }
    if cost.reported > 0.0 {
        rows.push(("Without a list price, as the agent reports it", None, cost.reported));
    }
    heading(ui, p, "Tokens by kind");
    ui.add_space(4.0);
    let total = cost.total().max(f64::MIN_POSITIVE);
    let font = ui_font(Weight::Regular, 13.0);
    for (name, tokens, dollar) in rows {
        let size = Vec2::new(ui.available_width(), ui_row(26.0));
        let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
        let y = rect.center().y;
        let mut title = name.to_owned();
        if name == "Output" && amount.reasoning > 0 {
            let share = amount.reasoning as f64 / amount.output.max(1) as f64;
            title = format!("Output, {:.0}% of it known as thinking", share * 100.0);
        }
        let right = |x: f32, text: String, color: Color32| {
            let at = Pos2::new(x, y);
            paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, text, font.clone(), color);
        };
        let show_meter = rect.width() >= ui_row(380.0);
        let meter = if show_meter { (rect.width() * 0.2).min(140.0) } else { 0.0 };
        let cost_text = dollars(dollar);
        right(rect.right(), cost_text.clone(), p.foreground);
        let meter_right = rect.right() - ui_row(88.0);
        let left_of_meter = if show_meter {
            let bar = Rect::from_x_y_ranges(meter_right - meter..=meter_right, y - 2.0..=y + 2.0);
            paint_meter(ui, p, bar, (dollar / total) as f32, p.foreground_muted);
            bar.left() - 16.0
        } else {
            rect.right() - ui_row(76.0)
        };
        let title_right = if let Some(tokens) = tokens {
            right(left_of_meter, compact(tokens as f64), p.foreground);
            left_of_meter - ui_row(64.0)
        } else {
            left_of_meter - 12.0
        };
        let room = (title_right - rect.left()).max(0.0);
        paint_truncated_text(ui.painter(), rect.left(), y, room, &title, font.clone(), p.foreground_muted);
        if resp.hovered() {
            let mut tip = vec![(title, false)];
            if let Some(tokens) = tokens {
                tip.push((format!("{} · {cost_text}", plural(tokens, "token")), false));
            } else {
                tip.push((cost_text, false));
            }
            lines_tooltip(resp, p, &tip);
        }
    }
}

fn show_breakdown(
    ui: &mut Ui,
    state: &AppState,
    own: &StatisticsPage,
    data: &Data,
    shown: &Shown,
    action: &mut Option<Action>,
) {
    let p = state.palette;
    let report = &shown.report;
    if let Some(part) = segmented_control(ui, &p, &Part::ALL, own.part) {
        *action = Some(Action::Part(part));
    }
    ui.add_space(4.0);
    if report.lines.is_empty() {
        ui.label(muted(&p, "Nothing was used in this time."));
        return;
    }
    // The part that was computed last is on screen for the frame in which another is picked.
    let part = shown.key.part;
    let most = report.lines[0].sum.of(own.metric).max(f64::MIN_POSITIVE);
    let count = if own.show_all { report.lines.len() } else { report.lines.len().min(SHORT_LIST) };
    list_card(ui, &p, |ui| {
        show_columns(ui, &p, own.metric, action);
        let height = ui_row(ROW_HEIGHT);
        let (block, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height * count as f32), Sense::hover());
        let clip = ui.clip_rect();
        let first = ((clip.top() - block.top()) / height).floor().max(0.0) as usize;
        let end = ((clip.bottom() - block.top()) / height).ceil().max(0.0) as usize;
        for at in first..end.min(count) {
            let line = &report.lines[at];
            let label = &shown.labels[at];
            let top = block.top() + height * at as f32;
            let rect = Rect::from_x_y_ranges(block.x_range(), top..=top + height);
            let is_only = own.filter.only.iter().any(|(known, key)| *known == part && *key == line.key);
            let sense = if is_only { Sense::hover() } else { Sense::click() };
            let mut resp = ui.interact(rect, ui.scope_id().with((part as u8, &line.key, at)), sense);
            if !is_only {
                resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            }
            let hot = !is_only && (resp.hovered() || resp.has_focus());
            let bottom = if at + 1 == count { row_inner_radius(&p) } else { 0 };
            let radius = CornerRadius { nw: 0, ne: 0, sw: bottom, se: bottom };
            paint_hover(ui, &p, resp.id, rect, radius, hot);
            if !is_only {
                paint_focus_ring(ui, &p, rect, &resp);
            }
            let share = (line.sum.of(own.metric) / most) as f32;
            let truncated = paint_line(ui, state, own, data, part, line, label, rect, share, action);
            resp.widget_info(|| {
                if is_only {
                    WidgetInfo::labeled(egui::accesskit::Role::Label, true, &label.title)
                } else {
                    WidgetInfo::labeled(egui::accesskit::Role::Button, true, format!("Show only {}", label.title))
                }
            });
            if resp.clicked() && !is_only && action.is_none() {
                *action = Some(Action::Only(part, line.key.clone()));
            }
            if truncated && resp.hovered() {
                let mut tip = vec![(label.title.clone(), false)];
                if !label.detail.is_empty() {
                    tip.push((label.detail.clone(), false));
                }
                lines_tooltip(resp, &p, &tip);
            }
        }
    });
    if report.lines.len() > SHORT_LIST {
        ui.add_space(4.0);
        let text = if own.show_all { "Show less".into() } else { format!("Show all {}", report.lines.len()) };
        if TextButton::new(ButtonKind::Ghost, &text).show(ui, &p).clicked() {
            *action = Some(Action::ShowAll(!own.show_all));
        }
    }
}

/// The right edges of the columns that fit, from the right, and where the name has to end.
fn columns(rect: Rect, current: Metric) -> (Vec<(Metric, &'static str, f32)>, f32) {
    let narrow = rect.width() < ui_row(560.0);
    let mut right = rect.right() - 14.0;
    let mut found = Vec::new();
    for (metric, name, width) in COLUMNS {
        if !narrow || metric == current {
            found.push((metric, name, right));
            right -= ui_row(width);
        }
    }
    (found, right)
}

fn show_columns(ui: &mut Ui, p: &Palette, current: Metric, action: &mut Option<Action>) {
    let size = Vec2::new(ui.available_width(), ui_row(28.0));
    let (rect, slot) = ui.allocate_exact_size(size, Sense::hover());
    let font = ui_font(Weight::Medium, 11.5);
    let at = Pos2::new(rect.left() + 14.0, rect.center().y);
    paint_cached_text(ui.painter(), at, Align2::LEFT_CENTER, "Name", font.clone(), p.foreground_muted);
    for (metric, name, right) in columns(rect, current).0 {
        let active = metric == current;
        let col_font = if active { ui_font(Weight::SemiBold, 11.5) } else { font.clone() };
        let galley = cached_no_wrap_galley(ui.painter(), name, col_font.clone(), Color32::PLACEHOLDER);
        let hit = Rect::from_x_y_ranges(right - galley.size().x - 6.0..=right + 4.0, rect.y_range());
        let resp = ui
            .interact(hit, slot.id.with(name), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let hot = resp.hovered() || resp.has_focus();
        let hover_radius = if p.win2k || p.macos9 || p.nextstep { CornerRadius::ZERO } else { CornerRadius::same(4) };
        paint_hover(ui, p, resp.id, hit.shrink2(Vec2::new(0.0, 3.0)), hover_radius, hot);
        paint_focus_ring(ui, p, hit, &resp);
        let color = if active || hot {
            p.foreground
        } else {
            p.foreground_muted
        };
        let at = Pos2::new(right, rect.center().y);
        paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, name, col_font, color);
        resp.widget_info(|| {
            WidgetInfo::selected(egui::accesskit::Role::Button, ui.is_enabled(), active, name)
        });
        let resp = if !active {
            tooltip(resp, p, &format!("Sort by {}", name.to_lowercase()), None)
        } else {
            resp
        };
        if resp.clicked() && !active {
            *action = Some(Action::Metric(metric));
        }
    }
    hairline(ui, p);
}

#[expect(clippy::too_many_arguments)]
fn paint_line(
    ui: &Ui,
    state: &AppState,
    own: &StatisticsPage,
    data: &Data,
    part: Part,
    line: &Line,
    label: &Label,
    rect: Rect,
    share: f32,
    action: &mut Option<Action>,
) -> bool {
    let p = &state.palette;
    let (columns, mut end) = columns(rect, own.metric);
    let font = ui_font(Weight::Regular, 13.0);
    for (metric, _, right) in columns {
        let value = short_value(metric, line.sum.of(metric));
        let unpriced = metric == Metric::Cost && line.sum.unpriced > 0;
        // Unpriced items make total a lower bound.
        let value = match (unpriced, line.sum.dollars.total() > 0.0) {
            (true, true) => format!("{value}+"),
            (true, false) => "No price".to_owned(),
            _ => value,
        };
        let color = if metric == own.metric { p.foreground } else { p.foreground_muted };
        let at = Pos2::new(right, rect.center().y);
        paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, value, font.clone(), color);
    }
    if part == Part::Session
        && let Some((agent, _)) = data.agents.get(&line.key)
    {
        let center = Pos2::new(end - 12.0, rect.center().y);
        let open = IconButton::new(Icon::ArrowRight, "Open agent").small();
        if open.show_at(ui, p, center, ui.scope_id().with(("open", &line.key))).clicked() {
            *action = Some(Action::OpenAgent(agent.clone()));
        }
        end -= 28.0;
    }
    let mut left = rect.left() + 14.0;
    match part {
        Part::Project if !line.key.is_empty() => {
            let fallback = (identity_color(&line.key), identity_initial(&label.title));
            let icon = state.project_icon_for_cwd(&line.key);
            paint_project_icon(ui, Pos2::new(left + 9.0, rect.center().y), 18.0, icon, fallback);
            left += 28.0;
        }
        Part::Provider | Part::Model | Part::Session => {
            let dot = Pos2::new(left + 4.0, rect.center().y);
            let dot = Rect::from_center_size(dot, Vec2::splat(8.0));
            let color = provider_color(p, &line.provider);
            ui.painter().rect_filled(dot, CornerRadius::same(2), color);
            left += 18.0;
        }
        _ => {}
    }
    let room = end - 12.0 - left;
    let meter = (room * 0.3).clamp(0.0, 120.0);
    let bar_right = end - 12.0;
    if meter > 40.0 {
        let y = rect.center().y;
        let bar = Rect::from_x_y_ranges(bar_right - meter..=bar_right, y - 2.0..=y + 2.0);
        paint_meter(ui, p, bar, share, p.foreground_muted);
    }
    let room = (room - if meter > 40.0 { meter + 12.0 } else { 0.0 }).max(0.0);
    let (up, down) = (rect.top() + rect.height() * 0.32, rect.top() + rect.height() * 0.70);
    let (title, detail) = (ui_font(Weight::Medium, 13.0), ui_font(Weight::Regular, 11.5));
    let title_w = paint_truncated_text(ui.painter(), left, up, room, &label.title, title.clone(), p.foreground);
    let detail_w = paint_truncated_text(ui.painter(), left, down, room, &label.detail, detail.clone(), p.foreground_muted);
    let title_cut = !label.title.is_empty()
        && cached_no_wrap_galley(ui.painter(), &label.title, title, Color32::PLACEHOLDER).size().x > title_w + 1.0;
    let detail_cut = !label.detail.is_empty()
        && cached_no_wrap_galley(ui.painter(), &label.detail, detail, Color32::PLACEHOLDER).size().x > detail_w + 1.0;
    title_cut || detail_cut
}

fn show_notes(
    ui: &mut Ui,
    state: &AppState,
    report: &Report,
    prices: &Prices,
    action: &mut Option<Action>,
) {
    let p = state.palette;
    let day = prices.date.parse::<Date>().map_or_else(|_| prices.date.clone(), |day| {
        day.strftime("%B %-d %Y").to_string()
    });
    let mut notes = vec![format!(
        "Cost is what the tokens would cost through an API at the list prices of {day}, from \
         models.dev. It is no bill: what a subscription covers costs you less."
    )];
    if report.reported > 0.0 {
        notes.push(format!(
            "OpenCode itself reports {} for this selection. It is the only agent that keeps a cost.",
            dollars(report.reported)
        ));
    }
    if !report.unpriced.is_empty() {
        let mut names: Vec<String> = report
            .unpriced
            .iter()
            .take(6)
            .map(|(name, count)| {
                let name = if name.is_empty() { "an unknown model" } else { name };
                format!("{name} ({})", plural(*count, "request"))
            })
            .collect();
        if let Some(more) = report.unpriced.len().checked_sub(6).filter(|more| *more > 0) {
            names.push(format!("{more} more"));
        }
        notes.push(format!("No price is known for {}.", names.join(", ")));
    }
    notes.push(
        "Lines are those that Claude Code, Codex and OpenCode wrote with their edit tools. What a \
         shell command wrote is not in them. Antigravity and microagent do not record theirs."
            .to_owned(),
    );
    notes.push(
        "Favorites are what had the most requests. The favorite prompt is from what you sent on \
         this computer. Messages from other agents, schedules and restarts are not in it."
            .to_owned(),
    );
    notes.push(
        "Grok Build and Cursor keep no token counts on this computer, and other agents are not read yet."
            .to_owned(),
    );
    card(ui, &p, |ui| {
        let update_button = |ui: &mut Ui, action: &mut Option<Action>| {
            let button = TextButton::new(ButtonKind::Secondary, "Update prices");
            if state.statistics.is_downloading() {
                button.busy().enabled(false).show(ui, &p);
            } else if button.icon(Icon::RefreshCw).show(ui, &p).clicked() {
                *action = Some(Action::UpdatePrices);
            }
        };
        if ui.available_width() < ui_row(340.0) {
            heading(ui, &p, "About these numbers");
            ui.add_space(4.0);
            update_button(ui, action);
        } else {
            ui.horizontal(|ui| {
                ui.set_min_height(ui_row(CONTROL_HEIGHT));
                heading(ui, &p, "About these numbers");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| update_button(ui, action));
            });
        }
        if let Some(issue) = state.statistics.price_issue {
            ui.add_space(6.0);
            notice(ui, &p, Icon::TriangleAlert, Tone::Warning, issue);
            ui.add_space(4.0);
        }
        for note in notes {
            ui.add_space(2.0);
            let font = ui_font(Weight::Regular, 12.5);
            let galley = wrapped_galley(ui, &note, font, p.foreground_muted, ui.available_width());
            ui.label(galley);
        }
    });
}

#[cfg(test)]
mod tests;
