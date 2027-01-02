use super::*;
use crate::config::AppConfig;
use crate::protocol::AgentSnapshot;
use crate::state::{AgentEntry, OnAgents};
use crate::statistics::{Amount, Context, Prompts, Row, SLOT_SECS, Sent};
use crate::theme::ThemeKind;
use egui::{Event, Modifiers, PointerButton, Shape};
use std::collections::HashMap;

struct App {
    ctx: egui::Context,
    state: AppState,
    time: f64,
    size: Vec2,
}

type Texts = Vec<(String, Rect)>;

impl App {
    fn new(data: Data) -> Self {
        let ctx = egui::Context::default();
        let url = "ws://127.0.0.1:1/ws".to_owned();
        let text = fastframe_text::detect();
        let config = AppConfig::default();
        let mut state = AppState::new(url, None, ThemeKind::PaseoDark, text, None, config);
        state.on_agents = OnAgents::Nothing;
        let snapshot = AgentSnapshot {
            id: "agent-1".into(),
            title: Some("Fix the parser".into()),
            provider: "claude".into(),
            cwd: "/w/app".into(),
            ..Default::default()
        };
        state.agents.insert("agent-1".into(), AgentEntry::from_snapshot(snapshot, None));
        state.statistics.set(data);
        state.open_view(ActiveView::Statistics);
        Self { ctx, state, time: 0.0, size: Vec2::new(1280.0, 2400.0) }
    }

    fn frame(&mut self, events: Vec<Event>) -> Texts {
        self.time += 0.2;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let state = &mut self.state;
        let mut out = self.ctx.run_ui(input, |ui| crate::ui::render_app(ui, state));
        out.textures_delta.clear();
        let text = |shape: &egui::epaint::ClippedShape| match &shape.shape {
            Shape::Text(text) => {
                let rect = text.galley.rect.translate(text.pos.to_vec2());
                Some((text.galley.text().to_owned(), rect))
            }
            _ => None,
        };
        out.shapes.iter().filter_map(text).collect()
    }

    fn settle(&mut self) -> Texts {
        self.frame(Vec::new());
        self.frame(Vec::new())
    }

    fn click(&mut self, pos: Pos2) -> Texts {
        let press = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![Event::PointerMoved(pos)]);
        self.frame(vec![press(true)]);
        self.frame(vec![press(false)]);
        self.frame(vec![Event::PointerMoved(Pos2::new(700.0, 2.0))]);
        self.settle()
    }

    fn click_text(&mut self, text: &str) -> Texts {
        let texts = self.settle();
        self.click(find(&texts, text).unwrap_or_else(|| panic!("no {text} in {texts:?}")).center())
    }
}

fn find(texts: &Texts, text: &str) -> Option<Rect> {
    // The last one is the page, which is drawn after the sidebar.
    texts.iter().rev().find(|(known, _)| known == text).map(|(_, rect)| *rect)
}

fn context(provider: &str, model: &str, effort: &str, session: &str) -> Context {
    Context {
        provider: provider.into(),
        model: model.into(),
        effort: effort.into(),
        session: session.into(),
        ..Context::default()
    }
}

/// Usage of today and of ten days ago.
fn sample() -> Data {
    let now = jiff::Timestamp::now().as_second();
    let row = |days: i64, context, amount| Row {
        slot: (now - days * 86_400) / SLOT_SECS,
        context,
        size_class: 0,
        amount,
    };
    let request = Amount { input: 1_000_000, output: 100_000, requests: 1, ..Amount::default() };
    Data {
        contexts: vec![
            context("claude", "claude-opus-5-5", "high", "s1"),
            context("codex", "codex-auto-review", "", "s2"),
        ],
        projects: vec!["/w/app".into(), "/w/lib".into()],
        rows: vec![
            row(10, 0, Amount { added: 1234, removed: 5, edits: 2, ..request }),
            row(10, 1, request),
            row(0, 0, request),
        ],
        prompts: Prompts {
            texts: vec!["Continue".into()],
            sent: vec![Sent { slot: now / SLOT_SECS, context: 0, text: 0, count: 12 }],
        },
        agents: HashMap::from([("s1".to_owned(), ("agent-1".to_owned(), "Fix the parser".to_owned()))]),
    }
}

#[test]
fn the_page_adds_up_and_a_click_on_a_row_leaves_the_rest_out() {
    let mut app = App::new(sample());
    let texts = app.settle();
    // Two requests to Claude at 4 dollars for the input and 2 for the output each.
    for text in ["$12.00", "3.3M", "1,234", "Models", "No price", "Activity"] {
        assert!(find(&texts, text).is_some(), "no {text} in {texts:?}");
    }
    let texts = app.click_text("codex-auto-review");
    assert_eq!(app.state.statistics_page.filter.only, [(Part::Model, "codex-auto-review".into())]);
    assert!(find(&texts, "1.1M").is_some(), "{texts:?}");
    // The chip is above the row with the same name.
    let chip = texts.iter().find(|(text, _)| text == "codex-auto-review").expect("chip").1;
    app.click(chip.center());
    assert!(app.state.statistics_page.filter.only.is_empty());
}

#[test]
fn ranges_metrics_and_parts_can_be_picked() {
    let mut app = App::new(sample());
    let texts = app.click_text("Today");
    assert_eq!(app.state.statistics_page.filter.range, Range::Today);
    assert!(find(&texts, "$6.00").is_some(), "{texts:?}");
    app.click_text("All time");
    app.click_text("Tokens");
    let texts = app.click_text("Thinking");
    assert_eq!(app.state.statistics_page.part, Part::Effort);
    assert!(find(&texts, "High").is_some() && find(&texts, "Not recorded").is_some(), "{texts:?}");
}

#[test]
fn favorites_are_shown_and_a_click_on_one_leaves_the_rest_out() {
    let mut app = App::new(sample());
    let texts = app.settle();
    for text in ["Your favorites", "“Continue”", "sent 12 times", "67% of requests"] {
        assert!(find(&texts, text).is_some(), "no {text} in {texts:?}");
    }
    // The agent is right below its title.
    let title = find(&texts, "Agent").expect("title");
    app.click(title.left_bottom() + Vec2::new(4.0, 12.0));
    assert_eq!(app.state.statistics_page.filter.only, [(Part::Provider, "claude".into())]);
    let texts = app.settle();
    assert!(find(&texts, "100% of requests").is_some(), "{texts:?}");
    app.state.statistics_page.filter.only.clear();
    let texts = app.click_text("codex-auto-review");
    // Prompts do not say which model they went to.
    assert!(find(&texts, "“Continue”").is_none(), "{texts:?}");
    assert!(find(&texts, "for one model or thinking level").is_some(), "{texts:?}");
}

#[test]
fn an_agent_can_be_opened_from_its_row() {
    let mut app = App::new(sample());
    let texts = app.click_text("Agents");
    let row = find(&texts, "Fix the parser").expect("row");
    let open = texts.iter().rev().find(|(text, _)| text == "Cost").expect("column").1;
    // The button is left of the first column.
    app.click(Pos2::new(open.right() - 84.0 - 12.0, row.bottom() + 2.0));
    assert_eq!(app.state.active_view, ActiveView::Conversation);
    assert_eq!(app.state.selected_agent_id.as_deref(), Some("agent-1"));
}

#[test]
fn the_page_fits_into_narrow_windows_and_shows_what_is_missing() {
    let mut app = App::new(sample());
    app.state.show_left_sidebar = false;
    for width in [420.0, 640.0, 900.0, 2000.0] {
        app.size.x = width;
        for (metric, _) in Metric::ALL {
            app.state.statistics_page.metric = metric;
            for (part, _) in Part::ALL {
                app.state.statistics_page.part = part;
                for (text, rect) in app.settle() {
                    assert!(rect.right() <= width + 1.0, "{text} ends at {} of {width}", rect.right());
                }
            }
        }
    }
    let texts = App::new(Data::default()).settle();
    assert!(find(&texts, "Nothing used yet").is_some(), "{texts:?}");
}

#[test]
fn the_page_goes_when_it_is_switched_off() {
    let mut app = App::new(sample());
    app.state.config.builtin_plugin_uis.statistics = false;
    app.state.enforce_active_view_enabled();
    assert_eq!(app.state.active_view, ActiveView::Conversation);
    assert!(find(&app.settle(), "Statistics").is_none());
}

#[test]
fn numbers_are_short_and_do_not_round_to_a_thousand_of_a_unit() {
    let cases = [
        (0.0, "0"),
        (999.0, "999"),
        (1000.0, "1k"),
        (1234.0, "1.23k"),
        (12_345.0, "12.3k"),
        (999_940.0, "1M"),
        (1_500_000_000.0, "1.5B"),
        (2e13, "20T"),
    ];
    for (number, text) in cases {
        assert_eq!(compact(number), text, "{number}");
    }
    assert_eq!(grouped(1_234_567), "1,234,567");
    assert_eq!(grouped(12), "12");
    let amounts = [(0.0, "$0"), (0.001, "<$0.01"), (12.345, "$12.35"), (1234.5, "$1,235"), (-2.0, "-$2.00")];
    for (amount, text) in amounts {
        assert_eq!(dollars(amount), text, "{amount}");
    }
    assert_eq!([0.0, 0.7, 1.0, 21.0, 26.0].map(nice_ceiling), [1.0, 0.8, 1.0, 30.0, 30.0]);
}

#[test]
fn only_visible_breakdown_rows_are_built() {
    let now = jiff::Timestamp::now().as_second();
    let request = Amount { input: 1000, output: 100, requests: 1, ..Amount::default() };
    let mut contexts = Vec::with_capacity(500);
    let mut rows = Vec::with_capacity(500);
    let mut agents = HashMap::with_capacity(500);
    for i in 0..500 {
        let session = format!("sess-{i:04}");
        contexts.push(context("claude", "claude-opus-5-5", "high", &session));
        rows.push(Row { slot: now / SLOT_SECS, context: i as u32, size_class: 0, amount: request });
        agents.insert(session, (format!("agent-{i}"), format!("SessionRow {i:04}")));
    }
    let data = Data { contexts, projects: vec!["/w/app".into(); 500], rows, prompts: Prompts::default(), agents };
    let mut app = App::new(data);
    app.size = Vec2::new(1280.0, 900.0);
    app.state.statistics_page.part = Part::Session;
    app.state.statistics_page.show_all = true;
    let texts = app.settle();
    let rendered = texts.iter().filter(|(text, _)| text.starts_with("SessionRow ")).count();
    assert!(rendered <= 30, "expected only visible rows to be painted, got {rendered}");
}

#[test]
fn shown_report_cache_hits_and_invalidates() {
    let mut app = App::new(sample());
    app.settle();
    let ptr_before = app.state.statistics_page.shown.as_ref().unwrap().report.lines.as_ptr();
    app.settle();
    let ptr_after = app.state.statistics_page.shown.as_ref().unwrap().report.lines.as_ptr();
    assert_eq!(ptr_before, ptr_after, "unchanged frame must hit StatisticsPage::shown cache");

    app.state.workspaces_version = app.state.workspaces_version.wrapping_add(1);
    app.settle();
    let key = &app.state.statistics_page.shown.as_ref().unwrap().key;
    assert_eq!(key.workspaces_version, app.state.workspaces_version);
}

#[test]
fn narrow_window_stacks_activity_streak_and_chart_legend() {
    let mut app = App::new(sample());
    app.state.show_left_sidebar = false;
    app.size = Vec2::new(420.0, 2400.0);
    let texts = app.settle();
    let activity = find(&texts, "Activity").expect("Activity heading");
    let streak = texts
        .iter()
        .rev()
        .find(|(text, _)| text.contains("current streak"))
        .expect("streak summary")
        .1;
    assert!(activity.bottom() <= streak.top() + 1.0, "Activity {activity:?} overlaps streak {streak:?}");
    let chart = texts
        .iter()
        .rev()
        .find(|(text, _)| text.starts_with("Cost per "))
        .expect("chart heading")
        .1;
    let claude = texts
        .iter()
        .find(|(text, rect)| text == "Claude" && rect.top() >= chart.top() && rect.top() < chart.bottom() + 40.0)
        .expect("Claude legend")
        .1;
    assert!(chart.bottom() <= claude.top() + 1.0, "Chart heading {chart:?} overlaps legend {claude:?}");
}

#[test]
fn large_cost_axis_and_long_filter_chip_stay_within_narrow_page() {
    let now = jiff::Timestamp::now().as_second();
    let huge = Amount { input: 500_000_000, output: 100_000_000, requests: 20, ..Amount::default() };
    let long_model = "claude-opus-very-long-experimental-model-identifier-for-narrow-chip-test";
    let data = Data {
        contexts: vec![context("claude", long_model, "high", "s1")],
        projects: vec!["/w/app".into()],
        rows: vec![Row { slot: now / SLOT_SECS, context: 0, size_class: 0, amount: huge }],
        prompts: Prompts::default(),
        agents: HashMap::new(),
    };
    let mut app = App::new(data);
    app.state.show_left_sidebar = false;
    app.size = Vec2::new(360.0, 2400.0);
    app.state.statistics_page.filter.only = vec![(Part::Model, long_model.into())];
    for (text, rect) in app.settle() {
        assert!(rect.left() >= -0.5, "{text} clips past left edge at {}", rect.left());
        assert!(rect.right() <= app.size.x + 1.0, "{text} clips past right edge at {}", rect.right());
    }
}

#[test]
fn classic_and_eink_themes_render_tiles_and_charts_cleanly() {
    for theme in [ThemeKind::Windows2000, ThemeKind::EInk, ThemeKind::HighContrastDark] {
        let mut app = App::new(sample());
        app.state.theme = theme;
        app.state.palette = Palette::for_theme(theme);
        let texts = app.settle();
        assert!(find(&texts, "Statistics").is_some(), "{theme:?}");
        assert!(find(&texts, "Activity").is_some(), "{theme:?}");
    }
    let eink = Palette::for_theme(ThemeKind::EInk);
    let c = level_color(&eink, 4);
    assert_eq!((c.r(), c.g()), (c.g(), c.b()), "E-ink heatmap must stay grayscale");
}
