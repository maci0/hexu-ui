//! The Bug reports page, the question after a crash, and the settings of both.

use crate::bug_reports::github::{Link, LinkState, PullStatus};
use crate::bug_reports::needs::{AgentChoice, Check, Need};
use crate::bug_reports::prompts::{Confidence, FollowUp, Verdict};
use crate::bug_reports::{Action, BugReports, Case, Consent, Lack, Level, Progress, Run, Settings, Stage, Step, obstacle};
use crate::crash::Component;
use crate::display::{
    capitalize, format_duration_secs, home_relative, model_name, plural, provider_name, relative_time,
    single_line_summary,
};
use crate::icons::{BrandIcon, Icon};
use crate::protocol::ProviderSnapshotEntry;
use crate::state::AppState;
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::toast::Toast;
use crate::ui::detail_render::{cached_markdown_doc, code_well_frame};
use crate::ui::plugins::{PAGE_WIDTH, list_card, section_title};
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, FieldStyle, IconButton, MenuRow, SelectStyle, TextButton, Tone, badge, badge_width,
    cached_no_wrap_galley, card, checkbox, clicked_alone, command_box, confirm_dialog, confirm_removal, copy_button,
    dialog_backdrop, dialog_buttons, dialog_scroll, empty_state, growing_field, hairline, icon_line, lines_tooltip,
    menu_message, menu_row, muted, notice, page, page_header, paint_cached_text, paint_focus_ring, paint_hairline,
    paint_hover, paint_icon, paint_path, paint_spinner, paint_truncated_text, segmented_control, select, text_field,
    toggle_switch, tooltip, tooltip_text, truncated_galley, wrapped_galley,
};
use egui::{Align, Align2, Color32, CornerRadius, Layout, Margin, Pos2, Rect, RichText, Role, Sense, Stroke, Ui, Vec2, WidgetInfo};
use fastframe_fonts::Weight;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Arc;

/// Days in the chart.
const DAYS: usize = 30;
const DIALOG_WIDTH: f32 = 480.0;
const CONSENTS: [(Consent, &str); 3] = [(Consent::Off, "Off"), (Consent::Ask, "Ask first"), (Consent::Automatic, "Automatic")];
const FULL_AUTO: &str = "bug_reports_full_auto";
const CRASH_LOG_CACHE_CAP: usize = 8;

struct CrashChartCache {
    today: jiff::civil::Date,
    zone: jiff::tz::TimeZone,
    times: Vec<i64>,
    counts: [u32; DAYS],
}

const fn card_inner_radius(p: &Palette) -> u8 {
    if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        3
    } else {
        7
    }
}

thread_local! {
    static CRASH_LOG_LINES_CACHE: RefCell<VecDeque<(String, crate::crash::CrashLog, Arc<Vec<String>>)>> =
        const { RefCell::new(VecDeque::new()) };
    static CRASH_CHART_CACHE: RefCell<Option<CrashChartCache>> = const { RefCell::new(None) };
}

fn crash_log_lines(id: &str, log: &crate::crash::CrashLog) -> Arc<Vec<String>> {
    CRASH_LOG_LINES_CACHE.with_borrow_mut(|cache| {
        if let Some(pos) = cache.iter().position(|(cached_id, cached_log, _)| cached_id == id && cached_log == log) {
            if let Some(entry) = cache.remove(pos) {
                let lines = Arc::clone(&entry.2);
                cache.push_front(entry);
                return lines;
            }
        }
        let lines = Arc::new(log.report().lines().map(str::to_owned).collect::<Vec<_>>());
        if cache.len() >= CRASH_LOG_CACHE_CAP {
            cache.pop_back();
        }
        cache.push_front((id.to_owned(), log.clone(), Arc::clone(&lines)));
        lines
    })
}

fn crash_chart_counts(reports: &BugReports, today: jiff::civil::Date, zone: &jiff::tz::TimeZone) -> [u32; DAYS] {
    CRASH_CHART_CACHE.with_borrow_mut(|slot| {
        let times_iter = || reports.crashes().filter(|log| !log.is_test()).flat_map(|log| log.times.iter().copied());
        if let Some(cached) = slot.as_ref()
            && cached.today == today
            && cached.zone == *zone
            && cached.times.iter().copied().eq(times_iter())
        {
            return cached.counts;
        }
        let mut times = Vec::new();
        let mut counts = [0_u32; DAYS];
        for at in times_iter() {
            times.push(at);
            let age = jiff::Timestamp::from_second(at)
                .ok()
                .map(|ts| ts.to_zoned_datetime(zone.clone()).date())
                .and_then(|day| today.since(day).ok())
                .map(|span| span.get_days());
            if let Some(count) = age
                .and_then(|age| usize::try_from(age).ok())
                .and_then(|age| counts.get_mut(DAYS.checked_sub(age + 1)?))
            {
                *count += 1;
            }
        }
        *slot = Some(CrashChartCache { today, zone: zone.clone(), times, counts });
        counts
    })
}

/// What the user did. It happens once the page is drawn.
enum Do {
    Act(Action),
    Open(Option<String>),
    Chat(String),
    Url(String),
    Copy(String),
    Edit { id: String, step: Step, title: String, body: String, done: bool },
    Settings,
    Form(bool),
}

const fn step_icon(step: Step) -> Icon {
    match step {
        Step::Cause => Icon::Search,
        Step::Issue => Icon::Issue,
        Step::Fix => Icon::Wrench,
        Step::Pull => Icon::GitPullRequest,
    }
}

const fn consent_label(consent: Consent) -> &'static str {
    match consent {
        Consent::Off => "Off",
        Consent::Ask => "Asks first",
        Consent::Automatic => "Automatic",
    }
}

/// The title of a case in one line. The message of a crash has names in backticks.
fn title_line(case: &Case, most: usize) -> String {
    single_line_summary(&case.title, most).replace('`', "")
}

/// How a case stands, in one or two words.
fn standing(case: &Case) -> (&'static str, Tone) {
    match case.stage {
        Stage::New if case.muted => ("Muted", Tone::Neutral),
        Stage::New => ("New", Tone::Warning),
        Stage::Busy | Stage::Working => ("Working", Tone::Info),
        Stage::Answer => ("Has a question", Tone::Warning),
        Stage::Ready => ("Your turn", Tone::Accent),
        Stage::Stopped => ("Stopped", Tone::Danger),
        Stage::Done => match (case.pull_link.as_ref().map(|link| link.state), &case.triage) {
            (Some(LinkState::Merged), _) => ("Merged", Tone::Success),
            (Some(LinkState::Open), _) if case.status.as_ref().is_some_and(|status| !status.failed.is_empty()) => ("Checks failed", Tone::Warning),
            (Some(LinkState::Open), _) => ("In review", Tone::Info),
            (Some(LinkState::Closed), _) => ("Closed", Tone::Neutral),
            (None, Some(triage)) if triage.verdict != Verdict::Bug => (triage.verdict.label(case.component), Tone::Neutral),
            (None, _) if case.issue_link.is_some() => ("Issue filed", Tone::Success),
            (None, _) => ("Done", Tone::Success),
        },
    }
}

/// Such as "Claude, Opus 5.6, high".
fn agent_name(choice: &AgentChoice, providers: &[ProviderSnapshotEntry]) -> String {
    let mut name = provider_name(providers, &choice.provider);
    if let Some(model) = &choice.model {
        name.push_str(", ");
        name.push_str(&model_name(providers, &choice.provider, model));
    }
    if let Some(thinking) = &choice.thinking {
        name.push_str(", ");
        name.push_str(&crate::protocol::thinking_label(thinking).to_lowercase());
    }
    name
}

/// The same with the sandbox, if the user wants one: "Claude, Opus 5.6, high, in a sandbox".
fn agent_and_place(choice: &AgentChoice, state: &AppState) -> String {
    let settings = &state.config.bug_reports;
    let place = match state.bug_reports.loose(choice, settings, state.features()) {
        None => ", in a sandbox",
        Some(_) if settings.sandbox => ", without a sandbox",
        Some(_) => "",
    };
    format!("{}{place}", agent_name(choice, &state.providers))
}

/// Says that hexu-ui asks although the settings do not call for it.
fn show_asks_anyway(ui: &mut Ui, p: &Palette, reason: Option<&str>) {
    let Some(reason) = reason else { return };
    ui.add_space(6.0);
    icon_line(ui, p, Icon::ShieldCheck, Tone::Warning.color(p), &format!("{reason}. So hexu asks you before an agent begins."));
}

pub fn show(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    let mut todo = Vec::new();
    let (key, time) = (egui::Id::unique("bug_reports_page_time"), ui.input(|i| i.time));
    let last: Option<f64> = ui.data(|data| data.get_temp(key));
    if last.is_none_or(|last| time - last >= 60.0) {
        ui.data_mut(|data| data.insert_temp(key, time));
        state.bug_reports.on_page_shown();
        ui.ctx().request_repaint();
    }
    crate::pane::changes_in(60);
    let mut form_text = std::mem::take(&mut state.bug_reports.form.text);
    let mut pictures = std::mem::take(&mut state.bug_reports.form.pictures);
    let open = state.bug_reports.open_case.clone().filter(|id| state.bug_reports.case(id).is_some());
    page(ui, "hexu_bug_reports", PAGE_WIDTH, |ui| match &open {
        Some(id) => {
            if let Some(case) = state.bug_reports.case(id) {
                show_case(ui, &p, state, case, &mut todo);
            }
        }
        None => show_overview(ui, &p, state, (&mut form_text, &mut pictures), &mut todo),
    });
    let form = &mut state.bug_reports.form;
    (form.text, form.pictures) = (form_text, pictures);
    if !todo.is_empty() {
        ui.ctx().request_repaint();
        state.changes.everything();
    }
    for what in todo {
        perform(ui, state, what);
    }
}

fn perform(ui: &Ui, state: &mut AppState, what: Do) {
    match what {
        Do::Act(action) => state.bug_reports.act(action),
        Do::Open(id) => state.bug_reports.open_case = id,
        Do::Chat(agent) => {
            if state.agents.contains_key(&agent) {
                state.select_agent(agent);
            } else {
                state.show_toast(Toast::warning("The chat of this agent is gone"));
            }
        }
        Do::Url(url) => {
            let external = ui.input(|i| i.modifiers.ctrl || i.modifiers.mac_cmd);
            if let Err(error) = crate::browser::open_link(ui.ctx(), &url, None, external) {
                state.show_toast(Toast::failed("Could not open the link").detail(error));
            }
        }
        Do::Copy(id) => {
            let report = state.bug_reports.clean_report(&id, &state.config.bug_reports);
            crate::clipboard::write_clipboard_text(ui.ctx(), &report);
            state.show_toast(Toast::done("Copied the report without private data"));
        }
        Do::Edit { id, step, title, body, done } => state.bug_reports.edit(&id, step, &title, &body, done),
        Do::Settings => open_settings(state),
        Do::Form(open) => {
            state.bug_reports.form.open = open;
            if open {
                ui.ctx().memory_mut(|memory| memory.request_focus(report_field()));
            } else {
                state.bug_reports.form = Default::default();
            }
        }
    }
}

fn open_settings(state: &mut AppState) {
    crate::ui::settings::open_bug_reports();
    state.open_view(crate::state::ActiveView::Settings);
}

/// The field for the description, where pictures can be pasted.
pub fn report_field() -> egui::Id {
    egui::Id::unique("bug_report_text")
}

// ---------------------------------------------------------------------------
// Overview

fn show_overview(
    ui: &mut Ui,
    p: &Palette,
    state: &AppState,
    form: (&mut String, &mut Vec<crate::clipboard::PastedImage>),
    todo: &mut Vec<Do>,
) {
    let reports = &state.bug_reports;
    let settings = &state.config.bug_reports;
    page_header(ui, p, "Bug reports", "From a crash or a bug that you report to a pull request.", |ui| {
        let can_report = !reports.form.open && !reports.is_elsewhere();
        let report = TextButton::new(ButtonKind::Primary, "Report a bug").icon(Icon::Bug);
        let resp = ui.add_enabled_ui(can_report, |ui| report.show(ui, p)).inner;
        if resp.clicked() {
            todo.push(Do::Form(true));
        }
        if !can_report {
            let reason = if reports.is_elsewhere() {
                "Another hexu window is handling bug reports"
            } else {
                "The bug report form is already open"
            };
            resp.on_disabled_hover_ui(|ui| tooltip_text(ui, p, reason, None));
        }
        if IconButton::new(Icon::Settings, "Bug reports settings").show(ui, p).clicked() {
            todo.push(Do::Settings);
        }
    });
    if reports.is_elsewhere() {
        notice(ui, p, Icon::Info, Tone::Info, "Another hexu window takes care of the bug reports. This one only shows them.");
        ui.add_space(16.0);
    }
    if reports.form.open {
        show_form(ui, p, state, form, todo);
        ui.add_space(16.0);
    }
    show_flow(ui, p, state, todo);
    ui.add_space(16.0);
    let missing: Vec<&Check> = reports.checks().iter().filter(|check| !check.met && settings.consent(check.need.step()) != Consent::Off).collect();
    if !missing.is_empty() {
        section_title(ui, p, "Set up", Some(missing.len()));
        card(ui, p, |ui| show_checks(ui, p, &missing, reports.is_checking(), todo));
        ui.add_space(20.0);
    }
    let mut cases: Vec<&Case> = reports.cases().iter().collect();
    cases.sort_by_key(|case| std::cmp::Reverse(case.updated));
    let is_new = |case: &Case| case.stage == Stage::New && !case.muted;
    let groups: [(&str, Vec<&Case>); 3] = [
        ("Open", cases.iter().copied().filter(|case| case.waits_for_user() || is_new(case) || case.stage == Stage::Stopped).collect()),
        ("In progress", cases.iter().copied().filter(|case| case.is_under_way()).collect()),
        ("History", cases.iter().copied().filter(|case| case.stage == Stage::Done || (case.stage == Stage::New && case.muted)).collect()),
    ];
    if cases.is_empty() && !reports.form.open {
        let detail = "Crash logs from the app, hexu-server, the daemon, plugins, and the hexu CLI appear here. You can also describe something that is broken.";
        let report = TextButton::new(ButtonKind::Secondary, "Report a bug").icon(Icon::Bug);
        let can_report = !reports.is_elsewhere();
        if empty_state(ui, p, Icon::ShieldCheck, "No crashes", detail, can_report.then_some(report)) {
            todo.push(Do::Form(true));
        }
        return;
    }
    for (title, cases) in &groups[..2] {
        show_group(ui, p, state, title, cases, todo);
    }
    show_chart(ui, p, reports, state.frame_now_secs);
    let (title, cases) = &groups[2];
    show_group(ui, p, state, title, cases, todo);
}

fn show_group(ui: &mut Ui, p: &Palette, state: &AppState, title: &str, cases: &[&Case], todo: &mut Vec<Do>) {
    if cases.is_empty() {
        return;
    }
    section_title(ui, p, title, Some(cases.len()));
    // The dots of all rows stand in one column. Measure each distinct standing label once.
    let mut seen_labels: Vec<&'static str> = Vec::with_capacity(12);
    let mut max_badge_width = 0.0_f32;
    for case in cases {
        let label = standing(case).0;
        if !seen_labels.contains(&label) {
            seen_labels.push(label);
            max_badge_width = max_badge_width.max(badge_width(ui, label));
        }
    }
    let inner = card_inner_radius(p);
    list_card(ui, p, |ui| {
        let height = ui_row(56.0);
        let count = cases.len();
        let last = count.saturating_sub(1);
        let (block, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height * count as f32), Sense::hover());
        let clip = ui.clip_rect();
        let first = ((clip.top() - block.top()) / height).floor().max(0.0) as usize;
        let end = ((clip.bottom() - block.top()) / height).ceil().max(0.0) as usize;
        for at in first..end.min(count) {
            let case = cases[at];
            let top_y = block.top() + height * at as f32;
            let row = Rect::from_x_y_ranges(block.x_range(), top_y..=top_y + height);
            if at > 0 {
                paint_hairline(ui, p, row);
            }
            let top = if at == 0 { inner } else { 0 };
            let bottom = if at == last { inner } else { 0 };
            let radius = CornerRadius { nw: top, ne: top, sw: bottom, se: bottom };
            show_row(ui, p, state, case, row, max_badge_width, radius, todo);
        }
    });
    ui.add_space(20.0);
}

fn component_icon(component: Component) -> Icon {
    match component {
        Component::HexuUi => Icon::Monitor,
        Component::HexuCli => Icon::SquareTerminal,
        Component::HexuServer | Component::HexuPaseo => Icon::Server,
        Component::Plugin => Icon::Puzzle,
    }
}

/// What a case is, where it happened and when it was seen last.
fn case_facts(state: &AppState, case: &Case) -> String {
    let now = state.frame_now_secs;
    if !case.is_crash {
        let by = if case.is_ugit_failure() { "Detected by hexu" } else { "Reported by you" };
        return format!("{by} {}", ago(case.created, now));
    }
    let crash = match state.bug_reports.crash(&case.id) {
        Some(log) if log.count < 2 => format!("Crash {}", seen(log, now)),
        Some(log) => format!("Crash, {}", seen(log, now)),
        None => "Crash".into(),
    };
    let log = state.bug_reports.crash(&case.id);
    format!("{} · {crash}", log.map_or_else(|| case.component.label().to_owned(), crate::crash::CrashLog::whose))
}

/// How often and when, such as "3 times, last 2h ago, on Agent graph".
fn seen(log: &crate::crash::CrashLog, now: i64) -> String {
    let page = if log.page.is_empty() { String::new() } else { format!(", on {}", page_name(&log.page)) };
    let last = ago(log.last(), now);
    if log.count < 2 { format!("{last}{page}") } else { format!("{} times, last {last}{page}", log.count) }
}

/// Such as "2h ago", or "just now".
fn ago(at: i64, now: i64) -> String {
    match relative_time(at, now).as_str() {
        "now" => "just now".into(),
        time => format!("{time} ago"),
    }
}

/// The name of a view in words, such as "Agent graph".
fn page_name(view: &str) -> String {
    let mut name = String::new();
    for c in view.chars() {
        if c.is_uppercase() && !name.is_empty() {
            name.push(' ');
            name.extend(c.to_lowercase());
        } else {
            name.push(c);
        }
    }
    name
}

fn show_row(ui: &mut Ui, p: &Palette, state: &AppState, case: &Case, rect: Rect, badge_width: f32, radius: CornerRadius, todo: &mut Vec<Do>) {
    let height = rect.height();
    let resp = ui.interact(rect, ui.scope_id().with(&case.id), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    paint_hover(ui, p, resp.id, rect, radius, resp.hovered() || resp.has_focus());
    paint_focus_ring(ui, p, rect, &resp);
    // In line with the content of a [`card`].
    let icon_at = Pos2::new(rect.left() + 24.0, rect.center().y);
    if case.is_crash {
        paint_icon(ui, component_icon(case.component), icon_at, 16.0, p.foreground_muted);
    } else if case.is_under_way() {
        paint_spinner(ui.painter(), icon_at, 6.0, p.accent_text(), state.anim_time());
    } else {
        paint_icon(ui, Icon::Bug, icon_at, 16.0, p.foreground_muted);
    }
    let (label, tone) = standing(case);
    let mut right = rect.right() - 16.0;
    let badge_rect = Rect::from_min_max(Pos2::new(right - badge_width, rect.top()), Pos2::new(right, rect.bottom()));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(badge_rect).layout(Layout::right_to_left(Align::Center)));
    badge(&mut child, p, tone, label);
    right -= badge_width + 14.0;
    if rect.width() > ui_row(460.0) {
        right -= 74.0;
        paint_dots(ui, p, case, Pos2::new(right, rect.center().y));
        right -= 14.0;
    }
    let left = rect.left() + 40.0;
    let room = (right - left).max(0.0);
    let title = title_line(case, 160);
    let title_font = ui_font(Weight::Medium, 13.0);
    let title_w = paint_truncated_text(ui.painter(), left, rect.top() + height * 0.34, room, &title, title_font.clone(), p.foreground);
    let facts = case_facts(state, case);
    let facts_font = ui_font(Weight::Regular, 12.0);
    let facts_w = paint_truncated_text(ui.painter(), left, rect.top() + height * 0.69, room, &facts, facts_font.clone(), p.foreground_muted);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{title}, {facts}, {label}")));
    if resp.hovered() {
        let title_cut = !title.is_empty()
            && cached_no_wrap_galley(ui.painter(), &title, title_font, Color32::PLACEHOLDER).size().x > title_w + 1.0;
        let facts_cut = !facts.is_empty()
            && cached_no_wrap_galley(ui.painter(), &facts, facts_font, Color32::PLACEHOLDER).size().x > facts_w + 1.0;
        if title_cut || facts_cut {
            lines_tooltip(resp.clone(), p, &[(title, false), (facts, false)]);
        }
    }
    if resp.clicked() {
        todo.push(Do::Open(Some(case.id.clone())));
    }
}

/// The colour of a step, and whether it is filled.
fn step_look(p: &Palette, case: &Case, step: Step) -> (Color32, bool) {
    // A step can be done again, for a follow-up.
    let is_now = case.step == step && !matches!(case.stage, Stage::New | Stage::Done);
    match (case.progress(step), case.stage) {
        (_, Stage::Stopped) if is_now => (Tone::Danger.color(p), true),
        _ if is_now => (p.accent_text(), true),
        (Progress::Done, _) => (Tone::Success.color(p), true),
        _ => (p.foreground_extra_muted, false),
    }
}

/// The four steps as small dots, for a row.
fn paint_dots(ui: &Ui, p: &Palette, case: &Case, from: Pos2) {
    for (at, step) in Step::ALL.into_iter().enumerate() {
        let center = from + Vec2::new(6.0 + 19.0 * at as f32, 0.0);
        let (color, is_filled) = step_look(p, case, step);
        if at > 0 {
            let line = (center.x - 14.0)..=(center.x - 5.0);
            ui.painter().hline(line, center.y, Stroke::new(1.0, p.border_accent));
        }
        if is_filled {
            ui.painter().circle_filled(center, 4.0, color);
        } else {
            ui.painter().circle_stroke(center, 3.5, Stroke::new(1.0, color));
        }
    }
}

/// The four steps with what each does without the user.
fn show_flow(ui: &mut Ui, p: &Palette, state: &AppState, todo: &mut Vec<Do>) {
    let settings = &state.config.bug_reports;
    card(ui, p, |ui| {
        let entries = Step::ALL.map(|step| {
            let consent = settings.consent(step);
            let color = match consent {
                Consent::Off => p.foreground_extra_muted,
                Consent::Ask => p.accent_text(),
                Consent::Automatic => Tone::Success.color(p),
            };
            Stop { step, color, is_filled: false, is_moving: false, detail: consent_label(consent), is_dim: consent == Consent::Off }
        });
        show_track(ui, p, &entries, state.anim_time());
        ui.add_space(12.0);
        hairline(ui, p);
        ui.add_space(10.0);
        let reports = &state.bug_reports;
        let alone = reports.agent_alone(settings, &state.providers, state.features()).filter(|_| settings.cause == Consent::Automatic);
        let usual = reports.agent(settings, &state.providers);
        let is_usual = settings.agent.provider.is_empty() && (alone.is_none() || alone == usual);
        let agent = alone.or(usual);
        let (text, is_problem) = match (&agent, obstacle(state)) {
            (_, Some(problem)) => (problem, true),
            (None, None) => ("Your statistics do not name an agent yet. Choose one in the settings".to_owned(), true),
            (Some(agent), None) => {
                let text = agent_and_place(agent, state);
                (if is_usual { format!("{text}. You use this agent most") } else { text }, false)
            }
        };
        ui.horizontal(|ui| {
            let change = TextButton::new(ButtonKind::Ghost, "Change").icon(Icon::Settings);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if change.show(ui, p).clicked() {
                    todo.push(Do::Settings);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let (icon, tint) = if is_problem { (Icon::TriangleAlert, Tone::Warning.color(p)) } else { (Icon::Bot, p.foreground_muted) };
                    icon_line(ui, p, icon, tint, &text);
                });
            });
        });
        show_asks_anyway(ui, p, reports.asks_anyway(settings, &state.providers, state.features()));
    });
}

/// One place of a track.
struct Stop<'a> {
    step: Step,
    color: Color32,
    is_filled: bool,
    is_moving: bool,
    detail: &'a str,
    is_dim: bool,
}

/// Four circles with icons on a line, and what is said about each below it.
fn show_track(ui: &mut Ui, p: &Palette, stops: &[Stop<'_>; 4], anim_time: f64) {
    const RADIUS: f32 = 15.0;
    let height = 2.0 * RADIUS + 8.0 + ui_row(18.0) + ui_row(16.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let spoken = || stops.iter().map(|stop| format!("{}: {}", stop.step.label(), stop.detail)).collect::<Vec<_>>().join(", ");
    resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, spoken()));
    let pitch = rect.width() / stops.len() as f32;
    let is_narrow = pitch < ui_row(120.0);
    let label_max = (pitch - 8.0).max(0.0);
    for (at, stop) in stops.iter().enumerate() {
        let center = Pos2::new(rect.left() + pitch * (at as f32 + 0.5), rect.top() + RADIUS);
        if at > 0 {
            let start_x = center.x - pitch + RADIUS + 8.0;
            let end_x = center.x - RADIUS - 8.0;
            if start_x < end_x {
                let is_done = stops[at - 1].is_filled && !stop.is_dim;
                let color = if is_done { stops[at - 1].color.gamma_multiply(0.6) } else { p.border_accent };
                ui.painter().hline(start_x..=end_x, center.y, Stroke::new(1.5, color));
            }
        }
        let fill = if stop.is_filled { stop.color.gamma_multiply(0.16) } else { Color32::TRANSPARENT };
        let edge = if stop.is_dim { p.border_accent } else { stop.color };
        ui.painter().circle(center, RADIUS, fill, Stroke::new(1.5, edge));
        if stop.is_moving {
            paint_spinner(ui.painter(), center, RADIUS + 3.5, stop.color, anim_time);
        }
        let tint = if stop.is_dim { p.foreground_extra_muted } else { stop.color };
        paint_icon(ui, step_icon(stop.step), center, 15.0, tint);
        let name = match (stop.step, is_narrow) {
            (step, false) => step.label(),
            (Step::Cause, true) => "Cause",
            (Step::Issue, true) => "Issue",
            (Step::Fix, true) => "Fix",
            (Step::Pull, true) => "PR",
        };
        let color = if stop.is_dim { p.foreground_muted } else { p.foreground };
        let name_at = Pos2::new(center.x, center.y + RADIUS + 8.0 + ui_row(9.0));
        let name_galley = truncated_galley(ui.painter(), name, ui_font(Weight::Medium, 12.5), color, label_max);
        ui.painter().galley(name_at - name_galley.size() * 0.5, name_galley, color);
        let detail_at = name_at + Vec2::new(0.0, ui_row(17.0));
        let detail_galley = truncated_galley(ui.painter(), stop.detail, ui_font(Weight::Regular, 11.5), p.foreground_muted, label_max);
        ui.painter().galley(detail_at - detail_galley.size() * 0.5, detail_galley, p.foreground_muted);
    }
}

fn show_checks(ui: &mut Ui, p: &Palette, checks: &[&Check], is_checking: bool, todo: &mut Vec<Do>) {
    for (at, check) in checks.iter().enumerate() {
        if at > 0 {
            ui.add_space(10.0);
            hairline(ui, p);
            ui.add_space(10.0);
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (icon, tint) = if check.met { (Icon::CircleCheck, Tone::Success.color(p)) } else { (Icon::TriangleAlert, Tone::Warning.color(p)) };
            // In line with [`icon_line`] in the card above.
            let (rect, _) = ui.allocate_exact_size(Vec2::new(16.0, ui_row(20.0)), Sense::hover());
            paint_icon(ui, icon, rect.center(), 16.0, tint);
            ui.label(RichText::new(check.need.label()).font(ui_font(Weight::Medium, 13.0)).color(p.foreground));
            let part = match check.need.step() {
                _ if check.need == Need::Sandbox => ". Agents cannot be kept in a sandbox yet.",
                Step::Cause => "",
                Step::Issue => ". Issues and pull requests need it.",
                _ => ". Building a fix needs it.",
            };
            ui.add(egui::Label::new(muted(p, format!("{}{}", check.text, if check.met { "" } else { part }))).wrap());
        });
        if let Some(command) = check.command.as_ref().filter(|_| !check.met) {
            ui.add_space(6.0);
            command_box(ui, p, command);
        }
    }
    if !checks.is_empty() {
        ui.add_space(12.0);
    }
    let again = TextButton::new(ButtonKind::Secondary, if is_checking { "Checking" } else { "Check again" });
    let again = if is_checking { again.busy() } else { again.icon(Icon::RefreshCw) };
    ui.add_enabled_ui(!is_checking, |ui| {
        if again.show(ui, p).clicked() {
            todo.push(Do::Act(Action::Check));
        }
    });
}

fn show_chart(ui: &mut Ui, p: &Palette, reports: &BugReports, now: i64) {
    const HEIGHT: f32 = 76.0;
    let zone = jiff::tz::TimeZone::system();
    let Some(today) = jiff::Timestamp::from_second(now).ok().map(|at| at.to_zoned_datetime(zone.clone()).date()) else { return };
    let counts = crash_chart_counts(reports, today, &zone);
    let total: u32 = counts.iter().sum();
    if total == 0 {
        return;
    }
    // The bars move on at midnight.
    let midnight = today.tomorrow().ok().and_then(|day| day.to_zoned_datetime(zone.clone()).ok()).map_or(3600, |at| at.timestamp().as_second() - now);
    crate::pane::changes_in(midnight.max(1));
    section_title(ui, p, &format!("Crashes in the last {DAYS} days"), Some(total as usize));
    card(ui, p, |ui| {
        let (area, slot) = ui.allocate_exact_size(Vec2::new(ui.available_width(), HEIGHT + ui_row(18.0)), Sense::hover());
        let plot = Rect::from_min_size(area.min, Vec2::new(area.width(), HEIGHT));
        let most = counts.iter().copied().max().unwrap_or(0).max(3) as f32;
        let pitch = plot.width() / DAYS as f32;
        let width = (pitch - 3.0).clamp(2.0, 18.0);
        ui.painter().hline(plot.x_range(), plot.bottom(), Stroke::new(1.0, p.border));
        let hover_alpha = if p.high_contrast { 0.14 } else { 0.06 };
        for (at, count) in counts.iter().enumerate() {
            let column = Rect::from_min_size(Pos2::new(plot.left() + pitch * at as f32, plot.top()), Vec2::new(pitch, HEIGHT));
            let resp = ui.interact(column, slot.id.with(at), Sense::hover());
            if resp.hovered() {
                ui.painter().rect_filled(column, CornerRadius::ZERO, p.foreground.gamma_multiply(hover_alpha));
            }
            if *count > 0 {
                let height = ((HEIGHT - 6.0) * *count as f32 / most).max(3.0);
                let bar = Rect::from_min_max(
                    Pos2::new(column.center().x - width * 0.5, plot.bottom() - height),
                    Pos2::new(column.center().x + width * 0.5, plot.bottom()),
                );
                let color = Tone::Danger.color(p).gamma_multiply(if resp.hovered() { 1.0 } else { 0.8 });
                ui.painter().rect_filled(bar, CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, color);
            }
            let day = today.checked_sub(jiff::Span::new().days((DAYS - 1 - at) as i64)).unwrap_or(today);
            let is_last = at == DAYS - 1;
            if at == 0 || is_last || at == DAYS / 2 {
                let (x, anchor) = match at {
                    0 => (plot.left(), Align2::LEFT_CENTER),
                    _ if is_last => (plot.right(), Align2::RIGHT_CENTER),
                    _ => (column.center().x, Align2::CENTER_CENTER),
                };
                let name = if is_last { "Today".to_owned() } else { day.strftime("%b %-d").to_string() };
                let below = Pos2::new(x, area.bottom() - ui_row(6.0));
                paint_cached_text(ui.painter(), below, anchor, name, ui_font(Weight::Regular, 11.0), p.foreground_muted);
            }
            if resp.hovered() {
                let count = if *count == 1 { "1 crash".to_owned() } else { format!("{count} crashes") };
                lines_tooltip(resp, p, &[(day.strftime("%A, %b %-d").to_string(), false), (count, false)]);
            }
        }
    });
    ui.add_space(20.0);
}

// ---------------------------------------------------------------------------
// The form

/// What happens after the cause is found, in one sentence.
fn what_follows(settings: &Settings) -> &'static str {
    match (settings.issue, settings.pull) {
        (Consent::Automatic, _) | (_, Consent::Automatic) => "An agent looks for the cause. What it finds is published without asking when it is sure.",
        (Consent::Off, Consent::Off) => "An agent looks for the cause. Nothing leaves this computer.",
        _ => "An agent looks for the cause. You see every text before it is published.",
    }
}

fn show_form(
    ui: &mut Ui,
    p: &Palette,
    state: &AppState,
    (text, pictures): (&mut String, &mut Vec<crate::clipboard::PastedImage>),
    todo: &mut Vec<Do>,
) {
    let settings = &state.config.bug_reports;
    // The field would make a new line of it.
    let has_field = ui.memory(|memory| memory.has_focus(report_field()));
    let is_sent = has_field && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
    card(ui, p, |ui| {
        ui.label(RichText::new("What is broken?").font(ui_font(Weight::SemiBold, 14.0)).color(p.foreground));
        ui.add_space(4.0);
        ui.label(muted(p, "Say what you did, what you expected and what happened. The agent asks if it needs more."));
        ui.add_space(10.0);
        if !pictures.is_empty() {
            crate::ui::composer::show_attachments(ui, pictures, p, report_field());
            ui.add_space(8.0);
        }
        let hint = "Such as: The tab strip jumps to the left when I close the second tab";
        let width = ui.available_width();
        crate::ui::widgets::growing_field_with_id(ui, p, report_field(), text, hint, width);
        ui.add_space(8.0);
        let private = "Paste or drop pictures here. Only the agent gets them. hexu cannot hide private things in them, so look before you add one.";
        icon_line(ui, p, Icon::Image, p.foreground_muted, private);
        ui.add_space(6.0);
        icon_line(ui, p, Icon::Lock, p.foreground_muted, what_follows(settings));
        ui.add_space(14.0);
        let problem = state.bug_reports.problem(Step::Cause, settings, state);
        dialog_buttons(ui, |ui| {
            let can_start = problem.is_none() && !(text.trim().is_empty() && pictures.is_empty());
            let start = TextButton::new(ButtonKind::Primary, "Start").icon(Icon::Play);
            let resp = ui.add_enabled_ui(can_start, |ui| start.show(ui, p)).inner;
            let resp = if !can_start {
                let reason = problem.as_deref().unwrap_or("Describe the bug or paste an image first");
                resp.on_disabled_hover_ui(|ui| tooltip_text(ui, p, reason, None))
            } else {
                resp
            };
            let shortcut = if cfg!(target_os = "macos") { "Cmd+Enter" } else { "Ctrl+Enter" };
            if tooltip(resp, p, "Start", Some(shortcut)).clicked() || (is_sent && can_start) {
                todo.push(Do::Act(Action::Report));
            }
            if TextButton::new(ButtonKind::Secondary, "Cancel").show(ui, p).clicked() {
                todo.push(Do::Form(false));
            }
            if let Some(problem) = &problem {
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    icon_line(ui, p, Icon::TriangleAlert, Tone::Warning.color(p), problem);
                });
            }
        });
    });
}

// ---------------------------------------------------------------------------
// One case

fn show_case(ui: &mut Ui, p: &Palette, state: &AppState, case: &Case, todo: &mut Vec<Do>) {
    let back = TextButton::new(ButtonKind::Ghost, "All bug reports").icon(Icon::ArrowLeft);
    if back.show(ui, p).clicked() {
        todo.push(Do::Open(None));
    }
    ui.add_space(8.0);
    let title = title_line(case, 200);
    ui.add(egui::Label::new(RichText::new(title).font(ui_font(Weight::SemiBold, 18.0)).color(p.foreground)).wrap().selectable(true));
    ui.add_space(6.0);
    // The row is as tall as its tallest control from the start, which centers the texts before it.
    let row_height = std::mem::replace(&mut ui.spacing_mut().interact_size.y, ui_row(24.0));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (label, tone) = standing(case);
        badge(ui, p, tone, label);
        ui.label(muted(p, case_facts(state, case)));
        ui.label(RichText::new(&case.id).font(ui_mono(11.5)).color(p.foreground_muted));
        copy_button(ui, p, "Copy the bug ID", &case.id);
    });
    ui.spacing_mut().interact_size.y = row_height;
    ui.add_space(16.0);
    card(ui, p, |ui| {
        let settings = &state.config.bug_reports;
        let next = suggested(state, case);
        let stops = Step::ALL.map(|step| {
            let (color, is_filled) = step_look(p, case, step);
            let is_next = next == Some(step) && !is_filled;
            let is_now = case.step == step && !matches!(case.stage, Stage::New | Stage::Done);
            let detail = match (case.progress(step), case.stage) {
                (_, Stage::Busy | Stage::Working) if is_now => "Working",
                (_, Stage::Answer) if is_now => "Has a question",
                (_, Stage::Ready) if is_now => "Your turn",
                (_, Stage::Stopped) if is_now => "Stopped",
                (Progress::Done, _) => "Done",
                (Progress::Skipped, _) => "Skipped",
                (_, Stage::Done | Stage::Stopped) if case.pull_link.is_none() => {
                    state.bug_reports.lacks(case, step).map_or("Can begin", Lack::label)
                }
                (_, Stage::Done) => "Not done",
                _ => consent_label(settings.consent(step)),
            };
            let is_moving = is_now && case.is_under_way();
            Stop { step, color: if is_next { p.accent_text() } else { color }, is_filled, is_moving, detail, is_dim: !is_filled && !is_next }
        });
        show_track(ui, p, &stops, state.anim_time());
    });
    ui.add_space(16.0);
    show_now(ui, p, state, case, todo);
    show_links(ui, p, state, case, todo);
    show_diagnosis(ui, p, case);
    if case.step != Step::Pull || case.stage != Stage::Ready {
        show_fix(ui, p, state, case, todo);
    }
    show_evidence(ui, p, state, case, todo);
    show_history(ui, p, state, case, todo);
    show_removal(ui, p, state, case, todo);
}

/// The step that the page puts first once nothing goes on by itself.
fn suggested(state: &AppState, case: &Case) -> Option<Step> {
    let next = state.bug_reports.next_steps(case).into_iter().next();
    next.filter(|step| case.stage == Stage::Done && case.pull_link.is_none() && case.progress(*step) != Progress::Skipped)
}

/// The run of an agent that the daemon still knows.
fn run_with_chat<'a>(state: &AppState, case: &'a Case) -> Option<&'a Run> {
    case.run.as_ref().filter(|run| state.agents.contains_key(&run.agent))
}

/// The buttons that lead to the chat of the agent.
fn chat_button(ui: &mut Ui, p: &Palette, state: &AppState, case: &Case, kind: ButtonKind, todo: &mut Vec<Do>) {
    let Some(run) = run_with_chat(state, case) else { return };
    if TextButton::new(kind, "Open the chat").icon(Icon::MessageSquare).show(ui, p).clicked() {
        todo.push(Do::Chat(run.agent.clone()));
    }
}

fn heading(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(RichText::new(text).font(ui_font(Weight::SemiBold, 14.0)).color(p.foreground));
}

/// A text that the user keeps between frames without it being saved.
fn kept_text(ui: &mut Ui, p: &Palette, id: &str, hint: &str) -> (String, egui::Id) {
    let key = egui::Id::unique(("bug_report_wish", id));
    let mut text: String = ui.data(|data| data.get_temp(key)).unwrap_or_default();
    let width = ui.available_width();
    if growing_field(ui, p, ("bug_report_wish", id), &mut text, hint, width).changed() {
        ui.data_mut(|data| data.insert_temp(key, text.clone()));
    }
    (text, key)
}

/// Asks whether the agent should write a fix. Returns what the user wants it to keep in mind.
fn show_fix_offer(ui: &mut Ui, p: &Palette, state: &AppState, case: &Case) -> (String, egui::Id) {
    heading(ui, p, "Have the agent write a fix?");
    ui.add_space(4.0);
    ui.label(muted(p, "It adds a test that fails without the fix, and runs the checks of the repository. Nothing is published yet."));
    let repository = case.repository(&state.config.bug_reports);
    let limit = if case.is_ugit_failure() {
        format!("hexu opens fix pull requests in {repository}. A change in ugit needs a pull request in its own repository.")
    } else if case.is_service() {
        format!("This crash is in the background service. hexu opens the pull request in {repository}, and none for a change in another repository.")
    } else if case.triage.as_ref().is_some_and(|triage| !triage.fixable) {
        "The diagnosis sees no simple fix, so the agent may come back without one.".to_owned()
    } else {
        String::new()
    };
    if !limit.is_empty() {
        ui.add_space(8.0);
        icon_line(ui, p, Icon::Info, Tone::Info.color(p), &limit);
    }
    ui.add_space(10.0);
    kept_text(ui, p, &case.id, "Anything the agent should keep in mind (optional)")
}

/// The steps that cannot be taken yet, as buttons that cannot be used. Returns why.
fn show_later(ui: &mut Ui, p: &Palette, state: &AppState, case: &Case) -> Vec<Lack> {
    let mut lacks = Vec::new();
    for step in [Step::Fix, Step::Pull] {
        let is_open = case.progress(step) != Progress::Done && case.pull_link.is_none();
        let Some(lack) = state.bug_reports.lacks(case, step).filter(|lack| is_open && matches!(lack, Lack::Checkout | Lack::Fix)) else { continue };
        ui.add_enabled_ui(false, |ui| {
            TextButton::new(ButtonKind::Secondary, step.label())
                .icon(step_icon(step))
                .show(ui, p)
                .on_disabled_hover_ui(|ui| tooltip_text(ui, p, lack.reason(), None));
        });
        lacks.push(lack);
    }
    lacks
}

fn show_lacks(ui: &mut Ui, p: &Palette, lacks: &[Lack]) {
    for lack in lacks {
        ui.add_space(8.0);
        ui.add(egui::Label::new(muted(p, format!("{}.", lack.reason()))).wrap());
    }
}

/// What happens now, or what the user can do.
fn show_now(ui: &mut Ui, p: &Palette, state: &AppState, case: &Case, todo: &mut Vec<Do>) {
    let settings = &state.config.bug_reports;
    let reports = &state.bug_reports;
    let id = &case.id;
    let begin = |step: Step, wish: String| Do::Act(Action::Begin { id: case.id.clone(), step, wish });
    let review = |step: Step| Do::Act(Action::Review { id: case.id.clone(), step });
    let next = reports.next_steps(case);
    if case.stage == Stage::Done && next.is_empty() && case.pull_link.is_none() && case.note.is_empty() {
        return;
    }
    let problem = |step: Step| reports.problem(step, settings, state);
    let in_settings = |step: Step| reports.is_solved_in_settings(step, settings, state);
    card(ui, p, |ui| match case.stage {
        Stage::New => {
            heading(ui, p, if case.muted { "You are not asked about this crash" } else { "Have an agent look at this crash?" });
            ui.add_space(6.0);
            if !case.note.is_empty() {
                icon_line(ui, p, Icon::Info, Tone::Info.color(p), &case.note);
                ui.add_space(6.0);
            }
            ui.label(muted(p, what_follows(settings)));
            show_problem(ui, p, problem(Step::Cause).as_deref(), in_settings(Step::Cause), todo);
            ui.add_space(12.0);
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(problem(Step::Cause).is_none(), |ui| {
                    if TextButton::new(ButtonKind::Primary, "Find the cause").icon(Icon::Search).show(ui, p).clicked() {
                        todo.push(begin(Step::Cause, String::new()));
                    }
                });
                let label = if case.muted { "Ask me again" } else { "Don’t ask again" };
                if TextButton::new(ButtonKind::Secondary, label).show(ui, p).clicked() {
                    todo.push(Do::Act(Action::Mute { id: id.clone(), mute: !case.muted }));
                }
            });
        }
        Stage::Busy | Stage::Working => {
            let what = match (case.stage, case.step) {
                (Stage::Busy, Step::Cause) => "Getting the source and a folder for the agent",
                (Stage::Busy, Step::Fix) => "Preparing the fix",
                (_, Step::Issue) => "Filing the issue",
                (_, Step::Pull) => "Publishing the change",
                (_, Step::Cause) => "The agent looks for the cause",
                (_, Step::Fix) => "The agent writes the fix",
            };
            heading(ui, p, what);
            ui.add_space(6.0);
            if let Some(run) = &case.run {
                let time = relative_time(run.begun, state.frame_now_secs);
                let time = if time == "now" { "just started".to_owned() } else { format!("since {time}") };
                let place = if run.confined { ", in a sandbox" } else { "" };
                ui.label(muted(p, format!("{}{place}, {time}", agent_name(&run.choice, &state.providers))));
            }
            ui.add_space(12.0);
            ui.horizontal_wrapped(|ui| {
                if case.stage == Stage::Working {
                    chat_button(ui, p, state, case, ButtonKind::Secondary, todo);
                }
                let key = egui::Id::unique(("bug_stop", id, case.run.as_ref().map(|run| run.begun)));
                if ui.data(|data| data.get_temp(key)).unwrap_or(false) {
                    ui.label(muted(p, "Stop it?"));
                    if let Some(stop) = confirm_removal(ui, p, "Stop") {
                        ui.data_mut(|data| data.remove::<bool>(key));
                        ui.ctx().request_repaint();
                        if stop {
                            todo.push(Do::Act(Action::Stop(id.clone())));
                        }
                    }
                } else if TextButton::new(ButtonKind::Secondary, "Stop").icon(Icon::X).show(ui, p).clicked() {
                    ui.data_mut(|data| data.insert_temp(key, true));
                    ui.ctx().request_repaint();
                }
            });
        }
        Stage::Answer => {
            heading(ui, p, "The agent waits for you");
            ui.add_space(6.0);
            ui.label(muted(p, "It ended its turn without a result, most likely with a question. Answer it in the chat, and it goes on."));
            ui.add_space(12.0);
            ui.horizontal_wrapped(|ui| {
                chat_button(ui, p, state, case, ButtonKind::Primary, todo);
                if TextButton::new(ButtonKind::Secondary, "Start over").icon(Icon::RotateCcw).show(ui, p).clicked() {
                    todo.push(begin(Step::Cause, String::new()));
                }
            });
        }
        Stage::Ready => {
            if !case.note.is_empty() {
                icon_line(ui, p, Icon::TriangleAlert, Tone::Warning.color(p), &case.note);
                ui.add_space(10.0);
            }
            let step = case.step;
            let (mut wish, mut key) = (String::new(), None);
            match step {
                Step::Issue => {
                    heading(ui, p, "File this issue?");
                    ui.add_space(4.0);
                    ui.label(muted(p, format!("It becomes public on {}. You can change the text.", case.repository(settings))));
                    ui.add_space(10.0);
                    show_draft(ui, p, case, step, todo);
                }
                Step::Fix => {
                    let (text, id) = show_fix_offer(ui, p, state, case);
                    (wish, key) = (text, Some(id));
                }
                _ => {
                    let what = if case.is_update() { "Update the pull request?" } else { "Open this pull request?" };
                    heading(ui, p, what);
                    ui.add_space(4.0);
                    ui.label(muted(p, "Exactly the change below becomes public, as one commit in your name."));
                    ui.add_space(10.0);
                    show_change(ui, p, state, case, todo);
                    ui.add_space(12.0);
                    show_draft(ui, p, case, step, todo);
                }
            }
            show_problem(ui, p, problem(step).as_deref(), in_settings(step), todo);
            ui.add_space(12.0);
            ui.horizontal_wrapped(|ui| {
                let label = match step {
                    Step::Issue => "File the issue",
                    Step::Fix => "Write a fix",
                    _ if case.is_update() => "Update the pull request",
                    _ => "Open the pull request",
                };
                ui.add_enabled_ui(problem(step).is_none(), |ui| {
                    let resp = TextButton::new(ButtonKind::Primary, label).icon(step_icon(step)).show(ui, p);
                    // The button can appear under the pointer, so the second half of a double click is no answer.
                    if clicked_alone(&resp) {
                        if let Some(key) = key {
                            ui.data_mut(|data| data.remove::<String>(key));
                        }
                        todo.push(begin(step, std::mem::take(&mut wish)));
                    }
                });
                chat_button(ui, p, state, case, ButtonKind::Secondary, todo);
                let skip = if step == Step::Issue { "Go on without an issue" } else { "Leave it at this" };
                if TextButton::new(ButtonKind::Ghost, skip).show(ui, p).clicked() {
                    todo.push(Do::Act(Action::Skip(id.clone())));
                }
            });
            if step == Step::Pull {
                show_wish(ui, p, case, todo);
            }
        }
        Stage::Stopped => {
            heading(ui, p, "It stopped");
            ui.add_space(6.0);
            icon_line(ui, p, Icon::CircleX, Tone::Danger.color(p), &case.note);
            show_problem(ui, p, problem(case.step).as_deref().filter(|problem| *problem != case.note), in_settings(case.step), todo);
            ui.add_space(12.0);
            let lacks = ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(problem(case.step).is_none(), |ui| {
                    if TextButton::new(ButtonKind::Primary, "Try again").icon(Icon::RotateCcw).show(ui, p).clicked() {
                        todo.push(Do::Act(Action::Retry(id.clone())));
                    }
                });
                for step in next.iter().copied().filter(|step| *step != case.step) {
                    if TextButton::new(ButtonKind::Secondary, step.label()).icon(step_icon(step)).show(ui, p).clicked() {
                        todo.push(review(step));
                    }
                }
                let lacks = show_later(ui, p, state, case);
                chat_button(ui, p, state, case, ButtonKind::Secondary, todo);
                if case.step != Step::Cause && TextButton::new(ButtonKind::Ghost, "Start over").show(ui, p).clicked() {
                    todo.push(begin(Step::Cause, String::new()));
                }
                lacks
            });
            show_lacks(ui, p, &lacks.inner);
        }
        Stage::Done => {
            let (icon, tone) = match standing(case).1 {
                Tone::Neutral => (Icon::Info, Tone::Info),
                Tone::Warning => (Icon::TriangleAlert, Tone::Warning),
                tone => (Icon::CircleCheck, tone),
            };
            let note = if tone == Tone::Warning { format!("{}, and checks failed", case.note) } else { case.note.clone() };
            icon_line(ui, p, icon, tone.color(p), &note);
            let is_known = case.triage.is_none() && case.is_crash;
            let is_open = case.progress(Step::Fix) != Progress::Done && case.pull_link.is_none();
            let lacks_checkout = is_open && reports.lacks(case, Step::Fix) == Some(Lack::Checkout);
            if next.is_empty() && !is_known && !lacks_checkout && run_with_chat(state, case).is_none() {
                return;
            }
            let first = suggested(state, case);
            let (mut wish, mut key) = (String::new(), None);
            if let Some(step) = first {
                ui.add_space(14.0);
                hairline(ui, p);
                ui.add_space(12.0);
                if step == Step::Fix {
                    let (text, id) = show_fix_offer(ui, p, state, case);
                    (wish, key) = (text, Some(id));
                } else {
                    let is_issue = step == Step::Issue;
                    heading(ui, p, if is_issue { "File an issue?" } else { "Open a pull request?" });
                    ui.add_space(4.0);
                    let what = if is_issue { "the text" } else { "the change and the text" };
                    ui.label(muted(p, format!("You see {what} before anything becomes public on {}.", case.repository(settings))));
                }
                show_problem(ui, p, problem(step).as_deref(), in_settings(step), todo);
            }
            ui.add_space(12.0);
            let lacks = ui.horizontal_wrapped(|ui| {
                for step in next {
                    let is_first = first == Some(step);
                    ui.add_enabled_ui(!is_first || problem(step).is_none(), |ui| {
                        let kind = if is_first { ButtonKind::Primary } else { ButtonKind::Secondary };
                        let resp = TextButton::new(kind, step.label()).icon(step_icon(step)).show(ui, p);
                        // The button can appear under the pointer, so the second half of a double click is no answer.
                        if !clicked_alone(&resp) {
                            return;
                        }
                        // What is published is shown first, and so is what a fix is about.
                        todo.push(match key {
                            Some(key) if is_first => {
                                ui.data_mut(|data| data.remove::<String>(key));
                                begin(step, std::mem::take(&mut wish))
                            }
                            _ => review(step),
                        });
                    });
                }
                let lacks = show_later(ui, p, state, case);
                if is_known && TextButton::new(ButtonKind::Secondary, "Analyze it anyway").icon(Icon::Search).show(ui, p).clicked() {
                    todo.push(Do::Act(Action::Anyway(id.clone())));
                }
                chat_button(ui, p, state, case, ButtonKind::Secondary, todo);
                if lacks_checkout && TextButton::new(ButtonKind::Secondary, "Start over").icon(Icon::RotateCcw).show(ui, p).clicked() {
                    todo.push(begin(Step::Cause, String::new()));
                }
                lacks
            });
            show_lacks(ui, p, &lacks.inner);
        }
    });
    ui.add_space(16.0);
}

/// `in_settings` adds the way to where the problem is solved, also if its text is shown elsewhere.
fn show_problem(ui: &mut Ui, p: &Palette, problem: Option<&str>, in_settings: bool, todo: &mut Vec<Do>) {
    if let Some(problem) = problem {
        ui.add_space(8.0);
        icon_line(ui, p, Icon::TriangleAlert, Tone::Warning.color(p), problem);
    }
    if in_settings {
        ui.add_space(8.0);
        if settings_button(ButtonKind::Secondary).show(ui, p).clicked() {
            todo.push(Do::Settings);
        }
    }
}

fn settings_button(kind: ButtonKind) -> TextButton<'static> {
    TextButton::new(kind, "Open the settings").icon(Icon::Settings)
}

/// The text that is published, to be changed.
fn show_draft(ui: &mut Ui, p: &Palette, case: &Case, step: Step, todo: &mut Vec<Do>) {
    let draft = if step == Step::Issue { &case.issue } else { &case.pull };
    let (mut title, mut body) = (draft.title.clone(), draft.body.clone());
    let width = ui.available_width();
    let first = text_field(ui, p, ("bug_draft_title", step), &mut title, "Title", width, FieldStyle::default());
    ui.add_space(8.0);
    let second = growing_field(ui, p, ("bug_draft_body", step), &mut body, "Text", width);
    if first.changed() || second.changed() || first.lost_focus() || second.lost_focus() {
        let done = first.lost_focus() || second.lost_focus();
        todo.push(Do::Edit { id: case.id.clone(), step, title, body, done });
    }
    ui.add_space(8.0);
    let text = match &draft.removed {
        Some(removed) => format!("hexu took out {removed}. Look for private things that it cannot know."),
        None => "hexu found nothing private in it. Look for things that it cannot know.".to_owned(),
    };
    icon_line(ui, p, Icon::ShieldCheck, Tone::Success.color(p), &text);
}

/// Files of the change, and the change itself.
fn show_change(ui: &mut Ui, p: &Palette, state: &AppState, case: &Case, todo: &mut Vec<Do>) {
    let Some(change) = &case.change else { return };
    let key = egui::Id::unique(("bug_change_open", &case.id));
    let mut is_open = ui.data(|data| data.get_temp(key)).unwrap_or(false);
    let (added, removed) = change.files.iter().fold((0, 0), |(added, removed), file| (added + file.added, removed + file.removed));
    ui.horizontal(|ui| {
        ui.set_min_height(ui_row(CONTROL_HEIGHT));
        paint_label_icon(ui, Icon::FileDiff, p.foreground_muted);
        ui.label(RichText::new(plural(change.files.len(), "file")).font(ui_font(Weight::Medium, 13.0)).color(p.foreground));
        ui.label(RichText::new(format!("+{added}")).font(ui_mono(12.0)).color(p.diff_add_text));
        ui.label(RichText::new(format!("−{removed}")).font(ui_mono(12.0)).color(p.diff_del_text));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let label = if is_open { "Hide the change" } else { "View the change" };
            if TextButton::new(ButtonKind::Ghost, label).icon(Icon::Eye).show(ui, p).clicked() {
                is_open = !is_open;
                ui.data_mut(|data| data.insert_temp(key, is_open));
                if is_open && matches!(state.bug_reports.diff(&case.id), Some(Err(_))) {
                    todo.push(Do::Act(Action::ShowChange(case.id.clone())));
                }
                ui.ctx().request_repaint();
            }
        });
    });
    if !is_open {
        for file in change.files.iter().take(8) {
            let size = Vec2::new(ui.available_width(), ui_row(16.0));
            let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
            let (_, is_cut) = paint_path(ui.painter(), rect.left(), rect.center().y, rect.width(), &file.path, ui_mono(11.5), p.foreground_muted);
            response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &file.path));
            if is_cut {
                tooltip(response, p, &file.path, None);
            }
        }
        if change.files.len() > 8 {
            ui.label(muted(p, format!("+{} more", change.files.len() - 8)));
        }
        return;
    }
    let Some(lines) = state.bug_reports.diff(&case.id) else {
        todo.push(Do::Act(Action::ShowChange(case.id.clone())));
        ui.label(muted(p, "Loading"));
        return;
    };
    ui.add_space(6.0);
    let lines = match lines {
        Ok(lines) => lines,
        Err(error) => {
            icon_line(ui, p, Icon::TriangleAlert, Tone::Warning.color(p), &format!("The change cannot be shown: {error}"));
            return;
        }
    };
    show_lines(ui, p, ("bug_change", &case.id), lines, 380.0, |line| {
        let is_file = line.starts_with("diff ") || line.starts_with("+++") || line.starts_with("---") || line.starts_with("index ");
        match line.as_bytes().first() {
            _ if is_file => (p.foreground_muted, Color32::TRANSPARENT),
            Some(b'+') => (p.foreground, p.diff_add_bg),
            Some(b'-') => (p.foreground, p.diff_del_bg),
            Some(b'@') => (Tone::Info.color(p), Color32::TRANSPARENT),
            _ => (p.foreground_muted, Color32::TRANSPARENT),
        }
    });
}

fn paint_label_icon(ui: &mut Ui, icon: Icon, tint: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(ui_row(18.0)), Sense::hover());
    paint_icon(ui, icon, rect.center(), 15.0, tint);
}

/// Lines of code in a frame of their own. Only those in view are painted.
fn show_lines(
    ui: &mut Ui,
    p: &Palette,
    id: impl std::hash::Hash + std::fmt::Debug,
    lines: &[String],
    height: f32,
    look: impl Fn(&str) -> (Color32, Color32),
) {
    let font = ui_mono(12.0);
    let row = ui_row(18.0);
    code_well_frame(p).inner_margin(Margin::symmetric(0, 6)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let max_h = ui_row(height).min(row * lines.len() as f32 + 12.0);
        let area = egui::ScrollArea::both().id_salt(id).max_height(max_h).auto_shrink([false, true]);
        let output = area.show_rows(ui, row, lines.len(), |ui, range| {
            for line in &lines[range] {
                let (color, fill) = look(line);
                let galley = cached_no_wrap_galley(ui.painter(), crate::bug_reports::tools::clip(line, 400), font.clone(), color);
                let width = (galley.size().x + 20.0).max(ui.available_width());
                let (rect, _) = ui.allocate_exact_size(Vec2::new(width, row), Sense::hover());
                ui.painter().rect_filled(rect, CornerRadius::ZERO, fill);
                let at = Pos2::new(rect.left() + 10.0, rect.center().y - galley.size().y * 0.5);
                ui.painter().galley(at, galley, color);
            }
        });
        let scroll_x = output.content_size.x > output.inner_rect.width();
        let scroll_y = output.content_size.y > output.inner_rect.height();
        if scroll_x || scroll_y {
            crate::pane::wheel(output.inner_rect, [scroll_x, scroll_y]);
        }
    });
}

/// Asks the agent for something else before the change goes on.
fn show_wish(ui: &mut Ui, p: &Palette, case: &Case, todo: &mut Vec<Do>) {
    ui.add_space(14.0);
    hairline(ui, p);
    ui.add_space(12.0);
    ui.label(muted(p, "Not right yet? Tell the agent what to change."));
    ui.add_space(6.0);
    let (wish, key) = kept_text(ui, p, &case.id, "Such as: Keep the old name of the function");
    if wish.trim().is_empty() {
        return;
    }
    ui.add_space(8.0);
    if TextButton::new(ButtonKind::Secondary, "Ask for changes").icon(Icon::Pencil).show(ui, p).clicked() {
        ui.data_mut(|data| data.remove::<String>(key));
        todo.push(Do::Act(Action::FollowUp { id: case.id.clone(), what: FollowUp::Wish, wish }));
    }
}

fn pull_look(state: LinkState, is_draft: bool) -> (Icon, Tone) {
    match (state, is_draft) {
        (LinkState::Merged, _) => (Icon::GitMerge, Tone::Accent),
        (LinkState::Closed, _) => (Icon::GitPullRequestClosed, Tone::Danger),
        (LinkState::Open, true) => (Icon::GitPullRequestDraft, Tone::Neutral),
        (LinkState::Open, false) => (Icon::GitPullRequest, Tone::Success),
    }
}

/// The issue and the pull request on GitHub, and what can be done about them.
fn show_links(ui: &mut Ui, p: &Palette, state: &AppState, case: &Case, todo: &mut Vec<Do>) {
    let has_links = case.issue_link.is_some() || case.pull_link.is_some() || !case.related_pulls.is_empty();
    let can_recheck = !case.is_under_way() && (case.stage == Stage::Done || has_links);
    if !has_links && !can_recheck {
        return;
    }
    section_title(ui, p, "On GitHub", None);
    list_card(ui, p, |ui| {
        let mut shown = false;
        let has_pull = case.pull_link.is_some();
        let related_len = case.related_pulls.len();
        let inner = card_inner_radius(p);
        let row_radius = |is_first: bool, is_last: bool| {
            let top = if is_first { inner } else { 0 };
            let bottom = if is_last { inner } else { 0 };
            CornerRadius { nw: top, ne: top, sw: bottom, se: bottom }
        };
        if let Some(issue) = &case.issue_link {
            let (icon, tone) = match issue.state {
                LinkState::Open => (Icon::Issue, Tone::Success),
                _ => (Icon::CircleCheck, Tone::Neutral),
            };
            let is_last = !has_pull && related_len == 0 && !can_recheck;
            show_link(ui, p, issue, "Issue", state_text(issue.state), (icon, tone), row_radius(true, is_last), todo);
            shown = true;
        }
        if let Some(pull) = &case.pull_link {
            if shown {
                hairline(ui, p);
            }
            let text = if case.is_draft() && pull.state == LinkState::Open { "draft" } else { state_text(pull.state) };
            let has_status_below = pull.state == LinkState::Open;
            let is_last = !has_status_below && related_len == 0 && !can_recheck;
            show_link(ui, p, pull, "Pull request", text, pull_look(pull.state, case.is_draft()), row_radius(!shown, is_last), todo);
            if has_status_below {
                egui::Frame::new().inner_margin(Margin { left: 40, right: 16, top: 0, bottom: 12 }).show(ui, |ui| {
                    show_status(ui, p, state, case, todo);
                });
            }
            shown = true;
        }
        for (idx, pull) in case.related_pulls.iter().enumerate() {
            if shown {
                hairline(ui, p);
            }
            let is_last = idx + 1 == related_len && !can_recheck;
            show_link(ui, p, pull, "Related pull request", state_text(pull.state), pull_look(pull.state, false), row_radius(!shown, is_last), todo);
            shown = true;
        }
        if can_recheck {
            if shown {
                hairline(ui, p);
            }
            egui::Frame::new().inner_margin(Margin::symmetric(16, 10)).show(ui, |ui| {
                show_recheck(ui, p, state, case, todo);
            });
        }
    });
    ui.add_space(16.0);
}

/// Explicit GitHub recheck and direct pull request linking.
fn show_recheck(ui: &mut Ui, p: &Palette, state: &AppState, case: &Case, todo: &mut Vec<Do>) {
    let is_busy = state.bug_reports.is_refreshing(&case.id);
    let elsewhere = state.bug_reports.is_elsewhere();
    let can_act = !is_busy && !elsewhere;
    let open_key = egui::Id::unique(("bug_link_pr_open", &case.id));
    let text_key = egui::Id::unique(("bug_link_pr_text", &case.id));
    let field_id = ui.make_persistent_id(("bug_link_pr_field", &case.id));
    let mut is_linking: bool = ui.data(|data| data.get_temp(open_key)).unwrap_or(false);
    ui.horizontal_wrapped(|ui| {
        ui.add_enabled_ui(can_act, |ui| {
            let check = TextButton::new(ButtonKind::Secondary, if is_busy { "Checking GitHub" } else { "Check GitHub" });
            let check = if is_busy { check.busy() } else { check.icon(Icon::RefreshCw) };
            let check_resp = check.show(ui, p);
            if check_resp.clicked() {
                todo.push(Do::Act(Action::Refresh(case.id.clone())));
            }
            if elsewhere {
                check_resp.on_disabled_hover_ui(|ui| tooltip_text(ui, p, "Another hexu window is handling bug reports", None));
            }
            if !is_linking {
                let link_resp = TextButton::new(ButtonKind::Ghost, "Link a pull request").icon(Icon::Link).show(ui, p);
                if link_resp.clicked() {
                    is_linking = true;
                    ui.data_mut(|data| data.insert_temp(open_key, true));
                    ui.ctx().memory_mut(|m| m.request_focus(field_id));
                    ui.ctx().request_repaint();
                }
                if elsewhere {
                    link_resp.on_disabled_hover_ui(|ui| tooltip_text(ui, p, "Another hexu window is handling bug reports", None));
                }
            }
        });
    });
    if !is_linking {
        return;
    }
    ui.add_space(8.0);
    let mut reference: String = ui.data(|data| data.get_temp(text_key)).unwrap_or_default();
    let width = ui.available_width();
    let field = text_field(ui, p, ("bug_link_pr_field", &case.id), &mut reference, "Pull request # or URL", width, FieldStyle { mono: true, ..FieldStyle::default() });
    if field.changed() {
        ui.data_mut(|data| data.insert_temp(text_key, reference.clone()));
    }
    let submitted = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    let cancelled = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape));
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        let has_ref = !reference.trim().is_empty();
        let mut submit = submitted && has_ref && can_act;
        let link_resp = ui.add_enabled_ui(can_act && has_ref, |ui| {
            TextButton::new(ButtonKind::Secondary, "Link").icon(Icon::Link).show(ui, p)
        }).inner;
        let link_resp = if can_act && !has_ref {
            link_resp.on_disabled_hover_ui(|ui| tooltip_text(ui, p, "Enter a pull request number or URL", None))
        } else {
            link_resp
        };
        if link_resp.clicked() {
            submit = true;
        }
        if cancelled || TextButton::new(ButtonKind::Ghost, "Cancel").show(ui, p).clicked() {
            ui.data_mut(|data| {
                data.remove::<bool>(open_key);
                data.remove::<String>(text_key);
            });
            ui.ctx().request_repaint();
        }
        if submit {
            todo.push(Do::Act(Action::LinkPull { id: case.id.clone(), reference: reference.trim().to_owned() }));
            ui.data_mut(|data| {
                data.remove::<bool>(open_key);
                data.remove::<String>(text_key);
            });
            ui.ctx().request_repaint();
        }
    });
}

fn state_text(state: LinkState) -> &'static str {
    match state {
        LinkState::Open => "open",
        LinkState::Closed => "closed",
        LinkState::Merged => "merged",
    }
}

fn show_link(ui: &mut Ui, p: &Palette, link: &Link, what: &str, state: &str, (icon, tone): (Icon, Tone), radius: CornerRadius, todo: &mut Vec<Do>) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(42.0)), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    paint_hover(ui, p, resp.id, rect, radius, resp.hovered() || resp.has_focus());
    paint_focus_ring(ui, p, rect, &resp);
    let y = rect.center().y;
    // In line with the content of a [`card`].
    paint_icon(ui, icon, Pos2::new(rect.left() + 24.0, y), 16.0, tone.color(p));
    let text = format!("{what} #{}, {state}", link.number);
    paint_truncated_text(ui.painter(), rect.left() + 40.0, y, rect.width() - 80.0, &text, ui_font(Weight::Medium, 13.0), p.foreground);
    paint_icon(ui, Icon::ExternalLink, Pos2::new(rect.right() - 23.0, y), 14.0, p.foreground_muted);
    resp.widget_info(|| WidgetInfo::labeled(Role::Link, true, &text));
    let resp = tooltip(resp, p, &link.url, None);
    if resp.clicked() {
        todo.push(Do::Url(link.url.clone()));
    }
    crate::ui::link_menu::show_link_context_menu(&resp, p, &link.url, None);
}

fn show_status(ui: &mut Ui, p: &Palette, state: &AppState, case: &Case, todo: &mut Vec<Do>) {
    let own = case.run.is_some() && case.is_update();
    let status = case.status.clone().unwrap_or_default();
    let PullStatus { passed, running, failed, comments, approved, draft, .. } = &status;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if !failed.is_empty() {
            let resp = badge(ui, p, Tone::Danger, &format!("{} failed", plural(failed.len(), "check")));
            let names: Vec<(String, bool)> = failed.iter().take(12).map(|name| (name.clone(), false)).collect();
            lines_tooltip(resp, p, &names);
        }
        if *running > 0 {
            badge(ui, p, Tone::Info, &format!("{} running", plural(*running as usize, "check")));
        }
        if failed.is_empty() && *running == 0 && *passed > 0 {
            badge(ui, p, Tone::Success, "Checks passed");
        }
        if *approved {
            badge(ui, p, Tone::Success, "Approved");
        }
        if *comments > 0 {
            badge(ui, p, Tone::Neutral, &plural(*comments as usize, "comment"));
        }
        if case.status.is_none() {
            ui.label(muted(p, "Not looked at yet"));
        }
        // Otherwise the button below the links checks GitHub.
        if case.is_under_way() && IconButton::new(Icon::RefreshCw, "Check GitHub").small().show(ui, p).clicked() {
            todo.push(Do::Act(Action::Refresh(case.id.clone())));
        }
    });
    if !own || case.is_under_way() || (!*draft && failed.is_empty() && *comments == 0) {
        return;
    }
    ui.add_space(8.0);
    let fix_problem = state.bug_reports.problem(Step::Fix, &state.config.bug_reports, state);
    let can_begin = fix_problem.is_none();
    ui.horizontal_wrapped(|ui| {
        if *draft {
            let ready = TextButton::new(ButtonKind::Secondary, "Ready for review").icon(Icon::GitPullRequest).show(ui, p);
            let ready = tooltip(ready, p, "Tells the maintainers that you have looked at the draft", None);
            if ready.clicked() {
                todo.push(Do::Act(Action::Ready(case.id.clone())));
            }
        }
        ui.add_enabled_ui(can_begin, |ui| {
            let follow = |what: FollowUp| Do::Act(Action::FollowUp { id: case.id.clone(), what, wish: String::new() });
            if !failed.is_empty() {
                let resp = TextButton::new(ButtonKind::Secondary, "Fix the failed checks").icon(Icon::Wrench).show(ui, p);
                if resp.clicked() {
                    todo.push(follow(FollowUp::Checks));
                }
                if let Some(reason) = &fix_problem {
                    resp.on_disabled_hover_ui(|ui| tooltip_text(ui, p, reason, None));
                }
            }
            if *comments > 0 {
                let resp = TextButton::new(ButtonKind::Secondary, "Work on the comments").icon(Icon::MessageSquare).show(ui, p);
                if resp.clicked() {
                    todo.push(follow(FollowUp::Review));
                }
                if let Some(reason) = &fix_problem {
                    resp.on_disabled_hover_ui(|ui| tooltip_text(ui, p, reason, None));
                }
            }
        });
    });
}

fn show_diagnosis(ui: &mut Ui, p: &Palette, case: &Case) {
    let Some(triage) = &case.triage else { return };
    section_title(ui, p, "Diagnosis", None);
    card(ui, p, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let tone = if triage.verdict == Verdict::Bug { Tone::Danger } else { Tone::Neutral };
            badge(ui, p, tone, triage.verdict.label(case.component));
            let sure = match triage.confidence {
                Confidence::High => Tone::Success,
                Confidence::Medium => Tone::Info,
                Confidence::Low => Tone::Warning,
            };
            badge(ui, p, sure, triage.confidence.label());
            if triage.reproduced {
                badge(ui, p, Tone::Success, "Reproduced");
            }
            if triage.verdict == Verdict::Bug && !triage.fixable && !case.is_service() {
                badge(ui, p, Tone::Warning, "No simple fix");
            }
        });
        ui.add_space(10.0);
        show_prose(ui, p, &triage.cause, false);
        if !triage.related.is_empty() {
            ui.add_space(8.0);
            show_prose(ui, p, &format!("Related: {}", triage.related), true);
        }
    });
    ui.add_space(16.0);
}

/// What an agent wrote, as Markdown.
fn show_prose(ui: &mut Ui, p: &Palette, text: &str, muted: bool) {
    let style = crate::markdown::MdStyle { font_size: 13.0, code_font_size: 12.0, muted };
    let doc = cached_markdown_doc(text);
    let mut doc = doc.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    ui.push_id(text, |ui| doc.render(ui, &p.on_card(), style, None));
}

/// `text` without the line breaks inside its paragraphs, which a commit message has. Lists keep theirs.
fn flowing(text: &str) -> String {
    let mut flowing = String::with_capacity(text.len());
    for line in text.trim().lines().map(str::trim_end) {
        let is_item = ["- ", "* "].iter().any(|mark| line.trim_start().starts_with(mark));
        let is_new = line.is_empty() || is_item || flowing.ends_with('\n');
        if !flowing.is_empty() {
            flowing.push(if is_new { '\n' } else { ' ' });
        }
        flowing.push_str(if is_new { line } else { line.trim_start() });
    }
    flowing
}

fn show_fix(ui: &mut Ui, p: &Palette, state: &AppState, case: &Case, todo: &mut Vec<Do>) {
    let Some(fix) = &case.fix else { return };
    section_title(ui, p, "Fix", None);
    card(ui, p, |ui| {
        show_prose(ui, p, &flowing(&fix.summary), false);
        for check in &fix.checks {
            ui.add_space(6.0);
            let (icon, tone) = if check.passed { (Icon::CircleCheck, Tone::Success) } else { (Icon::CircleX, Tone::Danger) };
            let note = if check.note.is_empty() { String::new() } else { format!(" ({})", check.note) };
            icon_line(ui, p, icon, tone.color(p), &format!("{}{note}", check.command));
        }
        if !fix.risks.is_empty() {
            ui.add_space(8.0);
            show_prose(ui, p, &format!("To look at: {}", fix.risks), true);
        }
        if case.change.is_some() {
            ui.add_space(10.0);
            show_change(ui, p, state, case, todo);
        }
    });
    ui.add_space(16.0);
}

/// The crash log, or what the user wrote.
fn show_evidence(ui: &mut Ui, p: &Palette, state: &AppState, case: &Case, todo: &mut Vec<Do>) {
    let Some(log) = state.bug_reports.crash(&case.id) else {
        if !case.report.is_empty() {
            section_title(ui, p, "Your report", None);
            card(ui, p, |ui| {
                ui.add(egui::Label::new(RichText::new(&case.report).font(ui_font(Weight::Regular, 13.0)).color(p.foreground)).wrap().selectable(true));
                if case.pictures > 0 {
                    ui.add_space(8.0);
                    icon_line(ui, p, Icon::Image, p.foreground_muted, &format!("{} for the agent", plural(case.pictures as usize, "picture")));
                }
            });
            ui.add_space(16.0);
        }
        return;
    };
    section_title(ui, p, "Crash log", None);
    card(ui, p, |ui| {
        ui.add(egui::Label::new(RichText::new(single_line_summary(&log.message, 400)).font(ui_mono(12.5)).color(p.foreground)).wrap().selectable(true));
        ui.add_space(8.0);
        let after = format_duration_secs(log.uptime.cast_signed());
        ui.label(muted(p, match (log.component(), log.ended) {
            (Component::HexuUi, true) => format!("hexu ended, {after} after the start, in version {}.", log.version),
            // The log of the daemon does not say how long it had run.
            (Component::HexuPaseo, _) if log.is_of_daemon() && log.version.is_empty() => format!("{} ended.", log.whose()),
            (Component::HexuPaseo, _) if log.is_of_daemon() => format!("{} ended, in version {}.", log.whose(), log.version),
            (Component::HexuCli | Component::HexuServer | Component::HexuPaseo | Component::Plugin, _) => {
                let version = if log.version.is_empty() { String::new() } else { format!(", in version {}", log.version) };
                let cause = log.signal.clone().or_else(|| log.exit_code.map(|code| format!("exit code {code}")));
                let cause = cause.map(|cause| format!(" with {cause}")).unwrap_or_default();
                format!("{} ended{cause}, {after} after the start{version}.", log.whose())
            }
            (Component::HexuUi, false) => format!("hexu went on, {after} after the start, in version {}.", log.version),
        }));
        ui.add_space(10.0);
        let key = egui::Id::unique(("bug_log_open", &case.id));
        let mut is_open = ui.data(|data| data.get_temp(key)).unwrap_or(false);
        ui.horizontal_wrapped(|ui| {
            let label = if is_open { "Hide the whole log" } else { "Show the whole log" };
            if TextButton::new(ButtonKind::Secondary, label).icon(Icon::FileText).show(ui, p).clicked() {
                is_open = !is_open;
                ui.data_mut(|data| data.insert_temp(key, is_open));
                ui.ctx().request_repaint();
            }
            let copy = TextButton::new(ButtonKind::Ghost, "Copy without private data").icon(Icon::Copy);
            if copy.show(ui, p).clicked() {
                todo.push(Do::Copy(case.id.clone()));
            }
        });
        if is_open {
            ui.add_space(8.0);
            let lines = crash_log_lines(&case.id, log);
            show_lines(ui, p, ("bug_log", &case.id), &lines, 320.0, |_| (p.foreground, Color32::TRANSPARENT));
        }
    });
    ui.add_space(16.0);
}

fn show_history(ui: &mut Ui, p: &Palette, state: &AppState, case: &Case, todo: &mut Vec<Do>) {
    if case.history.is_empty() {
        return;
    }
    section_title(ui, p, "History", None);
    card(ui, p, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let count = case.history.len();
        let clip = ui.clip_rect().expand(ui_row(28.0));
        for (at, event) in case.history.iter().rev().enumerate() {
            let font = ui_font(Weight::Regular, 13.0);
            let room = (ui.available_width() - 24.0 - 70.0).max(0.0);
            let galley = wrapped_galley(ui, &event.text, font, p.foreground, room);
            let height = (galley.size().y + 10.0).max(ui_row(28.0));
            let is_link = !event.url.is_empty();
            let sense = if is_link { Sense::click() } else { Sense::hover() };
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), sense);
            if rect.bottom() < clip.top() || rect.top() > clip.bottom() {
                continue;
            }
            let dot = Pos2::new(rect.left() + 6.0, rect.top() + ui_row(14.0));
            if at + 1 < count {
                ui.painter().vline(dot.x, (dot.y + 6.0)..=(rect.bottom() + ui_row(14.0) - 6.0), Stroke::new(1.0, p.border_accent));
            }
            ui.painter().circle_filled(dot, 3.0, if at == 0 { standing(case).1.fill(p) } else { p.foreground_extra_muted });
            let color = if is_link && (resp.hovered() || resp.has_focus()) { p.accent_text() } else { p.foreground };
            let top = dot.y - galley.rows.first().map_or(8.0, |row| row.height() * 0.5);
            ui.painter().galley_with_override_text_color(Pos2::new(rect.left() + 24.0, top), galley, color);
            let time = relative_time(event.at, state.frame_now_secs);
            paint_cached_text(ui.painter(), Pos2::new(rect.right(), dot.y), Align2::RIGHT_CENTER, &time, ui_font(Weight::Regular, 12.0), p.foreground_muted);
            resp.widget_info(|| WidgetInfo::labeled(if is_link { Role::Link } else { Role::Label }, true, format!("{}, {time}", event.text)));
            if !is_link {
                continue;
            }
            paint_focus_ring(ui, p, rect.expand2(Vec2::new(6.0, 0.0)), &resp);
            let resp = tooltip(resp.on_hover_cursor(egui::CursorIcon::PointingHand), p, &event.url, None);
            if resp.clicked() {
                todo.push(Do::Url(event.url.clone()));
            }
            crate::ui::link_menu::show_link_context_menu(&resp, p, &event.url, None);
        }
    });
    ui.add_space(16.0);
}

fn show_removal(ui: &mut Ui, p: &Palette, state: &AppState, case: &Case, todo: &mut Vec<Do>) {
    let key = egui::Id::unique(("bug_removal", &case.id));
    let asked: Option<bool> = ui.data(|data| data.get_temp(key));
    let has_folder = !case.place.as_os_str().is_empty();
    let elsewhere = state.bug_reports.is_elsewhere();
    if let Some(is_all) = asked && !elsewhere {
        let what = match (is_all, has_folder) {
            (true, true) => format!("Delete this report, its crash log and {}?", home_relative(&case.place)),
            (true, false) => "Delete this report and its crash log?".to_owned(),
            (false, _) => format!("Delete {}? What the agent did there and was not published is lost.", home_relative(&case.place)),
        };
        ui.add(egui::Label::new(muted(p, what)).wrap());
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if let Some(remove) = confirm_removal(ui, p, "Delete") {
                ui.data_mut(|data| data.remove::<bool>(key));
                ui.ctx().request_repaint();
                if remove && is_all {
                    todo.push(Do::Act(Action::Delete(case.id.clone())));
                    todo.push(Do::Open(None));
                } else if remove {
                    todo.push(Do::Act(Action::DeleteCheckout(case.id.clone())));
                }
            }
        });
        return;
    }
    let busy = case.is_under_way();
    let disabled_reason = if elsewhere {
        Some("Another hexu window is handling bug reports")
    } else if busy {
        Some("Stop the active step before deleting")
    } else {
        None
    };
    ui.add_enabled_ui(disabled_reason.is_none(), |ui| {
        ui.horizontal_wrapped(|ui| {
            let ask = |ui: &Ui, is_all: bool| {
                ui.data_mut(|data| data.insert_temp(key, is_all));
                ui.ctx().request_repaint();
            };
            if has_folder {
                let resp = TextButton::new(ButtonKind::Ghost, "Delete the checkout").icon(Icon::Trash).show(ui, p);
                if resp.clicked() {
                    ask(ui, false);
                }
                if let Some(reason) = disabled_reason {
                    resp.on_disabled_hover_ui(|ui| tooltip_text(ui, p, reason, None));
                }
            }
            let resp = TextButton::new(ButtonKind::GhostDanger, "Delete this report").icon(Icon::Trash).show(ui, p);
            if resp.clicked() {
                ask(ui, true);
            }
            if let Some(reason) = disabled_reason {
                resp.on_disabled_hover_ui(|ui| tooltip_text(ui, p, reason, None));
            }
        });
    });
}

// ---------------------------------------------------------------------------
// The question after a crash

/// Whether the window asks about a crash or about work to stop. The palette and Vibe Mode come first.
pub fn is_question_open(state: &AppState) -> bool {
    (state.bug_reports.question().is_some() || state.bug_reports.asks_to_stop()) && !state.command_center.open && !state.vibe.active
}

/// Asks before the work of agents is stopped, as the plugin was turned off.
pub fn show_stop_question(ctx: &egui::Context, state: &mut AppState, is_covered: bool) {
    if is_covered || !state.bug_reports.asks_to_stop() {
        return;
    }
    let p = state.palette;
    let titles: Vec<String> = state.bug_reports.cases().iter().filter(|case| case.is_under_way()).map(|case| title_line(case, 90)).collect();
    let content = |ui: &mut Ui| {
        let intro = if titles.len() == 1 {
            "Bug reports is off now, but an agent still works on:"
        } else {
            "Bug reports is off now, but agents still work on:"
        };
        ui.label(muted(&p, intro));
        let show_titles = |ui: &mut Ui| {
            for title in &titles {
                icon_line(ui, &p, Icon::Bug, p.foreground_muted, title);
            }
        };
        if titles.len() > 5 {
            dialog_scroll(ui, ui_row(180.0), show_titles);
        } else {
            show_titles(ui);
        }
        ui.add_space(4.0);
        ui.label(muted(&p, "Cancel turns Bug reports on again."));
    };
    let confirm = TextButton::new(ButtonKind::Danger, "Stop the work");
    if let Some(stop) = confirm_dialog(ctx, &p, "bug_stop_question", DIALOG_WIDTH, "Stop the work on bugs?", content, confirm) {
        if stop {
            state.bug_reports.stop_all();
        } else {
            (state.config.builtin_plugin_uis.enabled, state.config.builtin_plugin_uis.bug_reports) = (true, true);
            state.config.save();
        }
        state.changes.everything();
        ctx.request_repaint();
    }
}

/// Asks what to do about a crash. `is_covered` holds it back while something else is asked.
pub fn show_question(ctx: &egui::Context, state: &mut AppState, is_covered: bool) {
    const PAD: f32 = 20.0;
    let Some(case) = state.bug_reports.question().filter(|_| !is_covered) else { return };
    let p = state.palette;
    let panel = egui::Id::unique("bug_question");
    let time = ctx.input(|i| i.time);
    let (id, begun, mut mute): (String, f64, bool) =
        ctx.data(|data| data.get_temp(panel)).filter(|(id, _, _): &(String, f64, bool)| *id == case.id).unwrap_or_else(|| (case.id.clone(), time, false));
    let settings = &state.config.bug_reports;
    let problem = state.bug_reports.problem(Step::Cause, settings, state);
    let in_settings = state.bug_reports.is_solved_in_settings(Step::Cause, settings, state);
    let agent = state.bug_reports.agent(settings, &state.providers);
    let log = state.bug_reports.crash(&case.id);
    // It can open while the user types or clicks somewhere.
    let is_fresh = time - begun < 0.4;
    dialog_backdrop(ctx, &p, panel);
    let mut later = !is_fresh && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let (mut start, mut details, mut to_settings) = (false, false, false);
    let width = ((ctx.viewport_rect().width() - 32.0).min(DIALOG_WIDTH).floor() - 2.0 * PAD).max(220.0);
    let content = |ui: &mut Ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 4.0;
        let ended = log.is_some_and(|log| log.ended);
        let title = match (case.component, ended) {
            _ if case.is_ugit_failure() => "ugit encountered a problem",
            (Component::HexuCli, _) => "hexu CLI crashed",
            (Component::HexuServer, _) => "hexu-server crashed",
            (Component::HexuPaseo, _) => "hexu-paseo crashed",
            (Component::Plugin, _) => "A plugin crashed",
            (Component::HexuUi, true) => "hexu crashed",
            (Component::HexuUi, false) => "Something in hexu crashed",
        };
        ui.label(RichText::new(title).font(ui_font(Weight::SemiBold, 16.0)).color(p.foreground));
        let facts = log.map_or_else(|| case_facts(state, case), |log| capitalize(&seen(log, state.frame_now_secs)));
        ui.label(muted(&p, facts));
        ui.add_space(8.0);
        code_well_frame(&p.on_card()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let message = single_line_summary(&case.title, 220);
            ui.add(egui::Label::new(RichText::new(message).font(ui_mono(12.0)).color(p.foreground)).wrap());
        });
        ui.add_space(8.0);
        if !case.note.is_empty() {
            icon_line(ui, &p, Icon::RotateCcw, Tone::Warning.color(&p), &case.note);
            ui.add_space(4.0);
        }
        if let Some(issue) = &case.issue_link {
            icon_line(ui, &p, Icon::Issue, Tone::Info.color(&p), &format!("Issue #{} tracks this problem. Nobody has opened a pull request yet.", issue.number));
            ui.add_space(4.0);
        }
        match (&problem, &agent) {
            (Some(problem), _) => icon_line(ui, &p, Icon::TriangleAlert, Tone::Warning.color(&p), problem),
            (None, Some(agent)) => icon_line(ui, &p, Icon::Bot, p.foreground_muted, &agent_and_place(agent, state)),
            (None, None) => {}
        }
        ui.add_space(4.0);
        icon_line(ui, &p, Icon::Lock, p.foreground_muted, what_follows(settings));
        ui.add_space(10.0);
        let mute_label = if case.is_ugit_failure() { "Don’t ask again for this failure" } else { "Don’t ask again for this crash" };
        checkbox(ui, &p, &mut mute, mute_label);
        ui.add_space(10.0);
        dialog_buttons(ui, |ui| {
            if in_settings {
                to_settings = settings_button(ButtonKind::Primary).show(ui, &p).clicked();
            } else {
                let find = TextButton::new(ButtonKind::Primary, "Find the cause").icon(Icon::Search);
                start = ui.add_enabled_ui(problem.is_none(), |ui| find.show(ui, &p)).inner.clicked();
            }
            later |= TextButton::new(ButtonKind::Secondary, "Not now").show(ui, &p).clicked();
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                details = TextButton::new(ButtonKind::Ghost, "Show details").show(ui, &p).clicked();
            });
        });
    };
    egui::Area::new(panel).order(egui::Order::Foreground).anchor(Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
        let radius = if p.macos9 || p.win2k || p.nextstep {
            CornerRadius::ZERO
        } else if p.winxp {
            CornerRadius::same(4)
        } else {
            CornerRadius::same(12)
        };
        let shown = egui::Frame::new()
            .fill(p.surface1)
            .stroke(Stroke::new(1.0, p.surface1.blend(p.border_accent)))
            .corner_radius(radius)
            .shadow(p.shadow(ui.visuals().window_shadow))
            .inner_margin(Margin::same(PAD as i8))
            .show(ui, content);
        if let Some(g) = p.glass {
            super::glass::paint_glass_overlay_chrome(ui.painter(), shown.response.rect, 12.0, g, 0.92);
        }
    });
    ctx.data_mut(|data| data.insert_temp(panel, (id.clone(), begun, mute)));
    if is_fresh || !(start || later || details || to_settings) {
        return;
    }
    ctx.data_mut(|data| data.remove::<(String, f64, bool)>(panel));
    if details || start {
        state.open_view(crate::state::ActiveView::BugReports);
        state.bug_reports.open_case = Some(id.clone());
    }
    if to_settings {
        open_settings(state);
    }
    if start {
        if mute {
            state.bug_reports.act(Action::Mute { id: id.clone(), mute });
        }
        state.bug_reports.act(Action::Begin { id, step: Step::Cause, wish: String::new() });
    } else {
        state.bug_reports.act(Action::NotNow { id, mute });
    }
    state.changes.everything();
    ctx.request_repaint();
}

// ---------------------------------------------------------------------------
// Settings

/// What the settings know about the state.
#[derive(Clone, Copy)]
pub struct SettingsView<'a> {
    pub reports: &'a BugReports,
    /// Why no agent can work here.
    pub obstacle: Option<&'a str>,
    pub features: crate::protocol::ServerFeatures,
}

/// Returns whether something changed, and what is to be done.
pub fn show_settings(
    ui: &mut Ui,
    p: &Palette,
    is_on: &mut bool,
    settings: &mut Settings,
    providers: &[ProviderSnapshotEntry],
    view: SettingsView<'_>,
) -> (bool, Option<Action>) {
    use crate::ui::settings::{row_rule, section_gap, section_heading, setting_row};
    let before = (*is_on, settings.clone());
    let mut todo = Vec::new();
    crate::ui::settings::group_heading(ui, p, Icon::Bug, "Bug reports", "Choose how hexu handles crashes, Git failures, and reports you file.");
    card(ui, p, |ui| {
        setting_row(ui, p, "Bug reports", "Show crashes of the app, hexu-server, the daemon, plugins, and the hexu CLI, and have an agent look for the cause.", |ui| {
            toggle_switch(ui, p, is_on, "Bug reports");
        });
        if *is_on {
            row_rule(ui, p);
            let label = "Daemon crashes and ugit failures";
            setting_row(ui, p, label, "Look for crashes on reconnect and investigate ugit failures that hexu receives. Fixes require your approval.", |ui| {
                toggle_switch(ui, p, &mut settings.daemon, label);
            });
        }
    });
    if !*is_on {
        return (before != (*is_on, settings.clone()), None);
    }
    if settings.publishes_alone() {
        ui.add_space(10.0);
        crate::ui::widgets::notice(ui, p, Icon::TriangleAlert, Tone::Warning, "hexu can publish to GitHub without asking. Review automatic steps below.");
    }
    section_gap(ui);
    section_heading(ui, p, "Steps", "Choose which steps need your approval.");
    card(ui, p, |ui| {
        show_steps(ui, p, settings);
        show_asks_anyway(ui, p, view.reports.asks_anyway(settings, providers, view.features));
    });
    section_gap(ui);
    section_heading(ui, p, "Agent", "Choose the investigator, time limit and working folder.");
    card(ui, p, |ui| {
        if show_agent(ui, p, settings, providers, view) {
            todo.push(Do::Act(Action::Check));
        }
        row_rule(ui, p);
        number_row(ui, p, "Time limit", "An agent that takes longer on one step is stopped.", &mut settings.minutes, &[30, 60, 120, 240, 480], |minutes| {
            if minutes < 60 { format!("{minutes} minutes") } else { plural(minutes as usize / 60, "hour") }
        });
        row_rule(ui, p);
        number_row(ui, p, "Crashes per day", "The most that are analyzed on a day without asking you.", &mut settings.daily, &[1, 3, 5, 10, 20], |count| count.to_string());
        row_rule(ui, p);
        field(ui, p, "Instructions", "What the agent should keep in mind, such as where it may run builds.", |ui, width| {
            growing_field(ui, p, "bug_instructions", &mut settings.instructions, "Optional", width);
        });
        row_rule(ui, p);
        field(ui, p, "Folder", "Each bug gets a folder in it with a checkout of its own.", |ui, width| {
            let style = FieldStyle { mono: true, ..FieldStyle::default() };
            text_field(ui, p, "bug_folder", &mut settings.folder, "~/hexu-bugs", width, style);
        });
    });
    section_gap(ui);
    section_heading(ui, p, "GitHub", "Only hexu publishes, using your GitHub CLI account.");
    card(ui, p, |ui| {
        show_repository(ui, p, settings);
        row_rule(ui, p);
        setting_row(ui, p, "Look for known crashes first", "Search GitHub for the Bug ID. If a pull request is open already, you are not asked.", |ui| {
            toggle_switch(ui, p, &mut settings.look_up, "Look for known crashes first");
        });
        row_rule(ui, p);
        setting_row(ui, p, "Open pull requests as drafts", "Maintainers see that a person has not reviewed them yet.", |ui| {
            toggle_switch(ui, p, &mut settings.drafts, "Open pull requests as drafts");
        });
        row_rule(ui, p);
        setting_row(ui, p, "Use my git name and address", "Otherwise commits have your GitHub name and its private address.", |ui| {
            toggle_switch(ui, p, &mut settings.own_address, "Use my git name and address");
        });
    });
    section_gap(ui);
    section_heading(ui, p, "Privacy", "hexu always removes tokens, passwords and keys from logs and text.");
    card(ui, p, |ui| {
        setting_row(ui, p, "Remove personal data", "Names, paths, email and network addresses, and the name of this computer.", |ui| {
            toggle_switch(ui, p, &mut settings.remove_personal, "Remove personal data");
        });
        row_rule(ui, p);
        field(ui, p, "More words to remove", "Such as names of customers and projects, separated by commas.", |ui, width| {
            growing_field(ui, p, "bug_words", &mut settings.words, "None", width);
        });
    });
    section_gap(ui);
    section_heading(ui, p, "Requirements", "What this computer needs for the steps above.");
    card(ui, p, |ui| {
        if let Some(problem) = view.obstacle {
            icon_line(ui, p, Icon::TriangleAlert, Tone::Warning.color(p), problem);
            ui.add_space(10.0);
            hairline(ui, p);
            ui.add_space(10.0);
        }
        let checks: Vec<&Check> = view.reports.checks().iter().collect();
        show_checks(ui, p, &checks, view.reports.is_checking(), &mut todo);
    });
    section_gap(ui);
    section_heading(ui, p, "Try it", "Crash one thread to test reporting. The app stays open and publishes nothing.");
    card(ui, p, |ui| {
        if TextButton::new(ButtonKind::Secondary, "Make a test crash").icon(Icon::Bug).show(ui, p).clicked() {
            todo.push(Do::Act(Action::TestCrash));
        }
    });
    if view.reports.checks().is_empty() && !view.reports.is_checking() {
        todo.push(Do::Act(Action::Check));
    }
    let is_changed = before != (*is_on, settings.clone());
    let action = todo.into_iter().find_map(|what| if let Do::Act(action) = what { Some(action) } else { None });
    (is_changed, action)
}

/// A name, what it means, and below that a control as wide as the card.
fn field(ui: &mut Ui, p: &Palette, title: &str, detail: &str, control: impl FnOnce(&mut Ui, f32)) {
    ui.label(RichText::new(title).font(ui_font(Weight::Medium, 13.0)).color(p.foreground));
    ui.add_space(3.0);
    ui.add(egui::Label::new(RichText::new(detail).font(ui_font(Weight::Regular, 12.0)).color(p.foreground_muted)).wrap());
    ui.add_space(8.0);
    let width = ui.available_width();
    control(ui, width);
}

fn number_row(ui: &mut Ui, p: &Palette, title: &str, detail: &str, value: &mut u32, choices: &[u32], name: impl Fn(u32) -> String) {
    crate::ui::settings::setting_row(ui, p, title, detail, |ui| {
        let width = ui_row(130.0);
        let style = SelectStyle { width: Some(width), menu_width: width, ..SelectStyle::default() };
        select(ui, p, title, &name(*value), style, |ui| {
            for choice in choices {
                if menu_row(ui, p, MenuRow { label: &name(*choice), selected: choice == value, ..MenuRow::default() }).clicked() {
                    *value = *choice;
                }
            }
        });
    });
}

/// Whether the settings ask before something is published without the user.
pub fn is_confirming(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<Option<Step>>(egui::Id::unique(FULL_AUTO)).is_some())
}

fn show_steps(ui: &mut Ui, p: &Palette, settings: &mut Settings) {
    use crate::ui::settings::{row_rule, setting_row};
    let level = settings.level();
    let mut asks = false;
    let mut choices: Vec<(Option<Level>, &str)> = Level::ALL.map(|(level, name)| (Some(level), name)).to_vec();
    if level.is_none() {
        choices.push((None, "Custom"));
    }
    let summary = level.map_or("Your own mix of the steps below.", Level::summary);
    setting_row(ui, p, "How far", summary, |ui| match segmented_control(ui, p, &choices, level) {
        Some(Some(Level::FullAuto)) => asks = true,
        Some(Some(level)) => settings.set_level(level),
        _ => {}
    });
    for step in Step::ALL {
        row_rule(ui, p);
        let detail = match step {
            Step::Cause => "An agent reads the crash log and the source, and tries to reproduce it.",
            Step::Issue => "hexu publishes the diagnosis on GitHub.",
            Step::Fix => "The agent changes a checkout of its own and adds a test.",
            Step::Pull => "hexu pushes the change and opens the pull request.",
        };
        setting_row(ui, p, step.label(), detail, |ui| {
            let consent = settings.consent(step);
            let choices = if step == Step::Cause { &CONSENTS[1..] } else { &CONSENTS[..] };
            if let Some(consent) = segmented_control(ui, p, choices, consent) {
                if consent == Consent::Automatic && matches!(step, Step::Issue | Step::Pull) && !settings.publishes_alone() {
                    ui.data_mut(|data| data.insert_temp(egui::Id::unique(FULL_AUTO), Some(step)));
                } else {
                    settings.set_consent(step, consent);
                }
                ui.ctx().request_repaint();
            }
        });
    }
    let key = egui::Id::unique(FULL_AUTO);
    if asks {
        ui.data_mut(|data| data.insert_temp(key, None::<Step>));
        ui.ctx().request_repaint();
    }
    let Some(step) = ui.data(|data| data.get_temp::<Option<Step>>(key)) else { return };
    let confirm = TextButton::new(ButtonKind::Primary, "Publish without asking");
    let repository = settings.repository.clone();
    let agent = if settings.sandbox {
        "The agent works in a sandbox, without the network and your other files. Where that is not possible, hexu asks you before it begins."
    } else {
        "The agent works with your rights, as the sandbox is off. It reads crash logs and the source, which others can have written."
    };
    let content = |ui: &mut Ui| {
        let width = ui.available_width();
        ui.set_max_width(width);
        for (icon, text) in [
            (Icon::Eye, format!("Issues and pull requests appear on {repository} under your GitHub account before you have read them.")),
            (Icon::ShieldCheck, "hexu removes secrets and personal data, but it can miss something.".to_owned()),
            (Icon::Bot, agent.to_owned()),
            (Icon::CircleCheck, "hexu still asks when the agent is not sure, a check failed, or the change touches build files.".to_owned()),
        ] {
            icon_line(ui, p, icon, p.foreground_muted, &text);
            ui.add_space(6.0);
        }
    };
    if let Some(is_sure) = confirm_dialog(ui.ctx(), p, FULL_AUTO, DIALOG_WIDTH, "Publish without asking you?", content, confirm) {
        ui.data_mut(|data| data.remove::<Option<Step>>(key));
        if is_sure {
            match step {
                Some(step) => settings.set_consent(step, Consent::Automatic),
                None => settings.set_level(Level::FullAuto),
            }
        }
        ui.ctx().request_repaint();
    }
}

/// The name of a repository, which only counts once it is one.
fn show_repository(ui: &mut Ui, p: &Palette, settings: &mut Settings) {
    let key = egui::Id::unique("bug_repository_draft");
    let mut draft: String = ui.data(|data| data.get_temp(key)).unwrap_or_else(|| settings.repository.clone());
    let is_name = crate::bug_reports::github::is_repository_name(draft.trim());
    ui.label(RichText::new("Repository").font(ui_font(Weight::Medium, 13.0)).color(p.foreground));
    ui.add_space(3.0);
    let (detail, detail_color) = if is_name {
        (
            "Where issues and pull requests go. With hexuai/hexu-ui, crashes of other components go to their own repositories.",
            p.foreground_muted,
        )
    } else {
        ("Enter a repository in owner/name format.", p.status_text(p.status_danger, p.surface1))
    };
    ui.add(egui::Label::new(RichText::new(detail).font(ui_font(Weight::Regular, 12.0)).color(detail_color)).wrap());
    ui.add_space(8.0);
    let width = ui.available_width();
    let style = FieldStyle { mono: true, ..FieldStyle::default() };
    let resp = text_field(ui, p, "bug_repository", &mut draft, "owner/name", width, style);
    if resp.changed() {
        ui.data_mut(|data| data.insert_temp(key, draft.clone()));
    }
    if resp.lost_focus() {
        ui.data_mut(|data| data.remove::<String>(key));
        if crate::bug_reports::github::is_repository_name(draft.trim()) {
            draft.trim().clone_into(&mut settings.repository);
        }
    }
}

/// Returns whether the requirements have to be looked at again.
fn show_agent(ui: &mut Ui, p: &Palette, settings: &mut Settings, providers: &[ProviderSnapshotEntry], view: SettingsView<'_>) -> bool {
    use crate::ui::settings::{row_rule, setting_row};
    let reports = view.reports;
    let used = reports.agent(&Settings { agent: AgentChoice::default(), ..settings.clone() }, providers);
    let is_usual = settings.agent.provider.is_empty();
    let detail = match (&used, is_usual) {
        (Some(used), true) => format!("Now {}, as your statistics say.", agent_name(used, providers)),
        (None, true) => "Your statistics name no agent that is here, so choose one.".to_owned(),
        (_, false) => "Always this one.".to_owned(),
    };
    setting_row(ui, p, "Agent", &detail, |ui| {
        let name = if is_usual { "The one I use most".to_owned() } else { provider_name(providers, &settings.agent.provider) };
        let brand = BrandIcon::for_provider(&settings.agent.provider).filter(|_| !is_usual);
        let icon = brand.is_none().then_some(if is_usual { Icon::ChartColumn } else { Icon::Bot });
        let style = SelectStyle { icon, brand, width: Some(ui_row(190.0)), menu_width: ui_row(220.0), ..SelectStyle::default() };
        select(ui, p, "bug_provider", &name, style, |ui| {
            let row = MenuRow { icon: Some(Icon::ChartColumn), label: "The one I use most", selected: is_usual, ..MenuRow::default() };
            if menu_row(ui, p, row).clicked() {
                (settings.agent, settings.mode) = (AgentChoice::default(), None);
            }
            let mut is_empty = true;
            for provider in providers.iter().filter(|provider| crate::arena::available(provider)) {
                is_empty = false;
                let label = provider_name(providers, &provider.provider);
                let brand = BrandIcon::for_provider(&provider.provider);
                let selected = provider.provider == settings.agent.provider;
                let row = MenuRow { icon: brand.is_none().then_some(Icon::Bot), brand, label: &label, selected, ..MenuRow::default() };
                if menu_row(ui, p, row).clicked() && !selected {
                    settings.agent = AgentChoice { provider: provider.provider.clone(), ..AgentChoice::default() };
                    settings.mode = None;
                }
            }
            if is_empty {
                menu_message(ui, p, "No enabled providers");
            }
        });
    });
    if let Some(provider) = providers.iter().find(|provider| provider.provider == settings.agent.provider) {
        show_model(ui, p, settings, providers, provider);
    }
    row_rule(ui, p);
    let agent = reports.agent(settings, providers);
    let loose = agent.as_ref().and_then(|agent| reports.loose(agent, settings, view.features));
    let had_sandbox = settings.sandbox;
    let detail = match (had_sandbox, loose) {
        (false, _) => "The agent works with your rights: it can read your files and use the network.".to_owned(),
        (true, None) => "Commands of the agent have no network, change only the folder of the bug, and see nothing else of your home folder.".to_owned(),
        (true, Some(reason)) => format!("{reason}. Without one, the agent works with your rights and never begins by itself."),
    };
    setting_row(ui, p, "Sandbox", &detail, |ui| {
        toggle_switch(ui, p, &mut settings.sandbox, "Sandbox");
    });
    // In the sandbox the user is asked only about what is outside of it.
    if let Some(provider) = providers.iter().find(|provider| provider.provider == settings.agent.provider).filter(|_| loose.is_some()) {
        show_permissions(ui, p, settings, provider);
    }
    settings.sandbox && !had_sandbox
}

fn show_model(ui: &mut Ui, p: &Palette, settings: &mut Settings, providers: &[ProviderSnapshotEntry], provider: &ProviderSnapshotEntry) {
    use crate::ui::settings::{row_rule, setting_row};
    let models = provider.models.as_deref().unwrap_or_default();
    row_rule(ui, p);
    setting_row(ui, p, "Model", "Finding a cause takes a strong model.", |ui| {
        let name = settings.agent.model.as_deref().map_or("Provider default".into(), |id| model_name(providers, &provider.provider, id));
        let menu_width = crate::ui::widgets::model_menu_width(ui, &provider.provider, models, true);
        let style = SelectStyle { width: Some(ui_row(190.0)), menu_width, ..SelectStyle::default() };
        let mut picked = None;
        select(ui, p, "bug_model", &name, style, |ui| {
            picked = crate::ui::widgets::model_menu(ui, p, &provider.provider, models, settings.agent.model.as_deref(), true, 0.0);
        });
        if let Some(model) = picked {
            settings.agent.model = model;
            settings.agent.thinking = None;
        }
    });
    let model = settings.agent.model.as_ref().and_then(|id| models.iter().find(|model| model.id == *id));
    if let Some(options) = model.and_then(|model| model.thinking_options.as_deref()).filter(|options| !options.is_empty()) {
        row_rule(ui, p);
        setting_row(ui, p, "Thinking", "How long it thinks before it answers.", |ui| {
            let name = options.iter().find(|option| Some(&option.id) == settings.agent.thinking.as_ref()).map_or("Default", |option| &option.label);
            let style = SelectStyle { width: Some(ui_row(190.0)), menu_width: ui_row(190.0), ..SelectStyle::default() };
            select(ui, p, "bug_thinking", name, style, |ui| {
                let is_default = settings.agent.thinking.is_none();
                if menu_row(ui, p, MenuRow { label: "Default", selected: is_default, ..MenuRow::default() }).clicked() {
                    settings.agent.thinking = None;
                }
                for option in options {
                    let selected = Some(&option.id) == settings.agent.thinking.as_ref();
                    if menu_row(ui, p, MenuRow { label: &option.label, selected, ..MenuRow::default() }).clicked() {
                        settings.agent.thinking = Some(option.id.clone());
                    }
                }
            });
        });
    }
}

fn show_permissions(ui: &mut Ui, p: &Palette, settings: &mut Settings, provider: &ProviderSnapshotEntry) {
    let modes = provider.modes.as_deref().unwrap_or_default();
    if modes.is_empty() {
        return;
    }
    crate::ui::settings::row_rule(ui, p);
    crate::ui::settings::setting_row(ui, p, "Permissions", "hexu prefers a mode in which a reviewer answers what the agent may do.", |ui| {
        let name = modes.iter().find(|mode| Some(&mode.id) == settings.mode.as_ref()).map_or("Recommended", |mode| &mode.label);
        let style = SelectStyle { width: Some(ui_row(190.0)), menu_width: ui_row(220.0), ..SelectStyle::default() };
        select(ui, p, "bug_mode", name, style, |ui| {
            if menu_row(ui, p, MenuRow { label: "Recommended", selected: settings.mode.is_none(), ..MenuRow::default() }).clicked() {
                settings.mode = None;
            }
            for mode in modes {
                let selected = Some(&mode.id) == settings.mode.as_ref();
                if menu_row(ui, p, MenuRow { label: &mode.label, selected, danger: mode.is_unattended, ..MenuRow::default() }).clicked() {
                    settings.mode = Some(mode.id.clone());
                }
            }
        });
    });
}

#[cfg(test)]
mod tests;
